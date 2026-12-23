//! The part that keeps running on every machine: it holds the connection, does
//! jobs, and serves the page and the AI tools on this machine only.

use crate::blobs::Store;
use crate::config::{Config, Home, Role, TestVm, read_json, write_json, write_private};
use crate::git::{self, Merge, Place};
use crate::hub::Hub;
use crate::net::{self, Code, Link, Setup};
use crate::project::{self, FILE, Project};
use crate::proto::*;
use crate::worker::Worker;
use crate::{claude, secret, sys, t, vmware};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Everything the page, the command line and the AI tools can ask of this machine.
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Ask {
    State,
    // Setting up.
    SetupHost {
        name: String,
        relay: String,
    },
    JoinCheck {
        code: String,
    },
    Join {
        code: String,
        name: String,
        relay: String,
    },
    Leave,
    Settings {
        lang: Option<String>,
        relay: Option<String>,
        keep_awake: Option<bool>,
        work_dir: Option<String>,
    },
    Autostart {
        on: bool,
    },
    ConnectClaudeDesktop,
    ConnectClaudeCode,
    Quit,
    // This machine as a worker.
    Grants {
        grants: Grants,
    },
    Recheck,
    Snapshots {
        vmx: String,
    },
    VmAdd {
        name: String,
        vmx: String,
        snapshot: String,
        user: String,
        password: String,
        vm_password: String,
    },
    VmRemove {
        name: String,
    },
    // Projects and tasks.
    ProjectLook {
        path: String,
    },
    ProjectAdd {
        path: String,
        text: String,
    },
    ProjectRemove {
        name: String,
    },
    StartTask {
        project: String,
        title: String,
        #[serde(default)]
        instruction: String,
    },
    Run {
        target: String,
        #[serde(default)]
        tasks: Vec<String>,
        #[serde(default)]
        keep_vm: bool,
    },
    Fetch {
        id: String,
        #[serde(default)]
        to: String,
    },
    MergeLook {
        work: String,
    },
    Merge {
        work: String,
    },
    /// Passed on to the host, which checks who may do what.
    Host {
        request: Request,
    },
}

struct Live {
    link: Link,
    worker: Arc<Worker>,
    hub: Option<Arc<Hub>>,
    ep: iroh::Endpoint,
    tasks: Vec<tokio::task::JoinHandle<()>>,
}

pub struct Daemon {
    pub home: Home,
    store: Store,
    live: tokio::sync::RwLock<Option<Live>>,
    awake: Mutex<Option<sys::Awake>>,
    /// Why the network could not be started, for showing.
    trouble: Mutex<String>,
    #[cfg(test)]
    pub setup: Setup,
}

impl Daemon {
    pub fn new(home: Home) -> Result<Arc<Daemon>> {
        Ok(Arc::new(Daemon {
            store: Store::at(home.path("cache"))?,
            home,
            live: Default::default(),
            awake: Default::default(),
            trouble: Default::default(),
            #[cfg(test)]
            setup: Setup::default(),
        }))
    }

    #[cfg(test)]
    pub fn with_setup(home: Home, setup: Setup) -> Result<Arc<Daemon>> {
        let mut d = Daemon::new(home)?;
        Arc::get_mut(&mut d).context("shared")?.setup = setup;
        Ok(d)
    }

    fn setup(&self, relay: &str) -> Setup {
        #[cfg(test)]
        return Setup { relay: if relay.is_empty() { self.setup.relay.clone() } else { relay.into() }, ..self.setup.clone() };
        #[cfg(not(test))]
        Setup { relay: relay.into() }
    }

    /// Goes on the network in whatever role this machine has.
    pub async fn start(&self) -> Result<()> {
        self.stop().await;
        let config = self.home.load()?;
        if config.role == Role::New {
            return Ok(());
        }
        let result = self.go_live(&config).await;
        *self.trouble.lock().unwrap() = result.as_ref().err().map(|e| format!("{e:#}")).unwrap_or_default();
        let hold = config.keep_awake && config.role == Role::Host;
        let mut awake = self.awake.lock().unwrap();
        if hold && awake.is_none() {
            *awake = Some(sys::Awake::hold());
        }
        result
    }

