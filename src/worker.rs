//! Does jobs on this machine and tells the host how they go.

use crate::blobs::Store;
use crate::config::{Config, Home};
use crate::disks::Disk;
use crate::files::Files;
use crate::net::Link;
use crate::project::{self, Project};
use crate::proto::*;
use crate::redact::{Redactor, summary};
use crate::reuse::{Place, Shelf};
use crate::runner::{self, End, Gauge};
use crate::sys::{ClaudeCode, Sampler};
use crate::trust::Trust;
use crate::update::Updates;
use crate::vmware::{self, Survey};
use crate::{develop, t};
use anyhow::{Context, Result, bail, ensure};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, watch};

const EVERY: Duration = Duration::from_secs(2);
/// The host gives a silent machine's jobs up after this long, so there is no
/// point in going on with them.
const ALONE_FOR: Duration = Duration::from_secs(10 * 60);
const MAX_LOG: usize = 20 * 1024 * 1024;
/// Far more than an honest host hands to one machine.
const MAX_JOBS: usize = 32;

/// A job whose order, approval and files' origin this machine has checked itself.
struct Checked {
    id: String,
    task: Task,
    vm: String,
    gpu: String,
    instruction: String,
}

struct Running {
    cancel: watch::Sender<bool>,
    keep: watch::Sender<bool>,
}

pub struct Worker {
    pub link: Link,
    key: iroh::SecretKey,
    trust: Arc<Trust>,
    updates: Arc<Updates>,
    files: Arc<Files>,
    home: Home,
    store: Store,
    kept: Shelf,
    active: Mutex<HashMap<String, Running>>,
    /// Takes no new work, because a new version is about to take over. Changed
    /// only while `active` is held.
    resting: std::sync::atomic::AtomicBool,
    /// Settings from elsewhere are being put in place.
    setting: std::sync::atomic::AtomicBool,
    sampler: Mutex<Sampler>,
    survey: Mutex<(Option<Instant>, Survey)>,
    latest: Mutex<Resources>,
    own: Mutex<(Vec<Disk>, Option<ClaudeCode>)>,
    /// Why jobs were not done, by job.
    #[cfg(test)]
    refused: Mutex<HashMap<String, String>>,
}

impl Worker {
    #[cfg(test)]
    pub fn turned_down(&self, id: &str) -> Option<String> {
        self.refused.lock().unwrap().remove(id)
    }
    #[cfg(test)]
    pub fn take(self: &Arc<Self>, a: Assignment) {
        self.follow(SyncReply { start: vec![a], ..Default::default() });
    }

    pub fn new(home: Home, link: Link, key: iroh::SecretKey, trust: Arc<Trust>, updates: Arc<Updates>, files: Arc<Files>) -> Result<Arc<Worker>> {
        Ok(Arc::new(Worker {
            store: Store::at(home.path("cache"))?,
            home,
            link,
            key,
            trust,
            updates,
            files,
            kept: Default::default(),
            active: Default::default(),
            resting: Default::default(),
            setting: Default::default(),
            sampler: Mutex::new(Sampler::new()),
            survey: Default::default(),
            latest: Default::default(),
            own: Default::default(),
            #[cfg(test)]
            refused: Default::default(),
        }))
    }

    /// What the last check of this machine found.
    pub fn latest(&self) -> Resources {
        self.latest.lock().unwrap().clone()
    }

    pub fn vm_paths(&self) -> Vec<(String, String)> {
        self.survey.lock().unwrap().1.paths.clone()
    }

    /// This machine's disks with their names, and its Claude Code. Not passed on.
    pub fn own(&self) -> (Vec<Disk>, Option<ClaudeCode>) {
        self.own.lock().unwrap().clone()
    }

    pub fn busy(&self) -> usize {
        self.active.lock().unwrap().len()
    }

