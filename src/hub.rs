//! The host: who is paired, what is approved, which jobs exist and where they run.

use crate::blobs::{Store, tree_hash};
use crate::config::{Home, read_json, write_json};
use crate::ledger::{self, Load};
use crate::net::{self, Code, Rx, Tx, read_msg, write_msg};
use crate::proto::*;
use crate::t;
use anyhow::{Context, Result, bail, ensure};
use iroh::Endpoint;
use iroh::endpoint::{Connection, Incoming};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{Read, Seek, SeekFrom, Write};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio::sync::oneshot;

/// Not heard from for this long: shown as offline.
const OFFLINE_AFTER: u64 = 30;
/// Not heard from for this long: its jobs are given up as interrupted.
const GIVE_UP_AFTER: u64 = 10 * 60;
/// A job that has waited this long gets the next suitable machine to itself.
const PATIENCE: u64 = 10 * 60;
const CODE_LIFETIME: u64 = 10 * 60;
const KEEP_JOBS: u64 = 30 * 24 * 3600;

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Saved {
    stopped: bool,
    devices: BTreeMap<String, Device>,
    approvals: BTreeMap<String, Approval>,
    works: BTreeMap<String, Work>,
    jobs: BTreeMap<String, Job>,
    /// Highest memory use of the last few runs, by project and task.
    peaks: BTreeMap<String, Vec<u64>>,
}

struct Seen {
    at: u64,
    res: Resources,
}

#[derive(Default)]
struct Pairing {
    /// Hash of the secret, and when it stops working.
    codes: Vec<([u8; 32], u64)>,
    pending: HashMap<String, (PendingPair, oneshot::Sender<Option<bool>>)>,
}

struct Inner {
    saved: Saved,
    seen: HashMap<String, Seen>,
    conns: HashMap<String, Vec<Connection>>,
    pairing: Pairing,
}

pub struct Hub {
    id: String,
    name: String,
    home: Home,
    pub store: Store,
    ep: OnceLock<Endpoint>,
    inner: Mutex<Inner>,
}

/// Identifies exactly what the person agreed to. Any change makes a new key.
pub fn approval_key(project: &str, name: &str, task: &Task) -> String {
    let raw = serde_json::to_vec(&(project, name, task)).unwrap_or_default();
    data_encoding::HEXLOWER.encode(&Sha256::digest(raw))
}

fn new_id() -> String {
    // Without letters and digits that look alike.
    const SET: &[u8] = b"abcdefghjkmnpqrstuvwxyz23456789";
    (0..7).map(|_| SET[rand::random_range(0..SET.len())] as char).collect()
}

/// Which stage a work is in, from its latest jobs.
pub fn stage(w: &Work, jobs: &BTreeMap<String, Job>) -> Stage {
    if w.merged.is_some() {
        return Stage::Merged;
    }
    if w.dropped {
        return Stage::Cancelled;
    }
    let list: Vec<&Job> = w.jobs.iter().filter_map(|id| jobs.get(id)).collect();
    if list.is_empty() {
        // A branch with no jobs yet is being worked on where it was started.
        return if w.branch.is_empty() { Stage::Done } else { Stage::Developing };
    }
    for j in &list {
        return match j.state {
            State::Succeeded => continue,
            State::Failed => Stage::Failed,
            State::Interrupted => Stage::Interrupted,
            State::Cancelled => Stage::Cancelled,
            State::NeedsApproval | State::Waiting | State::Queued => Stage::Waiting,
            State::Running | State::Kept => match j.task.kind {
                Kind::Develop => Stage::Developing,
                Kind::Build => Stage::Building,
                Kind::Test | Kind::VmTest => Stage::Testing,
            },
        };
    }
    if w.branch.is_empty() {
        Stage::Done
    } else if w.full {
        Stage::ReadyToMerge
    } else {
        Stage::Developing
    }
}