    async fn go_live(&self, config: &Config) -> Result<()> {
        let key = secret::machine_key(&self.home)?;
        let id = key.public().to_string();
        let is_host = config.role == Role::Host;
        let ep = net::endpoint(key, &self.setup(&config.relay), is_host).await?;
        let mut tasks = vec![];
        let (link, hub) = if is_host {
            let hub = Hub::open(&self.home, id, config.name.clone())?;
            tasks.push(tokio::spawn(hub.clone().listen(ep.clone())));
            let h = hub.clone();
            tasks.push(tokio::spawn(async move {
                h.clean();
                for n in 1u64.. {
                    tokio::time::sleep(Duration::from_secs(2)).await;
                    h.tick();
                    if n.is_multiple_of(43_200) {
                        h.clean();
                    }
                }
            }));
            (Link::local(hub.clone()), Some(hub))
        } else {
            let link = Link::remote(ep.clone(), config.host.clone());
            tasks.push(tokio::spawn(remember_host(self.home.clone(), link.clone())));
            (link, None)
        };
        let worker = Worker::new(self.home.clone(), link.clone())?;
        tasks.push(tokio::spawn(worker.clone().run()));
        *self.live.write().await = Some(Live { link, worker, hub, ep, tasks });
        Ok(())
    }

    pub async fn stop(&self) {
        if let Some(l) = self.live.write().await.take() {
            l.worker.stop_all();
            for t in l.tasks {
                t.abort();
            }
            // Let running programs notice before the connection goes.
            for _ in 0..50 {
                if l.worker.busy() == 0 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            let _ = tokio::time::timeout(Duration::from_secs(5), l.ep.close()).await;
        }
    }

    /// Ends without telling anyone, as when the program is killed.
    #[cfg(all(test, unix))]
    pub async fn crash(&self) {
        if let Some(l) = self.live.write().await.take() {
            for t in l.tasks {
                t.abort();
            }
            l.ep.close().await;
            l.worker.stop_all();
        }
    }

    async fn link(&self) -> Result<Link> {
        let live = self.live.read().await;
        let l = live.as_ref().context(t!("masterbrain 还没设定好，请先打开它的页面", "masterbrain is not set up yet; open its page first"))?;
        Ok(l.link.clone())
    }

    fn places(&self) -> Result<BTreeMap<String, Place>> {
        Ok(read_json(&self.home.path("tasks.json"))?.unwrap_or_default())
    }

    fn set_place(&self, id: &str, place: Option<Place>) -> Result<()> {
        static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
        let _guard = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
        let mut all = self.places()?;
        match place {
            Some(p) => all.insert(id.into(), p),
            None => all.remove(id),
        };
        write_json(&self.home.path("tasks.json"), &all)
    }

    pub async fn ask(self: &Arc<Self>, ask: Ask) -> Result<Value> {
        match ask {
            Ask::State => self.state().await,

            Ask::SetupHost { name, relay } => {
                self.home.update(|c| {
                    ensure!(c.role != Role::Member, t!("这台电脑已经加入别的主机，要先退出", "this machine already belongs to another host; leave it first"));
                    c.role = Role::Host;
                    set_name(c, &name);
                    c.relay = check_relay(&relay)?;
                    Ok(())
                })?;
                self.start().await?;
                Ok(json!({}))
            }
            Ask::JoinCheck { code } => {
                let code = Code::decode(&code)?;
                let me = secret::machine_key(&self.home)?.public().to_string();
                Ok(json!({ "check": net::check_number(&code.secret, &code.host.id, &me) }))
            }
            Ask::Join { code, name, relay } => {
                let code = Code::decode(&code)?;
                let mut config = self.home.load()?;
                ensure!(config.role != Role::Host, t!("这台电脑是主机，不能加入别的主机", "this machine is a host and cannot join another"));
                set_name(&mut config, &name);
                // A host with its own relay hands that on in the code.
                let own = code.host.relay.clone().filter(|r| !r.contains("iroh.link") && !r.contains("iroh.network"));
                let relay = if relay.is_empty() { own.unwrap_or_default() } else { check_relay(&relay)? };
                let ep = net::endpoint(secret::machine_key(&self.home)?, &self.setup(&relay), false).await?;
                let joined = net::join(&ep, &code, &config.name).await;
                ep.close().await;
                let host = joined?;
                self.home.update(|c| {
                    c.role = Role::Member;
                    c.name = config.name.clone();
                    c.relay = relay;
                    c.host = code.host.clone();
                    Ok(())
                })?;
                self.start().await?;
                Ok(json!({ "host": host }))
            }
            Ask::Leave => {
                self.stop().await;
                self.home.update(|c| {
                    ensure!(c.role == Role::Member, t!("主机不能退出自己", "the host cannot leave itself"));
                    c.role = Role::New;
                    c.host = HostAddr::default();
                    c.grants = Grants::default();
                    Ok(())
                })?;
                Ok(json!({}))
            }
            Ask::Settings { lang, relay, keep_awake, work_dir } => {
                let restart = relay.is_some();
                self.home.update(|c| {
                    if let Some(l) = lang {
                        crate::lang::set(&l);
                        c.lang = l;
                    }
                    if let Some(r) = relay {
                        c.relay = check_relay(&r)?;
                    }
                    if let Some(k) = keep_awake {
                        c.keep_awake = k;
                    }
                    if let Some(w) = work_dir {
                        ensure!(w.is_empty() || Path::new(&w).is_absolute(), t!("请写完整路径", "give a full path"));
                        c.work_dir = w;
                    }
                    Ok(())
                })?;
                if restart {
                    self.start().await?;
                }
                Ok(json!({}))
            }
            Ask::Autostart { on } => {
                claude::autostart(&self.home, on)?;
                Ok(json!({}))
            }
            Ask::ConnectClaudeDesktop => {
                let path = claude::desktop_bundle(&self.home)?;
                claude::open(&path.to_string_lossy());
                Ok(json!({ "path": path }))
            }
            Ask::ConnectClaudeCode => Ok(json!({ "said": claude::add_to_claude_code(&self.home)? })),
            Ask::Quit => {
                let me = self.clone();
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_millis(300)).await;
                    me.stop().await;
                    std::process::exit(0);
                });
                Ok(json!({}))
            }