    /// Stops taking new work, or takes it again. Says whether it is idle. A job that
    /// the host hands out meanwhile is offered again to the next version.
    pub fn rest(&self, yes: bool) -> bool {
        let active = self.active.lock().unwrap();
        self.resting.store(yes, Ordering::Relaxed);
        // A tool that is going in would be left half done.
        active.is_empty() && !crate::install::busy()
    }

    /// Looks again at once, after the person installed something or changed a setting.
    pub fn recheck(&self) {
        self.sampler.lock().unwrap().recheck_tools();
        self.survey.lock().unwrap().0 = None;
        crate::hyperv::recheck();
        crate::desktop::recheck();
    }

    pub fn check(&self) -> Result<Resources> {
        let config = self.home.load()?;
        let mut r = {
            let mut s = self.sampler.lock().unwrap();
            let r = s.read(&config, &self.home);
            *self.own.lock().unwrap() = (s.disks.clone(), s.claude.lock().unwrap().clone());
            r
        };
        let mut s = self.survey.lock().unwrap();
        // Starting vmrun takes a moment, so not on every round.
        if s.0.is_none_or(|t| t.elapsed() > Duration::from_secs(15)) {
            let mut all = vmware::survey(&config);
            crate::hyperv::add(&mut all, &config);
            *s = (Some(Instant::now()), all);
        }
        r.vmware = s.1.info.clone();
        r.hyperv = s.1.hyperv.clone();
        r.vms = s.1.vms.clone();
        r.update = self.updates.view();
        r.remote = crate::remote::view(&self.home, &config);
        r.files = self.files.view(&config);
        r.desktop = crate::desktop::view(&config);
        (r.kits, r.install) = (crate::install::offer(&r.tools), crate::install::view());
        *self.latest.lock().unwrap() = r.clone();
        Ok(r)
    }

    pub async fn run(self: Arc<Self>) {
        // Whatever an earlier run left behind belongs to jobs that are over.
        crate::disks::clean(&self.home);
        crate::install::clean(&self.home);
        let _ = self.store.prune(Duration::from_secs(14 * 24 * 3600));
        let mut last_ok = Instant::now();
        let mut tidied: Option<Instant> = None;
        loop {
            if tidied.is_none_or(|t| t.elapsed() > Duration::from_secs(600)) {
                tidied = Some(Instant::now());
                let me = self.clone();
                tokio::task::spawn_blocking(move || me.tidy());
            }
            let me = self.clone();
            if let Ok(Ok(resources)) = tokio::task::spawn_blocking(move || me.check()).await {
                let active: Vec<String> = self.active.lock().unwrap().keys().cloned().collect();
                let sync = self.trust.get().and_then(|r| {
                    let heard =
                        Signed::new(&self.key, &Heard { group: r.group, seq: r.seq, set: crate::remote::kept(&self.home).done, version: VERSION.into() })?;
                    Ok(Request::Sync { resources: Box::new(resources), active, heard })
                });
                let Ok(sync) = sync else { return };
                match self.link.call(&sync).await {
                    Ok(Reply::Sync(r)) => {
                        last_ok = Instant::now();
                        // At once, not only when there is work: until then, a rule that
                        // was taken back would still count here.
                        if self.trust.get().is_ok_and(|mine| mine.seq != r.rules)
                            && let Err(e) = self.trust.catch_up(&self.link).await
                        {
                            eprintln!("rules: {e:#}");
                        }
                        if let Ok(rules) = self.trust.get()
                            && let Err(e) = self.updates.heard(&self.link, &r.wanted, &rules).await
                        {
                            eprintln!("which version: {e:#}");
                        }
                        if let Some(note) = &r.settings {
                            self.set_up(note.clone());
                        }
                        self.follow(r);
                    }
                    _ if last_ok.elapsed() > ALONE_FOR => self.stop_all(),
                    _ => {}
                }
            }
            tokio::time::sleep(EVERY).await;
        }
    }