impl Hub {
    pub fn open(home: &Home, id: String, name: String) -> Result<Arc<Hub>> {
        let mut saved: Saved = read_json(&home.path("host.json"))?.unwrap_or_default();
        saved.devices.entry(id.clone()).or_insert_with(|| Device {
            id: id.clone(),
            name: name.clone(),
            os: std::env::consts::OS.into(),
            owner: true,
            submit: true,
            paired: now(),
        });
        std::fs::create_dir_all(home.path("jobs"))?;
        Ok(Arc::new(Hub {
            id,
            name,
            store: Store::at(home.path("files"))?,
            home: home.clone(),
            ep: OnceLock::new(),
            inner: Mutex::new(Inner { saved, seen: HashMap::new(), conns: HashMap::new(), pairing: Pairing::default() }),
        }))
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn save(&self, inner: &Inner) {
        if let Err(e) = write_json(&self.home.path("host.json"), &inner.saved) {
            eprintln!("host.json: {e:#}");
        }
    }

    fn job_file(&self, id: &str, what: &str) -> std::path::PathBuf {
        self.home.path("jobs").join(format!("{id}.{what}"))
    }

    fn audit(&self, who: &str, action: &str, detail: impl Into<String>) {
        let entry = AuditEntry { at: now(), who: who.into(), action: action.into(), detail: detail.into() };
        let write = || -> Result<()> {
            let mut f = std::fs::OpenOptions::new().create(true).append(true).open(self.home.path("audit.log"))?;
            f.write_all(format!("{}\n", serde_json::to_string(&entry)?).as_bytes())?;
            Ok(())
        };
        if let Err(e) = write() {
            eprintln!("audit.log: {e:#}");
        }
    }

    // ---- Network side ----

    /// Accepts machines until the endpoint closes.
    pub async fn listen(self: Arc<Self>, ep: Endpoint) {
        let _ = self.ep.set(ep.clone());
        let slots = Arc::new(tokio::sync::Semaphore::new(64));
        while let Some(incoming) = ep.accept().await {
            let Ok(slot) = slots.clone().try_acquire_owned() else {
                incoming.refuse();
                continue;
            };
            let hub = self.clone();
            tokio::spawn(async move { hub.greet(incoming, slot).await });
        }
    }

    async fn greet(self: Arc<Self>, incoming: Incoming, slot: tokio::sync::OwnedSemaphorePermit) {
        let Ok(Ok(conn)) = tokio::time::timeout(Duration::from_secs(20), incoming).await else { return };
        let id = conn.remote_id().to_string();
        if conn.alpn() == ALPN_PAIR {
            // Keeps its slot, so waiting strangers are limited too.
            if let Err(e) = self.pair(&id, &conn).await {
                self.audit(&short(&id), "pair_refused", e.to_string());
                conn.close(403u32.into(), b"refused");
            }
            return;
        }
        // The key was proven in the handshake. If it is not on the list, not a
        // single request is read.
        if !self.lock().saved.devices.contains_key(&id) {
            self.audit(&short(&id), "refused", t!("没配对的电脑想连线", "an unpaired machine tried to connect"));
            conn.close(403u32.into(), b"not paired");
            return;
        }
        drop(slot);
        {
            let mut inner = self.lock();
            let list = inner.conns.entry(id.clone()).or_default();
            list.retain(|c| c.close_reason().is_none());
            list.push(conn.clone());
        }
        while let Ok((tx, rx)) = conn.accept_bi().await {
            let (hub, id) = (self.clone(), id.clone());
            tokio::spawn(async move { hub.serve(&id, Box::new(tx), Box::new(rx)).await });
        }
    }

    async fn pair(&self, id: &str, conn: &Connection) -> Result<()> {
        let (mut tx, mut rx) = tokio::time::timeout(Duration::from_secs(20), conn.accept_bi()).await??;
        let req: PairRequest = tokio::time::timeout(Duration::from_secs(20), read_msg(&mut rx)).await??;
        let (answer, waiting) = oneshot::channel();
        {
            let mut inner = self.lock();
            let hash: [u8; 32] = Sha256::digest(req.secret.as_bytes()).into();
            let time = now();
            inner.pairing.codes.retain(|(_, until)| *until > time);
            // Comparing hashes leaks nothing useful about the secret's own bytes.
            let Some(at) = inner.pairing.codes.iter().position(|(h, _)| *h == hash) else {
                bail!("unknown or expired code");
            };
            // Works once, whatever the person answers.
            inner.pairing.codes.remove(at);
            let pending =
                PendingPair { id: id.into(), name: clean_name(&req.name), os: clean_name(&req.os), check: net::check_number(&req.secret, &self.id, id) };
            inner.pairing.pending.insert(id.into(), (pending, answer));
        }
        let yes = tokio::select! {
            r = tokio::time::timeout(Duration::from_secs(CODE_LIFETIME), waiting) => r.ok().and_then(|r| r.ok()).flatten(),
            _ = conn.closed() => None,
        };
        let taken = self.lock().pairing.pending.remove(id);
        let info = taken.map(|(p, _)| p);
        let reply = match yes {
            Some(_) => Reply::Paired { host_name: self.name.clone() },
            None => Reply::Error { message: t!("主机没有同意这台电脑加入", "the host did not let this machine join") },
        };
        drop(info);
        write_msg(&mut tx, &reply).await?;
        tx.finish()?;
        let _ = tokio::time::timeout(Duration::from_secs(10), conn.closed()).await;
        Ok(())
    }

    // ---- Requests ----

    /// Answers one request from a machine whose key has already been checked.
    pub async fn serve(self: Arc<Self>, who: &str, mut tx: Tx, mut rx: Rx) {
        let result = async {
            let req: Request = tokio::time::timeout(Duration::from_secs(60), read_msg(&mut rx)).await??;
            self.may(who, &req)?;
            match req {
                Request::PutBlobs => {
                    self.store.receive(&mut rx).await?;
                    write_msg(&mut tx, &Reply::Ok).await
                }
                Request::GetSource { id, hashes } => {
                    self.check_wanted(&id, "source", &hashes)?;
                    write_msg(&mut tx, &Reply::Ok).await?;
                    self.store.send(&mut tx, &hashes).await
                }
                Request::GetOutputs { id, hashes } => {
                    self.check_wanted(&id, "outputs", &hashes)?;
                    write_msg(&mut tx, &Reply::Ok).await?;
                    self.store.send(&mut tx, &hashes).await
                }
                other => {
                    let reply = self.answer(who, other)?;
                    write_msg(&mut tx, &reply).await
                }
            }
        }
        .await;
        if let Err(e) = result {
            let _ = write_msg(&mut tx, &Reply::Error { message: format!("{e:#}") }).await;
        }
        let _ = tx.shutdown().await;
    }

    /// Who may ask for what. Everything not named here is open to any paired machine.
    fn may(&self, who: &str, req: &Request) -> Result<()> {
        let inner = self.lock();
        let device = inner.saved.devices.get(who).with_context(net::not_paired)?;
        match req {
            Request::PairOpen
            | Request::PairPending
            | Request::PairAnswer { .. }
            | Request::Devices
            | Request::RemoveDevice { .. }
            | Request::SetDevice { .. }
            | Request::Approvals
            | Request::Approve { .. }
            | Request::Unapprove { .. }
            | Request::StopAll
            | Request::Resume
            | Request::Audit { .. } => {
                ensure!(device.owner, t!("只有主机或管理装置能做这件事", "only the host or an owner device may do this"));
            }
            Request::Submit(_) | Request::StartWork { .. } | Request::Retry { .. } | Request::Keep { .. } => {
                ensure!(device.submit, t!("这台电脑只干活，不能派工作", "this machine only does work; it may not send any"));
            }
            Request::Source { id } | Request::GetSource { id, .. } | Request::Progress { id, .. } | Request::Finish { id, .. } => {
                let job = inner.saved.jobs.get(id).context("no such job")?;
                ensure!(job.machine == who, "that job belongs to another machine");
            }
            Request::Merged { id, .. } | Request::Note { id, .. } => {
                let work = inner.saved.works.get(id).context("no such work")?;
                ensure!(work.submitter == who, "that work was started on another machine");
            }
            _ => {}
        }
        Ok(())
    }

    fn files(&self, id: &str, what: &str) -> Result<(Vec<FileRef>, Vec<String>)> {
        Ok(read_json(&self.job_file(id, what))?.unwrap_or_default())
    }

    fn check_wanted(&self, id: &str, what: &str, hashes: &[String]) -> Result<()> {
        ensure!(!id.contains(['/', '\\', '.']), "bad id");
        let (files, _) = self.files(id, what)?;
        let have: HashSet<&str> = files.iter().map(|f| f.hash.as_str()).collect();
        ensure!(hashes.iter().all(|h| have.contains(h.as_str())), "that file is not part of the job");
        Ok(())
    }

    fn answer(&self, who: &str, req: Request) -> Result<Reply> {
        let mut inner = self.lock();
        let who_name = inner.saved.devices.get(who).map(|d| d.name.clone()).unwrap_or_default();
        let reply = match req {
            Request::Hello => Reply::Hello {
                host_name: self.name.clone(),
                addr: self.ep.get().map(net::addr_of).unwrap_or_else(|| HostAddr { id: self.id.clone(), ..Default::default() }),
            },
            Request::Overview => Reply::Overview(Box::new(self.overview(&inner, who))),
            Request::MissingBlobs { hashes } => {
                drop(inner);
                return Ok(Reply::Hashes { hashes: self.store.missing(hashes) });
            }

            Request::StartWork { title, project, branch } => {
                let id = new_id();
                self.audit(&who_name, "start_work", format!("{id} {project}: {title}"));
                let work = Work { branch, ..blank_work(&id, title, project, who, &who_name) };
                inner.saved.works.insert(id.clone(), work);
                self.save(&inner);
                Reply::Submitted { work: id, jobs: vec![], needs_approval: false }
            }
            Request::Submit(s) => self.submit(&mut inner, who, &who_name, s)?,
            Request::Cancel { id } => {
                let Saved { works, jobs, .. } = &mut inner.saved;
                let ids: Vec<String> = match works.get_mut(&id) {
                    Some(w) => {
                        // With nothing running, cancelling means giving the task up.
                        if w.jobs.iter().all(|j| jobs.get(j).is_none_or(|j| j.state.done())) && w.merged.is_none() {
                            w.dropped = true;
                        }
                        w.jobs.clone()
                    }
                    None => vec![id.clone()],
                };
                ensure!(ids.is_empty() || ids.iter().any(|i| inner.saved.jobs.contains_key(i)), t!("找不到 {}", "cannot find {}", id));
                self.audit(&who_name, "cancel", &id);
                for i in ids {
                    self.cancel(&mut inner, &i);
                }
                self.schedule(&mut inner);
                self.save(&inner);
                Reply::Ok
            }
            Request::Retry { id } => {
                let work = inner.saved.works.get(&id).with_context(|| t!("找不到 {}", "cannot find {}", id))?.clone();
                let mut first = true;
                for j in &work.jobs {
                    let Some(job) = inner.saved.jobs.get_mut(j) else { continue };
                    ensure!(job.state.done() || job.state == State::Waiting, t!("还在进行中", "it is still going"));
                    if job.state == State::Succeeded {
                        continue;
                    }
                    reset(job);
                    let _ = std::fs::remove_file(self.job_file(j, "log"));
                    let _ = std::fs::remove_file(self.job_file(j, "outputs"));
                    if std::mem::take(&mut first) {
                        self.make_ready(&mut inner, j)?;
                    }
                }
                self.audit(&who_name, "retry", id);
                self.schedule(&mut inner);
                self.save(&inner);
                Reply::Ok
            }
            Request::Keep { id } => {
                let ids = inner.saved.works.get(&id).map(|w| w.jobs.clone()).unwrap_or_else(|| vec![id]);
                let job = ids
                    .iter()
                    .find(|i| inner.saved.jobs.get(*i).is_some_and(|j| j.task.kind == Kind::VmTest && !j.state.done()))
                    .with_context(|| t!("没有还在进行的虚拟机测试", "there is no VM test still going"))?
                    .clone();
                self.audit(&who_name, "keep_vm", &job);
                if let Some(j) = inner.saved.jobs.get_mut(&job) {
                    j.keep = true;
                }
                self.save(&inner);
                Reply::Ok
            }
            Request::Log { id, offset } => {
                ensure!(inner.saved.jobs.contains_key(&id), "no such job");
                drop(inner);
                let mut text = Vec::new();
                if let Ok(mut f) = std::fs::File::open(self.job_file(&id, "log")) {
                    f.seek(SeekFrom::Start(offset))?;
                    f.take(1024 * 1024).read_to_end(&mut text)?;
                }
                return Ok(Reply::Log { next: offset + text.len() as u64, text: String::from_utf8_lossy(&text).into_owned() });
            }
            Request::Outputs { id } => {
                ensure!(inner.saved.jobs.contains_key(&id), "no such job");
                let (files, deleted) = self.files(&id, "outputs")?;
                Reply::Files { files, deleted }
            }
            Request::Merged { id, commit } => {
                self.audit(&who_name, "merged", format!("{id} {commit}"));
                if let Some(w) = inner.saved.works.get_mut(&id) {
                    w.merged = Some(commit);
                    w.note.clear();
                }
                self.save(&inner);
                Reply::Ok
            }
            Request::Note { id, note } => {
                if let Some(w) = inner.saved.works.get_mut(&id) {
                    w.note = note;
                }
                self.save(&inner);
                Reply::Ok
            }

            Request::Sync { resources, active } => Reply::Sync(self.sync(&mut inner, who, *resources, active)),
            Request::Source { id } => {
                let (files, deleted) = self.files(&id, "source")?;
                Reply::Files { files, deleted }
            }
            Request::Progress { id, progress } => {
                self.progress(&mut inner, &id, progress)?;
                Reply::Ok
            }
            Request::Finish { id, finish } => {
                self.finish(&mut inner, &id, finish)?;
                self.schedule(&mut inner);
                self.save(&inner);
                Reply::Ok
            }

            Request::PairOpen => {
                let secret = data_encoding::HEXLOWER.encode(&rand::random::<[u8; 16]>());
                let host = self.ep.get().map(net::addr_of).context(t!("网络还没准备好", "the network is not ready yet"))?;
                let expires = now() + CODE_LIFETIME;
                inner.pairing.codes.push((Sha256::digest(secret.as_bytes()).into(), expires));
                self.audit(&who_name, "pair_code", "");
                Reply::PairCode { code: Code { host, secret }.encode()?, expires }
            }
            Request::PairPending => Reply::Pending { pending: inner.pairing.pending.values().map(|(p, _)| p.clone()).collect() },
            Request::PairAnswer { id, yes, owner } => {
                let (p, tell) = inner.pairing.pending.remove(&id).context(t!("它已经没有在等了", "it is no longer waiting"))?;
                self.audit(&who_name, if yes { "paired" } else { "pair_declined" }, format!("{} {}", p.name, short(&id)));
                if yes {
                    let taken: HashSet<String> = inner.saved.devices.values().filter(|d| d.id != id).map(|d| d.name.clone()).collect();
                    let name = (1..).map(|n| if n == 1 { p.name.clone() } else { format!("{}-{n}", p.name) }).find(|n| !taken.contains(n)).unwrap_or_default();
                    inner.saved.devices.insert(id.clone(), Device { id, name, os: p.os, owner, submit: true, paired: now() });
                    self.save(&inner);
                }
                let _ = tell.send(yes.then_some(owner));
                Reply::Ok
            }
            Request::Devices => Reply::Devices { devices: inner.saved.devices.values().cloned().collect() },
            Request::RemoveDevice { id } => {
                // The host is always an owner and cannot be removed, so one owner is always left.
                ensure!(id != self.id, t!("主机不能移除自己", "the host cannot remove itself"));
                let d = inner.saved.devices.remove(&id).context("no such device")?;
                self.audit(&who_name, "removed", format!("{} {}", d.name, short(&id)));
                for c in inner.conns.remove(&id).unwrap_or_default() {
                    c.close(403u32.into(), b"removed");
                }
                inner.seen.remove(&id);
                for j in inner.saved.jobs.values_mut().filter(|j| j.machine == id && j.state.active()) {
                    interrupt(j, t!("那台电脑已被移除", "that machine was removed"));
                }
                self.fail_followers(&mut inner);
                self.schedule(&mut inner);
                self.save(&inner);
                Reply::Ok
            }
            Request::SetDevice { id, owner, submit } => {
                ensure!(id != self.id, t!("主机一定是管理装置", "the host is always an owner device"));
                let d = inner.saved.devices.get_mut(&id).context("no such device")?;
                (d.owner, d.submit) = (owner, submit);
                self.audit(&who_name, "set_device", format!("{} owner={owner} submit={submit}", short(&id)));
                self.save(&inner);
                Reply::Ok
            }
            Request::Approvals => Reply::Approvals { approvals: inner.saved.approvals.values().cloned().collect() },
            Request::Approve { key } => {
                let a = inner.saved.approvals.get_mut(&key).context("no such task")?;
                a.approved = now();
                self.audit(&who_name, "approve", format!("{}/{} {}", a.project, a.name, &key[..12]));
                for j in inner.saved.jobs.values_mut().filter(|j| j.approval == key && j.state == State::NeedsApproval) {
                    j.state = State::Queued;
                    j.reason.clear();
                }
                self.schedule(&mut inner);
                self.save(&inner);
                Reply::Ok
            }
            Request::Unapprove { key } => {
                let a = inner.saved.approvals.remove(&key).context("no such task")?;
                self.audit(&who_name, "unapprove", format!("{}/{}", a.project, a.name));
                for j in inner.saved.jobs.values_mut().filter(|j| j.approval == key && matches!(j.state, State::Queued | State::NeedsApproval)) {
                    j.state = State::Cancelled;
                    j.finished = now();
                    j.error = t!("这个任务没有获得核准", "this task was not approved");
                }
                self.fail_followers(&mut inner);
                self.save(&inner);
                Reply::Ok
            }
            Request::StopAll => {
                self.audit(&who_name, "stop_all", "");
                inner.saved.stopped = true;
                let ids: Vec<String> = inner.saved.jobs.values().filter(|j| !j.state.done()).map(|j| j.id.clone()).collect();
                for i in ids {
                    self.cancel(&mut inner, &i);
                }
                self.save(&inner);
                Reply::Ok
            }
            Request::Resume => {
                self.audit(&who_name, "resume", "");
                inner.saved.stopped = false;
                self.schedule(&mut inner);
                self.save(&inner);
                Reply::Ok
            }
            Request::Audit { last } => {
                let text = std::fs::read_to_string(self.home.path("audit.log")).unwrap_or_default();
                let mut entries: Vec<AuditEntry> = text.lines().rev().take(last.min(1000)).filter_map(|l| serde_json::from_str(l).ok()).collect();
                entries.reverse();
                Reply::Audit { entries }
            }
            Request::PutBlobs | Request::GetSource { .. } | Request::GetOutputs { .. } => bail!("handled elsewhere"),
        };
        Ok(reply)
    }

    fn submit(&self, inner: &mut Inner, who: &str, who_name: &str, s: Submit) -> Result<Reply> {
        ensure!(!inner.saved.stopped, t!("现在是“全部停止”，先按恢复", "everything is stopped; resume first"));
        ensure!(!s.chain.is_empty() && s.chain.len() <= 20, "nothing to run");
        let missing = self.store.missing(s.files.iter().map(|f| f.hash.clone()));
        ensure!(missing.is_empty(), "{} files were not sent", missing.len());
        let probe = std::path::Path::new("/x");
        for f in &s.files {
            crate::blobs::safe_join(probe, &f.path)?;
        }
        for c in &s.chain {
            crate::project::check_task(&c.name, &c.task)?;
        }

        let work_id = if s.work.is_empty() { new_id() } else { s.work.clone() };
        let work = match inner.saved.works.get(&work_id) {
            Some(w) => {
                ensure!(w.submitter == who, t!("这个任务是在另一台电脑上开的", "that work was started on another machine"));
                ensure!(w.merged.is_none(), t!("它已经合并了", "it is already merged"));
                ensure!(w.jobs.iter().all(|j| inner.saved.jobs.get(j).is_none_or(|j| j.state.done())), t!("上一轮还在进行中", "the last round is still going"));
                w.clone()
            }
            None => {
                ensure!(s.work.is_empty(), "no such work");
                Work { branch: s.branch.clone(), ..blank_work(&work_id, s.title.clone(), s.project.clone(), who, who_name) }
            }
        };

        let mut ids: Vec<String> = vec![];
        let mut needs_approval = false;
        for c in s.chain {
            let id = new_id();
            let key = approval_key(&s.project, &c.name, &c.task);
            let a = inner.saved.approvals.entry(key.clone()).or_insert_with(|| Approval {
                key: key.clone(),
                project: s.project.clone(),
                name: c.name.clone(),
                task: c.task.clone(),
                approved: 0,
            });
            needs_approval |= a.approved == 0;
            let mut job = blank_job(&id, &work_id, &s.project, c.name, c.task, key, who);
            job.after = ids.last().cloned();
            job.keep = s.keep && job.task.kind == Kind::VmTest;
            if job.task.kind == Kind::Develop {
                job.instruction = s.instruction.clone();
            }
            self.audit(who_name, "submit", format!("{id} {}/{}", s.project, job.name));
            inner.saved.jobs.insert(id.clone(), job);
            ids.push(id);
        }
        write_json(&self.job_file(&ids[0], "source"), &(&s.files, Vec::<String>::new()))?;
        inner
            .saved
            .works
            .insert(work_id.clone(), Work { jobs: ids.clone(), dropped: false, tree: tree_hash(&s.files), full: s.full, note: String::new(), ..work });
        self.make_ready(inner, &ids[0])?;
        self.schedule(inner);
        self.save(inner);
        Ok(Reply::Submitted { work: work_id, jobs: ids, needs_approval })
    }

    /// The job's turn has come: put its files together and see if it is approved.
    fn make_ready(&self, inner: &mut Inner, id: &str) -> Result<()> {
        let job = inner.saved.jobs.get(id).context("no such job")?;
        if let Some(prev) = &job.after {
            let (mut files, _) = self.files(prev, "source")?;
            let (made, deleted) = self.files(prev, "outputs")?;
            let gone: HashSet<&str> = deleted.iter().map(String::as_str).chain(made.iter().map(|f| f.path.as_str())).collect();
            files.retain(|f| !gone.contains(f.path.as_str()));
            files.extend(made);
            if inner.saved.jobs.get(prev).is_some_and(|p| p.task.kind == Kind::Develop)
                && let Some(w) = inner.saved.works.get_mut(&job.work)
            {
                w.tree = tree_hash(&files);
            }
            write_json(&self.job_file(id, "source"), &(files, Vec::<String>::new()))?;
        }
        let ok = inner.saved.approvals.get(&job.approval).is_some_and(|a| a.approved > 0);
        if let Some(job) = inner.saved.jobs.get_mut(id) {
            job.state = if ok { State::Queued } else { State::NeedsApproval };
            job.reason =
                if ok { String::new() } else { t!("等你在主机或管理装置上核准", "waiting for your approval on the host or an owner device") };
        }
        Ok(())
    }

    fn cancel(&self, inner: &mut Inner, id: &str) {
        let offline = inner.saved.jobs.get(id).is_some_and(|j| inner.seen.get(&j.machine).is_none_or(|s| now() - s.at > OFFLINE_AFTER));
        let Some(j) = inner.saved.jobs.get_mut(id) else { return };
        if j.state.done() {
            return;
        }
        if j.state.active() && !offline {
            // The machine has to stop it first.
            j.cancelling = true;
        } else {
            j.state = State::Cancelled;
            j.finished = now();
        }
        self.fail_followers(inner);
    }

    /// Jobs whose earlier step will never finish have nothing to wait for.
    fn fail_followers(&self, inner: &mut Inner) {
        loop {
            let stuck: Vec<String> = inner
                .saved
                .jobs
                .values()
                .filter(|j| j.state == State::Waiting)
                .filter(|j| j.after.as_ref().and_then(|a| inner.saved.jobs.get(a)).is_none_or(|p| p.state.done() && p.state != State::Succeeded))
                .map(|j| j.id.clone())
                .collect();
            if stuck.is_empty() {
                return;
            }
            for id in stuck {
                if let Some(j) = inner.saved.jobs.get_mut(&id) {
                    j.state = State::Cancelled;
                    j.finished = now();
                    j.error = t!("前一步没有成功", "the step before it did not succeed");
                }
            }
        }
    }

    fn sync(&self, inner: &mut Inner, who: &str, res: Resources, active: Vec<String>) -> SyncReply {
        inner.seen.insert(who.into(), Seen { at: now(), res });
        let mut changed = false;
        for j in inner.saved.jobs.values_mut().filter(|j| j.machine == who && j.state.active()) {
            j.lost = false;
            if active.contains(&j.id) {
                changed |= !std::mem::replace(&mut j.delivered, true);
            } else if j.delivered {
                interrupt(j, t!("那台电脑重新启动或关过 masterbrain", "that machine restarted, or masterbrain was closed on it"));
                changed = true;
            }
        }
        self.fail_followers(inner);
        self.schedule(inner);
        let mut out = SyncReply::default();
        for id in &active {
            match inner.saved.jobs.get(id) {
                Some(j) if j.machine == who && j.state.active() => {
                    if j.cancelling {
                        out.cancel.push(id.clone());
                    } else if j.keep {
                        out.keep.push(id.clone());
                    }
                }
                _ => out.cancel.push(id.clone()),
            }
        }
        for j in inner.saved.jobs.values_mut().filter(|j| j.machine == who && j.state == State::Running && !j.delivered) {
            if j.cancelling {
                j.state = State::Cancelled;
                j.finished = now();
                changed = true;
                continue;
            }
            out.start.push(Assignment {
                id: j.id.clone(),
                project: j.project.clone(),
                name: j.name.clone(),
                task: j.task.clone(),
                vm: j.vm.clone(),
                instruction: j.instruction.clone(),
                keep: j.keep,
            });
        }
        if changed || !out.start.is_empty() {
            self.save(inner);
        }
        out
    }

    fn progress(&self, inner: &mut Inner, id: &str, p: Progress) -> Result<()> {
        let job = inner.saved.jobs.get_mut(id).context("no such job")?;
        if !job.state.active() {
            return Ok(());
        }
        job.delivered = true;
        if !p.log.is_empty() {
            let path = self.job_file(id, "log");
            let mut f = std::fs::OpenOptions::new().create(true).append(true).open(&path)?;
            // A repeated report after a lost reply must not write the text twice.
            if f.metadata()?.len() == p.log_offset {
                f.write_all(p.log.as_bytes())?;
            }
            if let Some(l) = p.log.lines().rev().find(|l| !l.trim().is_empty()) {
                job.last_line = l.trim().chars().take(300).collect();
            }
        }
        (job.step, job.step_index, job.step_total) = (p.step, p.step_index, p.step_total);
        (job.mem_mb, job.peak_mb) = (p.mem_mb, p.peak_mb.max(job.peak_mb));
        if p.kept && job.state != State::Kept {
            job.state = State::Kept;
            self.save(inner);
        }
        Ok(())
    }

    fn finish(&self, inner: &mut Inner, id: &str, f: Finish) -> Result<()> {
        let missing = self.store.missing(f.outputs.iter().map(|o| o.hash.clone()));
        ensure!(missing.is_empty(), "{} output files were not sent", missing.len());
        for o in &f.outputs {
            crate::blobs::safe_join(std::path::Path::new("/x"), &o.path)?;
        }
        let job = inner.saved.jobs.get_mut(id).context("no such job")?;
        // A result that comes after the job was given up is still a result.
        if !(job.state.active() || job.state == State::Interrupted) {
            return Ok(());
        }
        write_json(&self.job_file(id, "outputs"), &(&f.outputs, &f.deleted))?;
        job.state = match (f.cancelled || job.cancelling, f.ok) {
            (true, _) => State::Cancelled,
            (_, true) => State::Succeeded,
            _ => State::Failed,
        };
        job.finished = now();
        (job.lost, job.cancelling, job.mem_mb) = (false, false, 0);
        (job.exit_code, job.error, job.summary) = (f.exit_code, f.error, f.summary);
        job.peak_mb = job.peak_mb.max(f.peak_mb);
        job.outputs = f.outputs.len();
        let (state, name) = (job.state, format!("{}/{}", job.project, job.name));
        if state == State::Succeeded && matches!(job.task.kind, Kind::Build | Kind::Test) && job.peak_mb > 0 {
            let list = inner.saved.peaks.entry(name).or_default();
            list.push(job.peak_mb);
            if list.len() > 5 {
                list.remove(0);
            }
            job.advice = advice(list, job.reserved_mb);
        }
        self.audit(&job.machine_name.clone(), "finish", format!("{id} {state:?} exit={}", job.exit_code));
        let next: Vec<String> =
            inner.saved.jobs.values().filter(|j| j.after.as_deref() == Some(id) && j.state == State::Waiting).map(|j| j.id.clone()).collect();
        if state == State::Succeeded {
            for n in next {
                self.make_ready(inner, &n)?;
            }
            let work = inner.saved.jobs.get(id).map(|j| j.work.clone()).unwrap_or_default();
            // A develop session with nothing after it still changes the code.
            let develop = inner.saved.jobs.get(id).is_some_and(|j| j.task.kind == Kind::Develop);
            if develop
                && let Some(w) = inner.saved.works.get_mut(&work)
                && w.jobs.last().is_some_and(|l| l == id)
            {
                w.tree.clear();
            }
        }
        self.fail_followers(inner);
        Ok(())
    }

    fn schedule(&self, inner: &mut Inner) {
        if inner.saved.stopped {
            return;
        }
        let mut waiting: Vec<(u64, String)> = inner.saved.jobs.values().filter(|j| j.state == State::Queued).map(|j| (j.created, j.id.clone())).collect();
        waiting.sort();
        // Machines set aside for a job that has waited long.
        let mut set_aside: HashSet<String> = HashSet::new();
        for (_, id) in waiting {
            let Some(job) = inner.saved.jobs.get(&id) else { continue };
            let task = job.task.clone();
            let loads = loads(&inner.saved);
            let empty = Vec::new();
            let machines: Vec<ledger::Machine> = inner
                .saved
                .devices
                .values()
                .filter(|d| !set_aside.contains(&d.id))
                .filter_map(|d| {
                    let seen = inner.seen.get(&d.id)?;
                    Some(ledger::Machine {
                        id: &d.id,
                        name: &d.name,
                        online: now() - seen.at <= OFFLINE_AFTER,
                        res: &seen.res,
                        loads: loads.get(&d.id).unwrap_or(&empty),
                        has_files: inner.saved.jobs.values().any(|j| j.machine == d.id && j.project == job.project),
                    })
                })
                .collect();
            let choice = ledger::choose(&machines, &task);
            if let Err((_, true)) = choice
                && now() - job.created > PATIENCE
            {
                let best = machines
                    .iter()
                    .filter(|m| m.online && matches!(ledger::fit(m, &task), ledger::Fit::Later(_)))
                    .max_by_key(|m| ledger::book(m.res, m.loads).limit_mb);
                if let Some(m) = best {
                    set_aside.insert(m.id.to_string());
                }
            }
            let name = |id: &str| inner.saved.devices.get(id).map(|d| d.name.clone()).unwrap_or_default();
            let placed = choice.map(|p| (name(&p.machine), p));
            let Some(job) = inner.saved.jobs.get_mut(&id) else { continue };
            match placed {
                Ok((machine_name, p)) => {
                    self.audit(&machine_name, "assign", format!("{id} {}/{} {} MB", job.project, job.name, p.reserve_mb));
                    job.state = State::Running;
                    job.started = now();
                    (job.reason, job.why) = (String::new(), vec![]);
                    job.step = t!("准备文件", "getting files");
                    (job.machine, job.machine_name, job.vm) = (p.machine, machine_name, p.vm);
                    (job.reserved_mb, job.reserved_cpus) = (p.reserve_mb, p.cpus);
                }
                Err((why, could_wait)) => {
                    job.reason = if why.is_empty() {
                        t!("没有电脑在线上", "no machine is online")
                    } else if could_wait {
                        t!("排队：现在没有电脑有空位", "queued: no machine has room right now")
                    } else {
                        t!("没有一台电脑能接：要先改设置", "no machine can take it until a setting changes")
                    };
                    job.why = why;
                }
            }
        }
    }

    /// Housekeeping, run every couple of seconds.
    pub fn tick(&self) {
        let mut inner = self.lock();
        let time = now();
        let mut changed = false;
        let last: HashMap<String, u64> = inner.seen.iter().map(|(k, s)| (k.clone(), s.at)).collect();
        for j in inner.saved.jobs.values_mut().filter(|j| j.state.active()) {
            let quiet = time.saturating_sub(last.get(&j.machine).copied().unwrap_or(j.started));
            if quiet > OFFLINE_AFTER {
                j.lost = true;
            }
            if quiet > OFFLINE_AFTER && j.cancelling {
                j.state = State::Cancelled;
                j.finished = time;
                changed = true;
            } else if quiet > GIVE_UP_AFTER {
                interrupt(j, t!("和那台电脑失去联系太久", "that machine has been out of reach for too long"));
                changed = true;
            }
        }
        if changed {
            self.fail_followers(&mut inner);
            self.save(&inner);
        }
        self.schedule(&mut inner);
    }

    /// Drops old jobs and files that nothing uses any more.
    pub fn clean(&self) {
        let mut inner = self.lock();
        let time = now();
        let old: Vec<String> =
            inner.saved.jobs.values().filter(|j| j.state.done() && time.saturating_sub(j.finished) > KEEP_JOBS).map(|j| j.id.clone()).collect();
        for id in &old {
            inner.saved.jobs.remove(id);
            for what in ["source", "outputs", "log"] {
                let _ = std::fs::remove_file(self.job_file(id, what));
            }
        }
        let Inner { saved, .. } = &mut *inner;
        saved.works.retain(|_, w| {
            let ended = w.merged.is_some() || w.dropped || w.branch.is_empty();
            !(ended && time.saturating_sub(w.created) > KEEP_JOBS && w.jobs.iter().all(|j| !saved.jobs.contains_key(j)))
        });
        self.save(&inner);
        drop(inner);
        let _ = self.store.prune(Duration::from_secs(14 * 24 * 3600));
    }

    fn overview(&self, inner: &Inner, who: &str) -> Overview {
        let loads = loads(&inner.saved);
        let empty = Vec::new();
        let machines = inner
            .saved
            .devices
            .values()
            .map(|d| {
                let seen = inner.seen.get(&d.id);
                let res = seen.map(|s| s.res.clone()).unwrap_or_default();
                let b = ledger::book(&res, loads.get(&d.id).unwrap_or(&empty));
                MachineView {
                    id: d.id.clone(),
                    name: d.name.clone(),
                    online: seen.is_some_and(|s| now() - s.at <= OFFLINE_AFTER),
                    last_seen: seen.map_or(0, |s| s.at),
                    resources: res,
                    limit_mb: b.limit_mb,
                    available_mb: b.available_mb,
                    vms_mb: b.vms_mb,
                    jobs_mb: b.jobs_mb,
                    free_cpus: b.free_cpus,
                }
            })
            .collect();
        let mut works: Vec<Work> = inner.saved.works.values().cloned().collect();
        for w in &mut works {
            w.stage = Some(stage(w, &inner.saved.jobs));
        }
        works.sort_by_key(|w| std::cmp::Reverse(w.created));
        works.truncate(200);
        let shown: HashSet<&String> = works.iter().flat_map(|w| &w.jobs).collect();
        let jobs = inner.saved.jobs.values().filter(|j| shown.contains(&j.id)).cloned().collect();
        let owner = inner.saved.devices.get(who).is_some_and(|d| d.owner);
        Overview { host_name: self.name.clone(), stopped: inner.saved.stopped, machines, works, jobs, owner }
    }
}

fn loads(saved: &Saved) -> HashMap<String, Vec<Load>> {
    let mut out: HashMap<String, Vec<Load>> = HashMap::new();
    for j in saved.jobs.values().filter(|j| j.state.active()) {
        out.entry(j.machine.clone()).or_default().push(Load {
            kind: Some(j.task.kind),
            reserved_mb: j.reserved_mb,
            used_mb: j.mem_mb,
            cpus: j.reserved_cpus,
            vm: j.vm.clone(),
        });
    }
    out
}

/// Suggests a memory setting from what past runs really used.
fn advice(peaks: &[u64], reserved: u64) -> String {
    let top = peaks.iter().copied().max().unwrap_or(0);
    let better = (top * 5 / 4).div_ceil(512) * 512;
    if reserved == 0 || (better <= reserved && better * 4 >= reserved * 3) {
        return String::new();
    }
    t!(
        "最近 {} 次最多用了 {} MB，建议把 memory_mb 设成 {}（现在是 {}）",
        "the last {} runs used up to {} MB; consider setting memory_mb to {} (now {})",
        peaks.len(),
        top,
        better,
        reserved
    )
}

fn interrupt(j: &mut Job, why: String) {
    j.state = if j.cancelling { State::Cancelled } else { State::Interrupted };
    j.finished = now();
    j.lost = false;
    j.error = why;
}

fn reset(j: &mut Job) {
    *j = Job {
        after: j.after.take(),
        instruction: std::mem::take(&mut j.instruction),
        keep: j.keep,
        ..blank_job(&j.id, &j.work, &j.project, j.name.clone(), j.task.clone(), j.approval.clone(), &j.submitter)
    };
}

fn blank_work(id: &str, title: String, project: String, who: &str, who_name: &str) -> Work {
    Work {
        id: id.into(),
        title,
        project,
        branch: String::new(),
        submitter: who.into(),
        submitter_name: who_name.into(),
        created: now(),
        jobs: vec![],
        merged: None,
        dropped: false,
        tree: String::new(),
        full: false,
        note: String::new(),
        stage: None,
    }
}

fn blank_job(id: &str, work: &str, project: &str, name: String, task: Task, approval: String, submitter: &str) -> Job {
    Job {
        id: id.into(),
        work: work.into(),
        project: project.into(),
        name,
        task,
        approval,
        submitter: submitter.into(),
        after: None,
        instruction: String::new(),
        state: State::Waiting,
        reason: String::new(),
        why: vec![],
        machine: String::new(),
        machine_name: String::new(),
        vm: String::new(),
        keep: false,
        cancelling: false,
        delivered: false,
        lost: false,
        reserved_mb: 0,
        reserved_cpus: 0,
        mem_mb: 0,
        peak_mb: 0,
        step: String::new(),
        step_index: 0,
        step_total: 0,
        last_line: String::new(),
        created: now(),
        started: 0,
        finished: 0,
        exit_code: 0,
        error: String::new(),
        summary: vec![],
        outputs: 0,
        advice: String::new(),
    }
}

fn short(id: &str) -> String {
    id.chars().take(10).collect()
}

/// Names come from the other machine and are shown to the person, so keep them short and plain.
fn clean_name(s: &str) -> String {
    let s: String = s.chars().filter(|c| c.is_alphanumeric() || " -_.".contains(*c)).take(40).collect();
    if s.trim().is_empty() { "computer".into() } else { s.trim().into() }
}