            Ask::Grants { grants } => {
                ensure!(
                    (10..=95).contains(&grants.memory_percent) && (10..=100).contains(&grants.cpu_percent),
                    t!("上限要在 10% 到 95% 之间", "the limit must be between 10% and 95%")
                );
                self.home.update(|c| {
                    c.grants = grants;
                    Ok(())
                })?;
                Ok(json!({}))
            }
            Ask::Recheck => {
                if let Some(l) = self.live.read().await.as_ref() {
                    l.worker.recheck();
                    let w = l.worker.clone();
                    tokio::task::spawn_blocking(move || w.check()).await??;
                }
                Ok(json!({}))
            }
            Ask::Snapshots { vmx } => {
                let v = vmware::find(&self.home.load()?).context(t!("找不到 VMware 的 vmrun", "VMware's vmrun was not found"))?;
                Ok(json!({ "snapshots": tokio::task::spawn_blocking(move || v.snapshots(&vmx)).await?? }))
            }
            Ask::VmAdd { name, vmx, snapshot, user, password, vm_password } => {
                ensure!(Path::new(&vmx).is_file(), t!("找不到这个虚拟机档案", "that VM file was not found"));
                ensure!(
                    !name.trim().is_empty() && !snapshot.is_empty() && !user.is_empty(),
                    t!("名称、快照和账号都要填", "name, snapshot and user are all needed")
                );
                let hide = |s: &str| if s.is_empty() { Ok(String::new()) } else { secret::seal(s.as_bytes()) };
                let vm = TestVm { name: name.trim().into(), vmx, snapshot, user, password: hide(&password)?, vm_password: hide(&vm_password)? };
                self.home.update(|c| {
                    c.test_vms.retain(|v| v.name != vm.name && v.vmx != vm.vmx);
                    c.test_vms.push(vm);
                    Ok(())
                })?;
                Box::pin(self.ask(Ask::Recheck)).await
            }
            Ask::VmRemove { name } => {
                self.home.update(|c| {
                    c.test_vms.retain(|v| v.name != name);
                    Ok(())
                })?;
                Box::pin(self.ask(Ask::Recheck)).await
            }