    /// Removes kept results that are of no use any more, all of those on a disk that work
    /// is no longer put on.
    fn tidy(&self) {
        let Ok(config) = self.home.load() else { return };
        let work = self.home.work_dir(&config);
        self.kept.tidy(&work, || crate::sys::disk_free(&work));
        for old in config.old_work_dirs.iter().map(PathBuf::from).chain([self.home.path("work")]).filter(|d| *d != work) {
            self.kept.tidy(&old, || 0);
        }
    }

    /// Goes by what a control computer has set for this machine. See `remote`.
    /// Beside the rest, because a disk can take its time, or a system ask the person first.
    fn set_up(self: &Arc<Self>, note: Signed) {
        let Ok(rules) = self.trust.get() else { return };
        if self.setting.swap(true, Ordering::Relaxed) {
            return;
        }
        let me = self.clone();
        tokio::task::spawn_blocking(move || {
            if let Err(e) = crate::remote::take(&me.home, &note, &rules, &me.key.public().to_string()) {
                eprintln!("settings: {e:#}");
            }
            me.setting.store(false, Ordering::Relaxed);
        });
    }

    pub fn stop_all(&self) {
        for r in self.active.lock().unwrap().values() {
            r.cancel.send_replace(true);
        }
    }

    fn follow(self: &Arc<Self>, r: SyncReply) {
        let mut active = self.active.lock().unwrap();
        for id in r.cancel {
            if let Some(j) = active.get(&id) {
                j.cancel.send_replace(true);
            }
        }
        for id in r.keep {
            if let Some(j) = active.get(&id) {
                j.keep.send_replace(true);
            }
        }
        let start = if self.resting.load(Ordering::Relaxed) { vec![] } else { r.start };
        for a in start {
            // The name becomes a folder here, so it may only be a plain name.
            if !valid_id(&a.id) || active.contains_key(&a.id) || active.len() >= MAX_JOBS {
                continue;
            }
            let (cancel, cancel_rx) = watch::channel(false);
            let (keep, keep_rx) = watch::channel(a.keep);
            active.insert(a.id.clone(), Running { cancel, keep });
            let me = self.clone();
            tokio::spawn(async move {
                let id = a.id.clone();
                let (order, index) = (a.order.hash::<Order>(), a.index);
                let finish = me.job(a, cancel_rx, keep_rx).await;
                me.report(&id, order, index, finish).await;
                me.active.lock().unwrap().remove(&id);
                // Nobody waits for this. It takes the job's own folder too, if it did not go well.
                let _ = tokio::task::spawn_blocking(move || me.tidy()).await;
            });
        }
    }

    /// Hands in the result, trying for as long as the host would still take it.
    async fn report(&self, id: &str, order: String, index: usize, mut finish: Finish) {
        let start = Instant::now();
        loop {
            let sent = async {
                let hashes = finish.outputs.iter().map(|f| f.hash.clone()).collect();
                self.link.upload(&self.store, hashes).await.context("upload")?;
                let done = Outcome { order: order.clone(), index, ok: finish.ok, outputs: finish.outputs.clone(), deleted: finish.deleted.clone() };
                self.link.call(&Request::Finish { id: id.into(), finish: finish.clone(), outcome: Signed::new(&self.key, &done)? }).await
            };
            match sent.await {
                Ok(_) => return,
                Err(_) if start.elapsed() > ALONE_FOR => return,
                Err(e) if start.elapsed() > ALONE_FOR / 2 => {
                    // Better a result without files than none at all.
                    finish.outputs.clear();
                    finish.deleted.clear();
                    finish.ok = false;
                    finish.error = format!("{e:#}");
                }
                Err(_) => {}
            }
            tokio::time::sleep(Duration::from_secs(3)).await;
        }
    }