            Ask::ProjectLook { path } => {
                let dir = folder(&path)?;
                let has = dir.join(FILE).is_file();
                let text = if has { std::fs::read_to_string(dir.join(FILE))? } else { crate::dotnet::template(&dir) };
                Ok(json!({ "exists": has, "text": text, "git": git::is_repo(&dir) }))
            }
            Ask::ProjectAdd { path, text } => {
                let dir = folder(&path)?;
                let file = dir.join(FILE);
                let before = std::fs::read(&file).ok();
                if before.as_deref() != Some(text.as_bytes()) {
                    std::fs::write(&file, &text)?;
                }
                match Project::load(&dir) {
                    Ok(p) => {
                        self.home.update(|c| {
                            c.projects.insert(p.project.clone(), dir.to_string_lossy().into_owned());
                            Ok(())
                        })?;
                        Ok(json!({ "project": p.project }))
                    }
                    Err(e) => {
                        // Do not leave a file behind that does not work.
                        match before {
                            Some(b) => std::fs::write(&file, b)?,
                            None => std::fs::remove_file(&file)?,
                        }
                        Err(e)
                    }
                }
            }
            Ask::ProjectRemove { name } => {
                self.home.update(|c| {
                    c.projects.remove(&name);
                    Ok(())
                })?;
                Ok(json!({}))
            }
            Ask::StartTask { project, title, instruction } => self.start_task(&project, &title, &instruction).await,
            Ask::Run { target, tasks, keep_vm } => self.run(&target, &tasks, keep_vm, "").await,
            Ask::Fetch { id, to } => self.fetch(&id, &to).await,
            Ask::MergeLook { work } => {
                let place = self.ready_to_merge(&work).await?;
                Ok(serde_json::to_value(git::preview(&place)?)?)
            }
            Ask::Merge { work } => self.merge(&work).await,
            Ask::Host { request } => {
                ensure!(
                    !matches!(
                        request,
                        Request::PutBlobs
                            | Request::GetSource { .. }
                            | Request::GetOutputs { .. }
                            | Request::Sync { .. }
                            | Request::Progress { .. }
                            | Request::Finish { .. }
                            | Request::Merged { .. }
                    ),
                    "not from here"
                );
                Ok(serde_json::to_value(self.link().await?.call(&request).await?)?)
            }
        }
    }

    async fn state(&self) -> Result<Value> {
        let config = self.home.load()?;
        let mut out = json!({
            "version": VERSION,
            "chinese": crate::lang::chinese(),
            "role": config.role,
            "name": config.name,
            "relay": config.relay,
            "keep_awake": config.keep_awake,
            "work_dir": config.work_dir,
            "grants": config.grants,
            "projects": config.projects,
            "test_vms": config.test_vms.iter().map(|v| json!({ "name": v.name, "vmx": v.vmx, "snapshot": v.snapshot, "user": v.user })).collect::<Vec<_>>(),
            "tasks_here": self.places()?,
            "autostart": claude::autostart_on(&self.home),
            "trouble": *self.trouble.lock().unwrap(),
        });
        let live = self.live.read().await;
        let Some(l) = live.as_ref() else { return Ok(out) };
        out["me"] = json!(l.ep.id().to_string());
        out["is_host"] = json!(l.hub.is_some());
        out["check"] = serde_json::to_value(l.worker.latest())?;
        out["vm_files"] = serde_json::to_value(l.worker.vm_paths())?;
        let link = l.link.clone();
        drop(live);
        // Do not make the page wait on a host that is asleep.
        let view = tokio::time::timeout(Duration::from_secs(6), link.call(&Request::Overview)).await;
        if let Ok(Ok(Reply::Overview(o))) = view {
            if o.owner {
                for (key, req) in [("approvals", Request::Approvals), ("devices", Request::Devices), ("pending", Request::PairPending)] {
                    if let Ok(r) = link.call(&req).await {
                        out[key] = serde_json::to_value(r)?[key].clone();
                    }
                }
            }
            out["overview"] = serde_json::to_value(o)?;
        }
        out["host"] = serde_json::to_value(link.status())?;
        Ok(out)
    }

    /// A project's folder, given its name or the folder itself.
    fn project_dir(&self, project: &str) -> Result<PathBuf> {
        let config = self.home.load()?;
        if let Some(p) = config.projects.get(project) {
            return Ok(p.into());
        }
        let known = config.projects.keys().cloned().collect::<Vec<_>>().join(", ");
        ensure!(Path::new(project).is_absolute(), t!("没有叫“{}”的项目。已加入的有：{}", "there is no project \"{}\"; known ones: {}", project, known));
        folder(project)
    }

    async fn start_task(self: &Arc<Self>, project: &str, title: &str, instruction: &str) -> Result<Value> {
        let link = self.link().await?;
        let dir = self.project_dir(project)?;
        let p = Project::load(&dir)?;
        let title = title.trim().lines().next().unwrap_or("").chars().take(80).collect::<String>();
        ensure!(!title.is_empty(), t!("任务要有名称", "the task needs a title"));
        if !instruction.trim().is_empty() {
            // Say so before a branch exists rather than after.
            p.chain(&[], true)?;
        }
        let at = title.clone();
        let place = tokio::task::spawn_blocking(move || git::start(&dir, &at)).await??;
        let Reply::Submitted { work, .. } = link.call(&Request::StartWork { title, project: p.project, branch: place.branch.clone() }).await? else {
            bail!("unexpected reply")
        };
        self.set_place(&work, Some(place.clone()))?;
        let mut out = json!({ "work": work, "folder": place.folder, "branch": place.branch });
        if !instruction.trim().is_empty() {
            out["run"] = self.run(&work, &[], false, instruction).await?;
        }
        Ok(out)
    }

    /// Sends the code as it is now, and the tasks to run on it.
    async fn run(&self, target: &str, tasks: &[String], keep: bool, instruction: &str) -> Result<Value> {
        let link = self.link().await?;
        let mut place = self.places()?.get(target).cloned();
        if let Some(p) = &mut place {
            self.take_in(target, p).await?;
        }
        let (dir, main) = match &place {
            Some(p) => (p.folder.clone(), p.repo.clone()),
            None => {
                let d = self.project_dir(target)?;
                (d.clone(), d)
            }
        };
        let store = self.store.clone();
        let (p, scan) = tokio::task::spawn_blocking(move || {
            let p = Project::load_near(&dir, &main)?;
            let scan = project::scan(&dir, &p, &store)?;
            anyhow::Ok((p, scan))
        })
        .await??;
        let chain = p.chain(tasks, !instruction.is_empty())?;
        let names: Vec<&str> = chain.iter().map(|c| c.name.as_str()).collect();
        let full = !p.flow.is_empty() && p.flow.iter().all(|f| names.contains(&f.as_str()));
        let sent = link.upload(&self.store, scan.files.iter().map(|f| f.hash.clone()).collect()).await?;
        let title = place.as_ref().map(|p| p.title.clone()).unwrap_or_else(|| format!("{}: {}", p.project, names.join(" + ")));
        let submit = Submit {
            work: if place.is_some() { target.into() } else { String::new() },
            title,
            project: p.project,
            branch: String::new(),
            chain,
            files: scan.files,
            instruction: instruction.into(),
            keep,
            full,
        };
        let (tree, total) = (crate::blobs::tree_hash(&submit.files), submit.files.len());
        let Reply::Submitted { work, jobs, needs_approval } = link.call(&Request::Submit(submit)).await? else { bail!("unexpected reply") };
        if let Some(mut p) = place {
            (p.sent, p.applied) = (tree, String::new());
            self.set_place(target, Some(p))?;
        }
        Ok(json!({ "work": work, "jobs": jobs, "needs_approval": needs_approval, "files": total, "files_sent": sent, "held_back": scan.held_back }))
    }

    /// Brings what a finished develop job wrote into the task's folder, once.
    async fn take_in(&self, id: &str, place: &mut Place) -> Result<()> {
        let link = self.link().await?;
        let Reply::Overview(o) = link.call(&Request::Overview).await? else { bail!("unexpected reply") };
        let work = o.works.iter().find(|w| w.id == id).context("no such work")?;
        let done = |j: &&Job| work.jobs.contains(&j.id) && j.task.kind == Kind::Develop && j.state == State::Succeeded;
        let Some(job) = o.jobs.iter().find(done).filter(|j| j.id != place.applied) else { return Ok(()) };
        ensure!(
            git::tree(place, &self.store)? == place.sent,
            t!(
                "Claude 在别的电脑上开发时，任务文件夹也被改过（{}）。请先还原那些改动，再合并 Claude 的结果。",
                "the task's folder was also changed while Claude worked on it elsewhere ({}). Undo those changes first, then take in Claude's.",
                place.folder.display()
            )
        );
        let Reply::Files { files, deleted } = link.call(&Request::Outputs { id: job.id.clone() }).await? else { bail!("unexpected reply") };
        link.download(&self.store, files.iter().map(|f| f.hash.clone()).collect(), |hashes| Request::GetOutputs { id: job.id.clone(), hashes }).await?;
        git::apply(place, &files, &deleted, &self.store)?;
        place.applied = job.id.clone();
        self.set_place(id, Some(place.clone()))
    }

    async fn ready_to_merge(&self, id: &str) -> Result<Place> {
        let mut place = self
            .places()?
            .remove(id)
            .context(t!("这个任务是在另一台电脑上开的，要在那台电脑上合并", "that task was started on another machine and has to be merged there"))?;
        let Reply::Overview(o) = self.link().await?.call(&Request::Overview).await? else { bail!("unexpected reply") };
        let work = o.works.iter().find(|w| w.id == id).context("no such work")?;
        ensure!(work.stage == Some(Stage::ReadyToMerge), t!("编译和测试都通过后才能合并", "it can be merged once its builds and tests have passed"));
        self.take_in(id, &mut place).await?;
        ensure!(git::tree(&place, &self.store)? == work.tree, t!("代码在测试之后又改过，请再跑一次", "the code has changed since it was tested; run it again"));
        Ok(place)
    }

    async fn merge(&self, id: &str) -> Result<Value> {
        let place = self.ready_to_merge(id).await?;
        let link = self.link().await?;
        let p = place.clone();
        let result = tokio::task::spawn_blocking(move || {
            git::commit(&p)?;
            git::merge(&p)
        })
        .await??;
        match result {
            Merge::Done(commit) => {
                link.call(&Request::Merged { id: id.into(), commit: commit.clone() }).await?;
                // The merge is safe already; a folder still open in an editor is only untidy.
                let left = git::finish(&place).err().map(|e| format!("{e:#}"));
                if left.is_none() {
                    self.set_place(id, None)?;
                }
                Ok(json!({ "merged": commit, "into": place.main, "left": left }))
            }
            Merge::Conflict(files) => {
                let note = t!("和 {} 有冲突，没有合并：{}", "conflicts with {}, not merged: {}", place.main, files.join(", "));
                link.call(&Request::Note { id: id.into(), note: note.clone() }).await?;
                Ok(json!({ "conflicts": files, "folder": place.folder, "note": note }))
            }
        }
    }

    async fn fetch(&self, id: &str, to: &str) -> Result<Value> {
        let link = self.link().await?;
        let Reply::Overview(o) = link.call(&Request::Overview).await? else { bail!("unexpected reply") };
        // A task stands for the last of its jobs that made something.
        let job = match o.works.iter().find(|w| w.id == id) {
            Some(w) => w.jobs.iter().rev().filter_map(|j| o.jobs.iter().find(|x| x.id == *j)).find(|j| j.outputs > 0 && j.task.kind != Kind::Develop),
            None => o.jobs.iter().find(|j| j.id == id),
        }
        .with_context(|| t!("{} 没有可以取回的文件", "{} has no files to fetch", id))?;
        let base = if to.is_empty() {
            let dir = self.places()?.get(&job.work).map(|p| p.folder.clone()).or_else(|| self.home.load().ok()?.projects.get(&job.project).map(PathBuf::from));
            dir.map(|d| d.join("masterbrain-out")).unwrap_or_else(|| self.home.path("out")).join(&job.id)
        } else {
            ensure!(Path::new(to).is_absolute(), t!("请写完整路径", "give a full path"));
            to.into()
        };
        let Reply::Files { files, .. } = link.call(&Request::Outputs { id: job.id.clone() }).await? else { bail!("unexpected reply") };
        ensure!(!files.is_empty(), t!("{} 没有可以取回的文件", "{} has no files to fetch", id));
        link.download(&self.store, files.iter().map(|f| f.hash.clone()).collect(), |hashes| Request::GetOutputs { id: job.id.clone(), hashes }).await?;
        std::fs::create_dir_all(&base)?;
        // Keep the results out of the project's own history.
        if let Some(parent) = base.parent().filter(|p| p.ends_with("masterbrain-out")) {
            std::fs::write(parent.join(".gitignore"), "*\n")?;
        }
        self.store.lay_out(&files, &base)?;
        Ok(json!({ "folder": base, "files": files.len() }))
    }
}

/// Notes where the host can be reached, so it is found again after either side
/// has moved to another network.
async fn remember_host(home: Home, link: Link) {
    loop {
        if let Ok(Reply::Hello { addr, .. }) = link.call(&Request::Hello).await {
            link.set_host(addr.clone());
            let _ = home.update(|c| {
                if c.host != addr && c.host.id == addr.id {
                    c.host = addr;
                }
                Ok(())
            });
            tokio::time::sleep(Duration::from_secs(60)).await;
        } else {
            tokio::time::sleep(Duration::from_secs(5)).await;
        }
    }
}

fn set_name(c: &mut Config, name: &str) {
    if !name.trim().is_empty() {
        c.name = name.trim().chars().take(40).collect();
    }
}

fn check_relay(r: &str) -> Result<String> {
    let r = r.trim();
    if !r.is_empty() && r != "off" {
        net::parse_relay(r)?;
    }
    Ok(r.into())
}

fn folder(path: &str) -> Result<PathBuf> {
    // People paste paths from Explorer with quotes around them.
    let p = PathBuf::from(path.trim().trim_matches('"'));
    ensure!(p.is_absolute() && p.is_dir(), t!("找不到这个文件夹，请贴上完整路径：{}", "that folder was not found; paste its full path: {}", path));
    Ok(p)
}