    async fn job(&self, a: Assignment, cancel: watch::Receiver<bool>, keep: watch::Receiver<bool>) -> Finish {
        let config = self.home.load().unwrap_or_default();
        let dir = self.home.work_dir(&config).join("jobs").join(&a.id);
        let log = Arc::new(JobLog::new(a.id.clone()));
        let sender = tokio::spawn(log.clone().send_loop(self.link.clone()));
        let result = self.work(&a, &config, &dir, &log, cancel.clone(), keep).await;
        log.done.send_replace(true);
        let _ = tokio::time::timeout(Duration::from_secs(60), sender).await;

        let gone = dir.clone();
        let _ = tokio::task::spawn_blocking(move || {
            // Windows may hold on to files for a moment after a program ends.
            for _ in 0..5 {
                if std::fs::remove_dir_all(&gone).is_ok() || !gone.exists() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(500));
            }
        })
        .await;

        let mut f = match result {
            Ok(f) => f,
            Err(e) => {
                #[cfg(test)]
                self.refused.lock().unwrap().insert(a.id.clone(), format!("{e:#}"));
                Finish { error: format!("{e:#}"), exit_code: -1, ..Default::default() }
            }
        };
        f.cancelled |= *cancel.borrow();
        if !f.ok && !f.cancelled && f.summary.is_empty() {
            f.summary = summary(&log.last_try());
        }
        {
            let r = log.redact.lock().unwrap();
            f.error = r.line(&f.error);
            f.summary = f.summary.iter().map(|l| r.line(l)).collect();
        }
        f.peak_mb = log.gauge.peak.load(Ordering::Relaxed);
        f
    }

    async fn work(
        &self,
        a: &Assignment,
        config: &Config,
        dir: &Path,
        log: &Arc<JobLog>,
        cancel: watch::Receiver<bool>,
        keep: watch::Receiver<bool>,
    ) -> Result<Finish> {
        // The host decides who gets what. That the work is wanted at all, it has to
        // prove: with an order signed by a machine that may send work, for a task
        // that a control computer has approved, on the files that the order names.
        let rules = self.trust.catch_up(&self.link).await?;
        let order = rules.check_order(&a.order, Some(now()))?;
        let item = rules.check_step(&order, a.index)?;
        // Where it runs is part of what was approved.
        let me = rules.members.get(&self.key.public().to_string()).context("not a member")?;
        let (needs, latest) = (&item.task.needs, self.latest());
        let vm_os = || latest.vms.iter().find(|v| v.name == a.vm).map(|v| v.guest_os.clone()).unwrap_or_default();
        let os_ok = match item.task.kind {
            Kind::VmTest => vm_os() == if needs.os.is_empty() { "windows" } else { &needs.os },
            _ => needs.os.is_empty() || needs.os == std::env::consts::OS,
        };
        let vm_ok = item.task.vm.as_ref().is_none_or(|v| v.name.is_empty() || v.name == a.vm);
        ensure!(
            me.work && os_ok && vm_ok && (needs.machine.is_empty() || needs.machine == me.name),
            t!("這個任務核准的不是在這裡跑", "this task was not approved to run here")
        );
        // And this machine's own settings have the last word.
        ensure!(config.grants.allows(item.task.kind), t!("這台電腦沒有允許做這種工作", "this machine is not allowed to do this kind of work"));
        let gpu_ok = match needs.gpu_mb {
            0 => a.gpu.is_empty(),
            _ => config.grants.gpu_percent > 0 && latest.gpus.iter().any(|g| g.id == a.gpu),
        };
        ensure!(gpu_ok, t!("這台電腦沒有允許用這張顯示卡，或是找不到它", "this machine does not allow that graphics card, or cannot find it"));
        project::check_task(&item.name, &item.task)?;
        let Reply::Source { files, results } = self.link.call(&Request::Source { id: a.id.clone() }).await? else { bail!("unexpected reply") };
        let files = rules.files_for(&a.order, &order, a.index, files, &results, &me.id)?;
        // What counts for a merge is always built from scratch.
        let reuse = !item.task.reuse.is_empty() && !order.full;
        // Only for the same task, from the same machine.
        let key = crate::trust::sha(serde_json::to_vec(&(&a.order.by, &order.project, &item.name, &item.task))?);
        let a = &Checked { id: a.id.clone(), task: item.task.clone(), vm: a.vm.clone(), gpu: a.gpu.clone(), instruction: order.instruction.clone() };

        ensure!(crate::disks::ready(config, &self.home.work_dir(config)), t!("放工作的硬碟不見了：{}", "the disk for work is gone: {}", config.work_dir));
        let mut tries = 0;
        while let Err(e) =
            self.link.download(&self.store, files.iter().map(|f| f.hash.clone()).collect(), |hashes| Request::GetSource { id: a.id.clone(), hashes }).await
        {
            tries += 1;
            ensure!(tries < 5 && !*cancel.borrow(), "{e:#}");
            tokio::time::sleep(Duration::from_secs(3)).await;
        }
        log.say(t!("收到 {} 個檔案", "got {} files", files.len()));
        if reuse && let Some(place) = self.place(a, key, &files, self.home.work_dir(config), log).await {
            return self.run_on(a, place, log, cancel).await;
        }
        std::fs::create_dir_all(dir)?;
        self.store.lay_out(&files, dir)?;
        match a.task.kind {
            Kind::Build | Kind::Test => self.run_steps(a, dir, log, cancel, Instant::now() + limit(&a.task)).await,
            Kind::VmTest => self.run_in_vm(a, config, dir, log, cancel, keep).await,
            Kind::Develop => self.run_session(a, dir, &files, log, cancel).await,
        }
    }

    /// A folder with what the last job of this task left. None if it has to do without.
    async fn place(&self, a: &Checked, key: String, files: &[FileRef], work: PathBuf, log: &JobLog) -> Option<Place> {
        let (kept, store, files, reuse) = (self.kept.clone(), self.store.clone(), files.to_vec(), a.task.reuse.clone());
        let got = tokio::task::spawn_blocking(move || kept.take(&work, &key, files, &reuse, &store)).await;
        let (place, said) = match got.map_err(anyhow::Error::from).flatten() {
            Ok(Some(p)) => {
                let said = match &p.scratch {
                    None => t!("沿用上次的結果，有 {} 個檔案不一樣", "going on from the last results; {} files are different", p.changed),
                    Some(why) => t!("從頭編譯：{}", "building from scratch: {}", why),
                };
                (Some(p), said)
            }
            Ok(None) => (None, t!("從頭編譯：上次的結果正由別的工作使用", "building from scratch: other jobs are using the earlier results")),
            Err(e) => (None, t!("從頭編譯：{}", "building from scratch: {}", format!("{e:#}"))),
        };
        log.say(said);
        place
    }

    async fn run_on(&self, a: &Checked, mut place: Place, log: &Arc<JobLog>, cancel: watch::Receiver<bool>) -> Result<Finish> {
        let deadline = Instant::now() + limit(&a.task);
        let mut f = self.run_steps(a, &place.dir, log, cancel.clone(), deadline).await;
        // A program that does not start can be something old as well. Past the time limit it is over.
        let failed = f.as_ref().map_or(true, |f| !f.ok && !f.cancelled);
        if failed && place.scratch.is_none() && Instant::now() < deadline {
            // Nobody should have to wonder whether the code is wrong or something old was in the way.
            log.say(t!("沿用上次的結果時失敗，從頭再做一次", "that failed on top of the last results, so it is done once more from scratch"));
            log.try_again();
            let store = self.store.clone();
            place = tokio::task::spawn_blocking(move || place.start_over(&store).map(|()| place)).await??;
            f = self.run_steps(a, &place.dir, log, cancel, deadline).await;
        }
        let f = f?;
        if f.ok && let Err(e) = tokio::task::spawn_blocking(move || place.done()).await? {
            eprintln!("keeping results: {e:#}");
        }
        Ok(f)
    }

    async fn run_steps(&self, a: &Checked, dir: &Path, log: &Arc<JobLog>, cancel: watch::Receiver<bool>, deadline: Instant) -> Result<Finish> {
        let tools = self.latest().tools;
        for (i, s) in a.task.steps.iter().enumerate() {
            log.step(s.name.clone(), i as u32 + 1, a.task.steps.len() as u32);
            log.say(format!("> {}", s.run.join(" ")));
            let mut cmd = runner::Cmd {
                program: tools.get(&s.run[0]).map(Into::into).unwrap_or_else(|| s.run[0].clone().into()),
                args: s.run[1..].to_vec(),
                ..Default::default()
            };
            cmd.dir = if s.dir.is_empty() { dir.into() } else { crate::blobs::safe_join(dir, &s.dir)? };
            // A program that comes with the project is found from the step's folder.
            if cmd.program.is_relative() && cmd.dir.join(&cmd.program).is_file() {
                cmd.program = cmd.dir.join(&cmd.program);
            }
            // Build servers that stay behind would keep memory that the book thinks is free.
            for (k, v) in [
                ("MSBUILDDISABLENODEREUSE", "1"),
                ("DOTNET_CLI_USE_MSBUILD_SERVER", "0"),
                ("UseSharedCompilation", "false"),
                ("DOTNET_CLI_TELEMETRY_OPTOUT", "1"),
                ("DOTNET_NOLOGO", "1"),
            ] {
                cmd.env.insert(k.into(), v.into());
            }
            if !a.gpu.is_empty() {
                // Programs then see this card only, and one that another job has stays out of reach.
                cmd.env.insert("CUDA_VISIBLE_DEVICES".into(), a.gpu.clone());
            }
            cmd.env.extend(s.env.clone());
            cmd.remove_env = vec!["MASTERBRAIN_HOME".into()];
            let end = self.watch_program(&cmd, log, cancel.clone(), deadline.saturating_duration_since(Instant::now()), Some).await?;
            match end {
                End::Exit(0) => {}
                End::Exit(code) => {
                    return Ok(Finish {
                        exit_code: code,
                        error: t!("步驟「{}」失敗，代碼 {}", "step \"{}\" failed with code {}", s.name, code),
                        ..Default::default()
                    });
                }
                End::Cancelled => return Ok(Finish { cancelled: true, ..Default::default() }),
                End::TimedOut => bail!(t!("超過時間上限，已停止", "stopped: it went past its time limit")),
            }
        }
        Ok(Finish { ok: true, outputs: self.gather(dir, &a.task.outputs, log)?, ..Default::default() })
    }

    async fn watch_program(
        &self,
        cmd: &runner::Cmd,
        log: &Arc<JobLog>,
        cancel: watch::Receiver<bool>,
        limit: Duration,
        show: impl Fn(String) -> Option<String>,
    ) -> Result<End> {
        let (tx, mut rx) = mpsc::channel::<String>(256);
        let print = async {
            while let Some(l) = rx.recv().await {
                if let Some(l) = show(l) {
                    log.say(l);
                }
            }
        };
        let (end, ()) = tokio::join!(runner::run(cmd, tx, cancel, limit, &log.gauge), print);
        end
    }

    fn gather(&self, dir: &Path, globs: &[String], log: &JobLog) -> Result<Vec<FileRef>> {
        let out = project::collect(dir, globs, &self.store)?;
        if !globs.is_empty() {
            log.say(t!("帶回 {} 個檔案", "bringing back {} files", out.len()));
        }
        Ok(out)
    }

    async fn run_in_vm(
        &self,
        a: &Checked,
        config: &Config,
        dir: &Path,
        log: &Arc<JobLog>,
        cancel: watch::Receiver<bool>,
        keep: watch::Receiver<bool>,
    ) -> Result<Finish> {
        let vm = crate::guest::Session::open(config, &a.vm, cancel.clone())?;
        log.hide(vm.secrets());
        let (l1, l2) = (log.clone(), log.clone());
        let report = crate::guest::Report { log: &move |s| l1.say(s), step: &move |s, i, n| l2.step(s, i, n) };
        let ran = vm.test(&a.task, dir, &report).await;
        let off = async || {
            if let Some(why) = vm.off().await {
                log.say(t!("關不掉測試虛擬機，請自己關：{}", "the test VM could not be turned off; please turn it off yourself: {}", why));
            }
        };
        if ran.is_ok() && *keep.borrow() && !*cancel.borrow() {
            log.say(t!("虛擬機留著沒關，用完按取消", "the VM is left on; cancel when you are done with it"));
            log.kept.send_replace(true);
            log.step(t!("虛擬機留給你使用", "the VM is yours to use"), 1, 1);
            runner::raised(cancel.clone()).await;
            off().await;
            // The test itself was over; letting go of the VM does not undo its result.
            return self.vm_result(a, dir, log, ran?);
        }
        // Never turn off a VM that this job did not turn on.
        if vm.touched() {
            off().await;
        }
        if *cancel.borrow() {
            return Ok(Finish { cancelled: true, ..Default::default() });
        }
        self.vm_result(a, dir, log, ran?)
    }

    fn vm_result(&self, a: &Checked, dir: &Path, log: &JobLog, code: i32) -> Result<Finish> {
        let mut globs = a.task.outputs.clone();
        globs.push(crate::guest::SCREENSHOT.into());
        globs.extend(a.task.vm.iter().flat_map(|v| &v.copy_out).map(|c| c.to.clone()));
        let error = if code == 0 { String::new() } else { t!("虛擬機裡的測試失敗，代碼 {}", "the test in the VM failed with code {}", code) };
        Ok(Finish { ok: code == 0, exit_code: code, error, outputs: self.gather(dir, &globs, log)?, ..Default::default() })
    }

    async fn run_session(&self, a: &Checked, dir: &Path, before: &[FileRef], log: &Arc<JobLog>, cancel: watch::Receiver<bool>) -> Result<Finish> {
        let program = self.latest().tools.get("claude").cloned().context(t!("沒有裝 Claude Code", "Claude Code is not installed"))?;
        let version = tokio::process::Command::from(crate::sys::quiet(&program)).arg("--version").output().await?;
        develop::check_version(&String::from_utf8_lossy(&version.stdout))?;
        // Read the project's own rules before the session can touch them.
        let rules = Project::load(dir).unwrap_or_default();

        log.step(t!("Claude 正在改程式碼", "Claude is editing the code"), 1, 1);
        let cmd = develop::command(&program, dir, &a.task.develop.clone().unwrap_or_default(), &a.instruction);
        let last = Mutex::new((String::new(), None));
        let end = self
            .watch_program(&cmd, log, cancel, limit(&a.task), |l| match develop::describe(&l) {
                Some((text, Some(ok))) => {
                    *last.lock().unwrap() = (text, Some(ok));
                    None
                }
                Some((text, None)) => Some(text),
                None => (!l.starts_with('{')).then_some(l),
            })
            .await?;
        let (said, ok) = last.into_inner().unwrap_or_default();
        let summary: Vec<String> = said.lines().filter(|l| !l.trim().is_empty()).take(20).map(|l| log.redact.lock().unwrap().line(l)).collect();
        match end {
            End::Cancelled => return Ok(Finish { cancelled: true, ..Default::default() }),
            End::TimedOut => bail!(t!("超過時間上限，已停止", "stopped: it went past its time limit")),
            End::Exit(code) if code != 0 || ok != Some(true) => {
                let error = t!(
                    "Claude 沒有做完：{}",
                    "Claude did not finish: {}",
                    if said.is_empty() { log.text().lines().last().unwrap_or("").to_string() } else { said }
                );
                return Ok(Finish { exit_code: code, error, summary, ..Default::default() });
            }
            End::Exit(_) => {}
        }
        let after = project::scan(dir, &rules, &self.store)?;
        // Files the scan would hold back were never sent, so they cannot be missing.
        let (outputs, deleted, refused) = develop::changes(before, after.files);
        for r in &refused {
            log.say(t!("沒有採用對 {} 的改動，因為它會影響權限或設定", "the change to {} was not taken, because it affects permissions or settings", r));
        }
        log.say(t!("改了 {} 個檔案，刪除 {} 個", "{} files changed, {} removed", outputs.len(), deleted.len()));
        Ok(Finish { ok: true, outputs, deleted, summary, ..Default::default() })
    }
}