// ---- The local address ----

/// Where the page and the tools find the running program.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Door {
    pub port: u16,
    pub token: String,
}

impl Door {
    pub fn read(home: &Home) -> Result<Option<Door>> {
        read_json(&home.path("door.json"))
    }

    pub fn url(&self) -> String {
        // After the #, a browser keeps it to itself and never sends it anywhere.
        format!("http://127.0.0.1:{}/#{}", self.port, self.token)
    }
}

pub async fn serve(daemon: Arc<Daemon>) -> Result<(Door, impl Future<Output = Result<()>>)> {
    let old = Door::read(&daemon.home).ok().flatten();
    // The same port and token as last time, so an open page or a bookmark still works.
    let want = old.as_ref().map_or(47_100, |d| d.port);
    let listener = match tokio::net::TcpListener::bind(("127.0.0.1", want)).await {
        Ok(l) => l,
        Err(_) => tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?,
    };
    let door = Door {
        port: listener.local_addr()?.port(),
        token: old.map(|d| d.token).filter(|t| t.len() == 64).unwrap_or_else(|| data_encoding::HEXLOWER.encode(&rand::random::<[u8; 32]>())),
    };
    write_private(&daemon.home.path("door.json"), &serde_json::to_vec(&door)?)?;
    let app = web(daemon, door.clone());
    Ok((door, async move { Ok(axum::serve(listener, app).await?) }))
}

fn web(daemon: Arc<Daemon>, door: Door) -> axum::Router {
    use axum::extract::Request as Req;
    use axum::http::{HeaderMap, StatusCode, header};
    use axum::middleware::Next;
    use axum::response::{IntoResponse, Response};
    use axum::routing::{get, post};

    let file = |kind: &'static str, body: &'static str| get(move || async move { ([(header::CONTENT_TYPE, kind)], body) });
    let token = door.token.clone();
    let api = move |headers: HeaderMap, body: axum::Json<Ask>| async move {
        // A page from elsewhere cannot read the token and cannot add this header
        // without the browser asking us first, which we never allow.
        let given = headers.get("x-masterbrain").and_then(|v| v.to_str().ok()).unwrap_or("");
        if !same_text(given, &token) {
            return (
                StatusCode::FORBIDDEN,
                axum::Json(json!({ "error": t!("这个页面的钥匙不对，请从 masterbrain 重新打开", "this page's key is wrong; open it again from masterbrain") })),
            )
                .into_response();
        }
        match daemon.ask(body.0).await {
            Ok(v) => axum::Json(v).into_response(),
            Err(e) => (StatusCode::BAD_REQUEST, axum::Json(json!({ "error": format!("{e:#}") }))).into_response(),
        }
    };
    let guard = move |req: Req, next: Next| async move {
        // Another site can point its own name at 127.0.0.1, but the name still shows here.
        let host = req.headers().get(header::HOST).and_then(|h| h.to_str().ok()).unwrap_or("");
        let ours = [format!("127.0.0.1:{}", door.port), format!("localhost:{}", door.port)];
        let origin = req.headers().get(header::ORIGIN).map(|o| o.to_str().unwrap_or("?").to_string());
        let origin_ok = origin.is_none_or(|o| ours.iter().any(|h| o == format!("http://{h}")));
        if !ours.iter().any(|h| h == host) || !origin_ok {
            return StatusCode::FORBIDDEN.into_response();
        }
        let mut res: Response = next.run(req).await;
        for (k, v) in [
            (
                "content-security-policy",
                "default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; img-src 'self' data:; form-action 'none'; base-uri 'none'; frame-ancestors 'none'",
            ),
            ("x-content-type-options", "nosniff"),
            ("referrer-policy", "no-referrer"),
            ("cache-control", "no-store"),
        ] {
            if let Ok(v) = v.parse() {
                res.headers_mut().insert(k, v);
            }
        }
        res
    };
    axum::Router::new()
        .route("/", file("text/html; charset=utf-8", include_str!("../assets/index.html")))
        .route("/app.js", file("text/javascript; charset=utf-8", include_str!("../assets/app.js")))
        .route("/app.css", file("text/css; charset=utf-8", include_str!("../assets/app.css")))
        .route("/api", post(api))
        .layer(axum::middleware::from_fn(guard))
}