fn limit(t: &Task) -> Duration {
    Duration::from_secs(60 * u64::from(if t.timeout_minutes == 0 { 60 } else { t.timeout_minutes }))
}

/// Gathers a job's output and sends it to the host about once a second.
struct JobLog {
    id: String,
    all: Mutex<String>,
    /// Where the last try begins.
    from: std::sync::atomic::AtomicUsize,
    at: Mutex<(String, u32, u32)>,
    kept: watch::Sender<bool>,
    done: watch::Sender<bool>,
    gauge: Gauge,
    redact: Mutex<Redactor>,
}

impl JobLog {
    fn new(id: String) -> JobLog {
        JobLog {
            id,
            all: Default::default(),
            from: Default::default(),
            at: Mutex::new((t!("準備檔案", "getting files"), 0, 0)),
            kept: watch::channel(false).0,
            done: watch::channel(false).0,
            gauge: Gauge::default(),
            redact: Mutex::new(Redactor::new(vec![])),
        }
    }

    fn hide(&self, secrets: Vec<String>) {
        *self.redact.lock().unwrap() = Redactor::new(secrets);
    }

    fn say(&self, text: String) {
        let r = self.redact.lock().unwrap();
        let mut all = self.all.lock().unwrap();
        for l in text.lines() {
            if all.len() > MAX_LOG {
                return;
            }
            all.push_str(&r.line(l));
            all.push('\n');
            if all.len() > MAX_LOG {
                all.push_str("[...]\n");
            }
        }
    }