/// Compares without stopping at the first difference.
fn same_text(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0, |x, (a, b)| x | (a ^ b)) == 0
}

/// Asks the running program something, from another process on this machine.
pub async fn call(home: &Home, ask: &Ask) -> Result<Value> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let not_running = || t!("masterbrain 没有在执行，请先打开它", "masterbrain is not running; open it first");
    let door = Door::read(home)?.with_context(not_running)?;
    let mut s = tokio::net::TcpStream::connect(("127.0.0.1", door.port)).await.map_err(|_| anyhow::anyhow!("{}", not_running()))?;
    let body = serde_json::to_vec(ask)?;
    let head = format!(
        "POST /api HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nX-Masterbrain: {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        door.port,
        door.token,
        body.len()
    );
    s.write_all(head.as_bytes()).await?;
    s.write_all(&body).await?;
    let mut raw = Vec::new();
    s.read_to_end(&mut raw).await?;
    let at = raw.windows(4).position(|w| w == b"\r\n\r\n").context("bad reply")?;
    let chunked = String::from_utf8_lossy(&raw[..at]).to_lowercase().contains("transfer-encoding: chunked");
    ensure!(!chunked, "unexpected reply");
    let v: Value = serde_json::from_slice(&raw[at + 4..]).with_context(not_running)?;
    if let Some(e) = v["error"].as_str().filter(|_| !raw.starts_with(b"HTTP/1.1 200")) {
        bail!("{e}");
    }
    Ok(v)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::temp;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    async fn raw(port: u16, head: &str, body: &str) -> String {
        let mut s = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        s.write_all(format!("{head}Content-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes()).await.unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).await.unwrap();
        out
    }

    #[tokio::test]
    async fn other_web_pages_and_other_users_cannot_call_in() {
        let d = temp();
        let daemon = Daemon::new(Home::at(d.path().into()).unwrap()).unwrap();
        let (door, server) = serve(daemon.clone()).await.unwrap();
        tokio::spawn(server);
        let (p, t) = (door.port, &door.token);
        let ask = r#"{"op":"state"}"#;
        let json = "Content-Type: application/json\r\n";
        let good = raw(p, &format!("POST /api HTTP/1.1\r\nHost: 127.0.0.1:{p}\r\nX-Masterbrain: {t}\r\n{json}"), ask).await;
        assert!(good.starts_with("HTTP/1.1 200") && good.contains("\"role\":\"new\""), "{good}");
        for (why, head) in [
            ("no key", format!("Host: 127.0.0.1:{p}\r\n")),
            ("wrong key", format!("Host: 127.0.0.1:{p}\r\nX-Masterbrain: {}\r\n", "0".repeat(64))),
            ("another site's name pointed here", format!("Host: evil.example:{p}\r\nX-Masterbrain: {t}\r\n")),
            ("another site's page", format!("Host: 127.0.0.1:{p}\r\nOrigin: https://evil.example\r\nX-Masterbrain: {t}\r\n")),
        ] {
            let r = raw(p, &format!("POST /api HTTP/1.1\r\n{head}{json}"), ask).await;
            assert!(r.starts_with("HTTP/1.1 403"), "{why}: {r}");
        }
        assert_eq!(call(&daemon.home, &Ask::State).await.unwrap()["role"], "new");
    }
}