    fn step(&self, name: String, i: u32, n: u32) {
        *self.at.lock().unwrap() = (name, i, n);
    }

    fn text(&self) -> String {
        self.all.lock().unwrap().clone()
    }

    fn try_again(&self) {
        self.from.store(self.all.lock().unwrap().len(), Ordering::Relaxed);
    }

    fn last_try(&self) -> String {
        self.all.lock().unwrap()[self.from.load(Ordering::Relaxed)..].to_string()
    }

    async fn send_loop(self: Arc<Self>, link: Link) {
        let mut sent = 0usize;
        let mut done = self.done.subscribe();
        loop {
            let last = *done.borrow_and_update();
            let (log, more) = {
                let all = self.all.lock().unwrap();
                let mut end = all.len().min(sent + 512 * 1024);
                while !all.is_char_boundary(end) {
                    end -= 1;
                }
                (all[sent..end].to_string(), end < all.len())
            };
            let (step, step_index, step_total) = self.at.lock().unwrap().clone();
            let progress = Progress {
                step,
                step_index,
                step_total,
                mem_mb: self.gauge.now.load(Ordering::Relaxed),
                peak_mb: self.gauge.peak.load(Ordering::Relaxed),
                kept: *self.kept.borrow(),
                log_offset: sent as u64,
                log,
            };
            let n = progress.log.len();
            if link.call(&Request::Progress { id: self.id.clone(), progress }).await.is_ok() {
                sent += n;
                if last && !more {
                    return;
                }
            }
            if !more {
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_secs(1)) => {}
                    _ = done.changed(), if !last => {}
                }
            }
        }
    }
}
