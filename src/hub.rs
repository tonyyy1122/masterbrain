//! The host: who is paired, what is approved, which jobs exist and where they run.

use crate::blobs::{Store, tree_hash};
use crate::config::{Home, read_json, write_json};
use crate::desktop::Desktop;
use crate::files::Files;
use crate::ledger::{self, Load};
use crate::net::{self, Rx, Tx, read_msg, read_small, write_msg};
use crate::phone::{Entry, Greeting, TRIES};
use crate::proto::*;
use crate::t;
use crate::trust::{Rules, approval_key, overlay};
use anyhow::{Context, Result, bail, ensure};
use iroh::endpoint::{Connection, Incoming};
use iroh::{Endpoint, SecretKey};
use serde::{Deserialize, Serialize};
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
    /// Every rule from the first on. Who is paired and what is approved comes from here.
    rules: Vec<Signed>,
    /// Tasks that have been asked for, whether approved or not.
    approvals: BTreeMap<String, Approval>,
    works: BTreeMap<String, Work>,
    jobs: BTreeMap<String, Job>,
    /// Highest memory use of the last few runs, by project and task.
    peaks: BTreeMap<String, Vec<u64>>,
    /// Which version to be on. The host only passes it on.
    decided: crate::update::Decided,
    /// The latest `Settings` for each machine. Those, too, are only passed on.
    settings: BTreeMap<String, Signed>,
}

struct Seen {
    at: u64,
    res: Resources,
}

#[derive(Default)]
struct Pairing {
    /// What names each open code, and when it stops working.
    codes: Vec<(String, u64)>,
    pending: HashMap<String, Joining>,
}

/// A machine that waits to be let in. Each sender is used once.
struct Joining {
    info: PendingPair,
    nonce: Option<oneshot::Sender<String>>,
    answer: Option<oneshot::Sender<bool>>,
}

struct Inner {
    saved: Saved,
    /// What `saved.rules` add up to.
    rules: Rules,
    /// The minute of the last note about a stranger, and how many came in it.
    strangers: (u64, u32),
    heard: HashMap<String, Signed>,
    /// When this run began. Before that, nobody could be heard.
    since: u64,
    seen: HashMap<String, Seen>,
    conns: HashMap<String, Vec<Connection>>,
    pairing: Pairing,
    phone: Entry,
}

pub struct Hub {
    id: String,
    /// Only to let in a laptop by phone, which nobody is here to sign for.
    key: SecretKey,
    name: String,
    home: Home,
    pub store: Store,
    ep: OnceLock<Endpoint>,
    inner: Mutex<Inner>,
    /// How often to cut the line instead of telling a laptop that it is in.
    #[cfg(test)]
    pub lose_answers: std::sync::atomic::AtomicU32,
}

fn new_id() -> String {
    // Without letters and digits that look alike.
    const SET: &[u8] = b"abcdefghjkmnpqrstuvwxyz23456789";
    (0..7).map(|_| SET[rand::random_range(0..SET.len())] as char).collect()
}

/// The name it asks for, or one like it if another machine has that already.
pub fn free_name(rules: &Rules, id: &str, want: &str) -> String {
    let taken = |n: &str| rules.members.values().any(|m| m.id != id && m.name == n);
    (1..).map(|n| if n == 1 { want.to_string() } else { format!("{want}-{n}") }).find(|n| !taken(n)).unwrap_or_default()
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
    pub fn open(home: &Home, key: &SecretKey, name: String) -> Result<Arc<Hub>> {
        let mut saved: Saved = read_json(&home.path("host.json"))?.unwrap_or_default();
        let id = key.public().to_string();
        if saved.rules.is_empty() {
            saved.rules.push(Rules::found(key, &clean_name(&name), std::env::consts::OS)?);
        }
        let rules = Rules::read(&saved.rules).context("host.json")?;
        ensure!(rules.host == id, "host.json belongs to another machine's key");
        std::fs::create_dir_all(home.path("jobs"))?;
        let phone = Entry::load(home, &rules)?;
        let hub = Hub {
            id,
            key: key.clone(),
            name,
            store: Store::at(home.path("files"))?,
            home: home.clone(),
            ep: OnceLock::new(),
            inner: Mutex::new(Inner {
                saved,
                rules,
                strangers: (0, 0),
                heard: HashMap::new(),
                since: now(),
                seen: HashMap::new(),
                conns: HashMap::new(),
                pairing: Pairing::default(),
                phone,
            }),
            #[cfg(test)]
            lose_answers: Default::default(),
        };
        {
            let mut inner = hub.lock();
            // Jobs from before orders were signed cannot be run by anyone.
            for j in inner.saved.jobs.values_mut().filter(|j| !j.state.done() && !hub.job_file(&j.id, "order").exists()) {
                (j.state, j.finished) = (State::Cancelled, now());
                j.error = t!("更新之後要重新送一次", "send it again after the update");
            }
            hub.save(&inner);
        }
        Ok(Arc::new(hub))
    }

    /// For the host's own use, which need not ask over the network.
    pub fn rules(&self) -> Rules {
        self.lock().rules.clone()
    }

    /// Whether a machine other than this one is connected.
    pub fn has_company(&self) -> bool {
        self.lock().seen.iter().any(|(id, s)| *id != self.id && now() - s.at <= OFFLINE_AFTER)
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    // ---- What someone who has broken into the host could do, for the tests ----

    #[cfg(test)]
    pub fn hand_out(&self, like: &str, id: &str) {
        let mut inner = self.lock();
        let j = Job { id: id.into(), state: State::Running, delivered: false, ..inner.saved.jobs[like].clone() };
        inner.saved.jobs.insert(id.into(), j);
    }
    #[cfg(test)]
    pub fn hand_out_to(&self, like: &str, id: &str, machine: &str) {
        self.hand_out(like, id);
        self.lock().saved.jobs.get_mut(id).unwrap().machine = machine.into();
    }
    #[cfg(test)]
    pub fn want_anyway(&self, note: Signed) {
        self.lock().saved.decided.note = Some(note);
    }
    #[cfg(test)]
    pub fn forget_last_rule(&self) {
        let mut inner = self.lock();
        inner.saved.rules.pop();
        inner.rules = Rules::read(&inner.saved.rules).unwrap();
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

    /// Strangers can knock as often as they like, but not fill the disk.
    fn audit_stranger(&self, id: &str, action: &str, detail: String) {
        let minute = now() / 60;
        let mut inner = self.lock();
        if inner.strangers.0 != minute {
            inner.strangers = (minute, 0);
        }
        inner.strangers.1 += 1;
        let n = inner.strangers.1;
        drop(inner);
        if n <= 5 {
            // Part of it may be what the stranger sent.
            self.audit(&short(id), action, detail.chars().take(120).collect::<String>());
        }
    }

    // ---- Network side ----

    /// Accepts machines until the endpoint closes.
    pub async fn listen(self: Arc<Self>, ep: Endpoint, files: Arc<Files>, desktop: Arc<Desktop>) {
        let _ = self.ep.set(ep.clone());
        let slots = Arc::new(tokio::sync::Semaphore::new(64));
        // Machines that are joining wait for a person. They must not keep out those that belong here.
        let guests = Arc::new(tokio::sync::Semaphore::new(64));
        while let Some(incoming) = ep.accept().await {
            let Ok(slot) = slots.clone().try_acquire_owned() else {
                incoming.refuse();
                continue;
            };
            let (hub, guests, files, desktop) = (self.clone(), guests.clone(), files.clone(), desktop.clone());
            tokio::spawn(async move { hub.greet(incoming, slot, guests, files, desktop).await });
        }
    }

    async fn greet(
        self: Arc<Self>,
        incoming: Incoming,
        slot: tokio::sync::OwnedSemaphorePermit,
        guests: Arc<tokio::sync::Semaphore>,
        files: Arc<Files>,
        desktop: Arc<Desktop>,
    ) {
        let Ok(Ok(conn)) = tokio::time::timeout(Duration::from_secs(20), incoming).await else { return };
        let id = conn.remote_id().to_string();
        let mut slot = Some(slot);
        let mut guest = if conn.alpn() == ALPN_MAIN {
            None
        } else {
            let Ok(g) = guests.try_acquire_owned() else {
                conn.close(503u32.into(), b"busy");
                return;
            };
            slot = None;
            Some(g)
        };
        if conn.alpn() == ALPN_PAIR {
            if let Err(e) = self.pair(&id, &conn).await {
                self.audit_stranger(&id, "pair_refused", e.to_string());
                conn.close(403u32.into(), b"refused");
            }
            return;
        }
        if conn.alpn() == ALPN_PHONE {
            if let Err(e) = self.phone(&id, &conn).await {
                self.audit_stranger(&id, "phone_refused", e.to_string());
                conn.close(403u32.into(), b"refused");
            }
            return;
        }
        // The key was proven in the handshake. If it is not on the list, not a
        // single request is read.
        if !self.lock().rules.members.contains_key(&id) {
            self.audit_stranger(&id, "refused", t!("沒配對的電腦想連線", "an unpaired machine tried to connect"));
            conn.close(403u32.into(), b"not paired");
            return;
        }
        drop(slot);
        guest.take();
        if conn.alpn() == ALPN_FILES {
            files.serve(conn).await;
            return;
        }
        if conn.alpn() == ALPN_DESKTOP {
            desktop.serve(conn).await;
            return;
        }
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
        // With no code open, a stranger is not even listened to.
        {
            let mut inner = self.lock();
            inner.pairing.codes.retain(|(_, until)| *until > now());
            ensure!(!inner.pairing.codes.is_empty(), "no code is open");
        }
        let (mut tx, mut rx) = tokio::time::timeout(Duration::from_secs(20), conn.accept_bi()).await??;
        let req: PairRequest = tokio::time::timeout(Duration::from_secs(20), read_small(&mut rx)).await??;
        let commit: String = req.commit.chars().take(64).collect();
        let (send_nonce, nonce) = oneshot::channel();
        let (send_answer, answer) = oneshot::channel();
        let code = {
            let mut inner = self.lock();
            let at = inner.pairing.codes.iter().position(|(g, until)| *g == req.gate && *until > now()).context("unknown or expired code")?;
            // Works once, whatever the person answers.
            let code = inner.pairing.codes.remove(at);
            let info = PendingPair {
                id: id.into(),
                name: clean_name(&req.name),
                os: clean_name(&req.os),
                gate: req.gate,
                commit: commit.clone(),
                reveal: String::new(),
                version: clean_name(&req.version),
            };
            // A second try by the same machine takes the place of its first one.
            inner.pairing.pending.insert(id.into(), Joining { info, nonce: Some(send_nonce), answer: Some(send_answer) });
            code
        };
        let talk = async {
            let nonce = tokio::time::timeout(Duration::from_secs(50), nonce).await??;
            write_msg(&mut tx, &Reply::PairNonce { nonce }).await?;
            let reveal: String = tokio::time::timeout(Duration::from_secs(20), read_small(&mut rx)).await??;
            ensure!(reveal.len() == 64, "bad reveal");
            if let Some(j) = self.lock().pairing.pending.get_mut(id).filter(|j| j.info.commit == commit) {
                j.info.reveal = reveal;
            }
            anyhow::Ok(tokio::time::timeout(Duration::from_secs(CODE_LIFETIME), answer).await??)
        };
        let yes = tokio::select! {
            r = talk => r.unwrap_or(false),
            _ = conn.closed() => false,
        };
        let rules = {
            let mut inner = self.lock();
            if inner.pairing.pending.get(id).is_some_and(|j| j.info.commit == commit)
                && let Some(gone) = inner.pairing.pending.remove(id)
                && gone.nonce.is_some()
            {
                // It left before the control computer had anything to do with it.
                inner.pairing.codes.push(code);
            }
            inner.saved.rules.clone()
        };
        let reply = if yes {
            Reply::Paired { host_name: self.name.clone(), rules }
        } else {
            Reply::Error { message: t!("主機沒有同意這台電腦加入", "the host did not let this machine join") }
        };
        write_msg(&mut tx, &reply).await?;
        tx.finish()?;
        let _ = tokio::time::timeout(Duration::from_secs(10), conn.closed()).await;
        Ok(())
    }

    // ---- Setting up by phone. See `phone` ----

    /// Only this machine's own page gets here, never a request over the network.
    pub fn with_phone<T>(&self, f: impl FnOnce(&mut Entry, &Rules) -> Result<T>) -> Result<T> {
        let mut inner = self.lock();
        let Inner { phone, rules, .. } = &mut *inner;
        ensure!(
            rules.owner(&self.id),
            t!("這台主機已經不能核准，請用指揮電腦加電腦", "this host may not approve any more; add computers from a control computer")
        );
        f(phone, rules)
    }

    pub fn phone_view(&self) -> serde_json::Value {
        self.lock().phone.view(now())
    }

    pub fn note_phone(&self, action: &str) {
        self.audit(&self.name, action, "");
    }

    async fn phone(&self, id: &str, conn: &Connection) -> Result<()> {
        ensure!(self.lock().phone.listening(now()), "not open");
        let (mut tx, mut rx) = tokio::time::timeout(Duration::from_secs(10), conn.accept_bi()).await??;
        let hello: PhoneHello = tokio::time::timeout(Duration::from_secs(10), read_small(&mut rx)).await??;
        // Whoever does not know the code's secret is sent away here, and uses up no tries.
        let greeting = {
            let mut inner = self.lock();
            let owner = inner.rules.owner(id);
            inner.phone.greet(&hello.gate, id, owner, &self.name, now())?
        };
        let (say, over) = match greeting {
            Greeting::Ready(say) => (say, false),
            Greeting::Over(say) => (say, true),
            Greeting::Again { index, proof } => (self.phone_in(index, proof), true),
        };
        #[cfg(test)]
        self.lose(&say)?;
        write_msg(&mut tx, &say).await?;
        tx.finish()?;
        // The person now looks at the phone and types.
        loop {
            if over {
                break;
            }
            let Ok(next) = tokio::time::timeout(Duration::from_secs(15 * 60), conn.accept_bi()).await else { break };
            let Ok((mut tx, mut rx)) = next else { return Ok(()) };
            let t: PhoneTry = tokio::time::timeout(Duration::from_secs(10), read_small(&mut rx)).await??;
            let (attempt, halves) = self.lock().phone.begin(&hello.gate, id, &self.id, &t.halves, now())?;
            write_msg(&mut tx, &PhoneSay::Halves { halves }).await?;
            let proofs: Vec<String> = tokio::time::timeout(Duration::from_secs(20), read_small(&mut rx)).await??;
            let say = self.phone_judge(id, &t, &attempt, &proofs)?;
            #[cfg(test)]
            self.lose(&say)?;
            write_msg(&mut tx, &say).await?;
            tx.finish()?;
            if !matches!(say, PhoneSay::Wrong { .. }) {
                break;
            }
        }
        let _ = tokio::time::timeout(Duration::from_secs(10), conn.closed()).await;
        Ok(())
    }

    #[cfg(test)]
    fn lose(&self, say: &PhoneSay) -> Result<()> {
        use std::sync::atomic::Ordering::Relaxed;
        let lose = matches!(say, PhoneSay::In { .. }) && self.lose_answers.fetch_update(Relaxed, Relaxed, |n| n.checked_sub(1)).is_ok();
        ensure!(!lose, "lost");
        Ok(())
    }

    /// All in one go, so that two laptops cannot both be the first.
    fn phone_judge(&self, id: &str, t: &PhoneTry, attempt: &crate::phone::Try, proofs: &[String]) -> Result<PhoneSay> {
        let mut inner = self.lock();
        let Some(index) = inner.phone.judge(attempt, id, proofs, now())? else {
            let say = inner.phone.wrong();
            drop(inner);
            let left = if let PhoneSay::Wrong { left, .. } = say { left } else { 0 };
            self.audit(&short(id), "phone_wrong", t!("還能試 {} 次，共 {} 次", "{} of {} tries left", left, TRIES));
            return Ok(say);
        };
        let name = free_name(&inner.rules, id, &clean_name(&t.name));
        let device = Device { id: id.into(), name, os: clean_name(&t.os), owner: true, submit: true, work: true, paired: now() };
        let rule = inner.rules.write(&self.key, Change::Device { device })?;
        // This also closes the way in.
        ensure!(matches!(self.change(&mut inner, &self.id, &self.name, rule)?, Reply::Ok), "the rules have changed");
        drop(inner);
        Ok(self.phone_in(index, attempt.proof(index)))
    }

    fn phone_in(&self, index: usize, proof: String) -> PhoneSay {
        PhoneSay::In { index, proof, host_name: self.name.clone(), addr: self.addr(), rules: self.lock().saved.rules.clone() }
    }

    fn addr(&self) -> HostAddr {
        self.ep.get().map(net::addr_of).unwrap_or_else(|| HostAddr { id: self.id.clone(), ..Default::default() })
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
    ///
    /// This keeps honest machines in order. What a machine runs does not rest on
    /// it: each checks the signatures itself.
    fn may(&self, who: &str, req: &Request) -> Result<()> {
        let inner = self.lock();
        let device = inner.rules.members.get(who).with_context(net::not_paired)?;
        let sends = inner.rules.may_send(who);
        let jobs = &inner.saved.jobs;
        let own = |id: &str| jobs.get(id).is_some_and(|j| j.machine == who || j.submitter == who);
        let only_works = || t!("這台是工作電腦，不能送出工作，也看不到別台的工作", "this machine only does work; it may not send any or see that of others");
        match req {
            Request::Change { .. }
            | Request::Want { .. }
            | Request::Set { .. }
            | Request::PairOpen { .. }
            | Request::PairPending
            | Request::PairNonce { .. }
            | Request::PairRefuse { .. }
            | Request::Approvals
            | Request::Dismiss { .. }
            | Request::StopAll
            | Request::Resume
            | Request::Audit { .. } => {
                ensure!(device.owner, t!("只有指揮電腦能做這件事", "only a control computer may do this"));
            }
            Request::Submit(_) | Request::StartWork { .. } | Request::Retry { .. } | Request::Keep { .. } => {
                ensure!(sends, only_works());
            }
            Request::Log { id, .. } | Request::Outputs { id } | Request::GetOutputs { id, .. } => ensure!(sends || own(id), only_works()),
            Request::Cancel { id } => {
                ensure!(sends || own(id) || inner.saved.works.get(id).is_some_and(|w| w.jobs.iter().any(|j| own(j))), only_works());
            }
            Request::PutBlobs | Request::MissingBlobs { .. } => {
                // A machine that only works has files to hand in for jobs of its own.
                let recent = |j: &&Job| j.machine == who && (!j.state.done() || now() - j.finished < GIVE_UP_AFTER * 2);
                ensure!(sends || jobs.values().any(|j| recent(&j)), only_works());
            }
            Request::Source { id } | Request::GetSource { id, .. } | Request::Progress { id, .. } | Request::Finish { id, .. } => {
                let job = jobs.get(id).context("no such job")?;
                ensure!(job.machine == who, "that job belongs to another machine");
            }
            Request::Merged { id, .. } | Request::Note { id, .. } => {
                let work = inner.saved.works.get(id).context("no such work")?;
                ensure!(work.submitter == who, "that work was started on another machine");
            }
            Request::Hello | Request::Overview | Request::Sync { .. } | Request::Rules { .. } | Request::Wanted => {}
        }
        Ok(())
    }

    /// The signed order of a job, and which step it is.
    fn order(&self, inner: &Inner, id: &str) -> Result<(Signed, usize)> {
        let index = inner.saved.jobs.get(id).context("no such job")?.index;
        Ok((read_json(&self.job_file(id, "order"))?.context("this job has no order")?, index))
    }

    fn result(&self, id: &str) -> Result<Signed> {
        read_json(&self.job_file(id, "result"))?.context("this job has no result")
    }

    /// A rule that a control computer has signed takes effect.
    fn change(&self, inner: &mut Inner, who: &str, who_name: &str, rule: Signed) -> Result<Reply> {
        ensure!(rule.by == who, "that rule is signed by another machine");
        let r: Rule = rule.open()?;
        if r.seq != inner.rules.seq + 1 || r.prev != inner.rules.head {
            return Ok(Reply::Behind);
        }
        let before = inner.rules.clone();
        let change = inner.rules.add(&rule)?;
        inner.saved.rules.push(rule);
        // Others never go back to an older list, so it must not be lost here.
        if let Err(e) = write_json(&self.home.path("host.json"), &inner.saved) {
            inner.saved.rules.pop();
            inner.rules = before;
            return Err(e);
        }
        match change {
            Change::Start { .. } => {}
            Change::Device { device: d } => {
                let what = format!("{} {} owner={} submit={}", d.name, short(&d.id), d.owner, d.submit);
                self.audit(who_name, if before.members.contains_key(&d.id) { "set_device" } else { "paired" }, what);
                if before.members.get(&d.id).is_none_or(|m| m.paired != d.paired) {
                    inner.saved.settings.remove(&d.id);
                }
                if let Some(tell) = inner.pairing.pending.get_mut(&d.id).and_then(|j| j.answer.take()) {
                    let _ = tell.send(true);
                }
                // The phone is for the first control computer only, however that came in,
                // and only while the host itself may decide.
                let end = if d.id == self.id {
                    (!d.owner).then_some((Why::Closed, None))
                } else {
                    (d.owner && !before.owner(&d.id)).then_some((Why::Used, Some(&d)))
                };
                if let Some((why, by)) = end {
                    inner.phone.close(why, by)?;
                }
            }
            Change::Remove { id } => {
                self.audit(who_name, "removed", format!("{} {}", before.members.get(&id).map_or("", |d| &d.name), short(&id)));
                for c in inner.conns.remove(&id).unwrap_or_default() {
                    c.close(403u32.into(), b"removed");
                }
                inner.seen.remove(&id);
                inner.heard.remove(&id);
                inner.saved.settings.remove(&id);
                for j in inner.saved.jobs.values_mut().filter(|j| j.machine == id && j.state.active()) {
                    interrupt(j, t!("那台電腦已被移除", "that machine was removed"));
                }
                self.fail_followers(inner);
            }
            Change::Approve { key, project, name } => {
                self.audit(who_name, "approve", format!("{project}/{name} {}", short(&key)));
                for j in inner.saved.jobs.values_mut().filter(|j| j.approval == key && j.state == State::NeedsApproval) {
                    j.state = State::Queued;
                    j.reason.clear();
                }
            }
            Change::Unapprove { key } => {
                self.audit(who_name, "unapprove", short(&key));
                inner.saved.approvals.remove(&key);
                self.refuse(inner, &key);
                // What is running stops, too.
                let running: Vec<String> = inner.saved.jobs.values().filter(|j| j.approval == key && j.state.active()).map(|j| j.id.clone()).collect();
                for id in running {
                    self.cancel(inner, &id);
                }
            }
        }
        self.schedule(inner);
        self.save(inner);
        Ok(Reply::Ok)
    }

    /// Jobs of a task that the person does not want do not run.
    fn refuse(&self, inner: &mut Inner, key: &str) {
        for j in inner.saved.jobs.values_mut().filter(|j| j.approval == key && matches!(j.state, State::Queued | State::NeedsApproval)) {
            (j.state, j.finished) = (State::Cancelled, now());
            j.error = t!("這個任務沒有獲得核准", "this task was not approved");
        }
        self.fail_followers(inner);
    }

    fn files(&self, id: &str, what: &str) -> Result<(Vec<FileRef>, Vec<String>)> {
        Ok(read_json(&self.job_file(id, what))?.unwrap_or_default())
    }

    fn check_wanted(&self, id: &str, what: &str, hashes: &[String]) -> Result<()> {
        ensure!(valid_id(id), "bad id");
        let (files, _) = self.files(id, what)?;
        let have: HashSet<&str> = files.iter().map(|f| f.hash.as_str()).collect();
        ensure!(hashes.iter().all(|h| have.contains(h.as_str())), "that file is not part of the job");
        Ok(())
    }

    fn answer(&self, who: &str, req: Request) -> Result<Reply> {
        let mut inner = self.lock();
        let who_name = inner.rules.members.get(who).map(|d| d.name.clone()).unwrap_or_default();
        let reply = match req {
            Request::Hello => Reply::Hello { host_name: self.name.clone(), addr: self.addr() },
            Request::Overview => Reply::Overview(Box::new(self.overview(&inner, who))),
            Request::MissingBlobs { hashes } => {
                drop(inner);
                return Ok(Reply::Hashes { hashes: self.store.missing(hashes) });
            }

            Request::StartWork { title, project, branch } => {
                ensure!(title.len() + project.len() + branch.len() <= 4000, "too much at once");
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
                if let Some(j) = work.jobs.first() {
                    // Say so here rather than let every machine turn it down.
                    let (order, _) = self.order(&inner, j)?;
                    inner.rules.check_order(&order, Some(now()))?;
                }
                let mut first = true;
                for j in &work.jobs {
                    let Some(job) = inner.saved.jobs.get_mut(j) else { continue };
                    ensure!(job.state.done() || job.state == State::Waiting, t!("還在進行中", "it is still going"));
                    if job.state == State::Succeeded {
                        continue;
                    }
                    reset(job);
                    for what in ["log", "outputs", "result"] {
                        let _ = std::fs::remove_file(self.job_file(j, what));
                    }
                    if std::mem::take(&mut first) {
                        self.make_ready(&mut inner, j)?;
                    }
                }
                if let Some(w) = inner.saved.works.get_mut(&id) {
                    w.dropped = false;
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
                    .with_context(|| t!("沒有還在進行的虛擬機測試", "there is no VM test still going"))?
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
                let (order, index) = self.order(&inner, &id)?;
                Reply::Outcome { order, index, outcome: self.result(&id)? }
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
                let note: String = note.chars().take(4000).collect();
                if let Some(w) = inner.saved.works.get_mut(&id) {
                    w.note = note;
                }
                self.save(&inner);
                Reply::Ok
            }

            Request::Sync { resources, active, heard } => {
                // Everyone is shown this, so one machine must not make it too long to send.
                ensure!(serde_json::to_vec(&resources)?.len() <= 256 * 1024 && active.len() <= 1000, "too much at once");
                if heard.by == who && heard.body.len() < 1000 {
                    inner.heard.insert(who.into(), heard);
                }
                Reply::Sync(self.sync(&mut inner, who, *resources, active))
            }
            Request::Source { id } => {
                // The steps before it, from the first on.
                let mut before: Vec<String> = vec![];
                let mut at = inner.saved.jobs.get(&id).and_then(|j| j.after.clone());
                while let Some(a) = at.filter(|_| before.len() < 20) {
                    at = inner.saved.jobs.get(&a).and_then(|j| j.after.clone());
                    before.insert(0, a);
                }
                let (files, _) = self.files(before.first().unwrap_or(&id), "source")?;
                Reply::Source { files, results: before.iter().map(|b| self.result(b)).collect::<Result<_>>()? }
            }
            Request::Progress { id, progress } => {
                self.progress(&mut inner, &id, progress)?;
                Reply::Ok
            }
            Request::Finish { id, finish, outcome } => {
                self.finish(&mut inner, who, &id, finish, outcome)?;
                self.schedule(&mut inner);
                self.save(&inner);
                Reply::Ok
            }

            Request::Rules { after } => {
                let from = usize::try_from(after)?.saturating_add(1).min(inner.saved.rules.len());
                Reply::Rules { rules: inner.saved.rules[from..].iter().take(2000).cloned().collect(), seq: inner.rules.seq }
            }
            Request::Change { rule } => self.change(&mut inner, who, &who_name, rule)?,
            Request::Wanted => Reply::Wanted { note: inner.saved.decided.note.clone() },
            Request::Want { note } => {
                ensure!(note.by == who, "that decision is signed by another machine");
                let Inner { saved, rules, .. } = &mut *inner;
                let Ok(w) = saved.decided.take(note, rules) else { return Ok(Reply::Behind) };
                let version = w.release.and_then(|r| r.open::<crate::release::Release>().ok()).map(|r| r.version);
                self.audit(&who_name, if version.is_some() { "update" } else { "stop_update" }, version.unwrap_or_default());
                self.save(&inner);
                Reply::Ok
            }
            Request::Set { note } => {
                ensure!(note.by == who, "those settings are signed by another machine");
                let s = crate::remote::read(&note, &inner.rules)?;
                let last = inner.saved.settings.get(&s.to).filter(|n| inner.rules.owner(&n.by)).and_then(|n| n.open::<Settings>().ok());
                if last.is_some_and(|l| l.seq >= s.seq) {
                    return Ok(Reply::Behind);
                }
                let name = inner.rules.members.get(&s.to).map(|m| m.name.clone()).unwrap_or_default();
                self.audit(&who_name, "set_machine", format!("{name} {}", serde_json::to_string(&s.set)?));
                inner.saved.settings.insert(s.to, note);
                self.save(&inner);
                Reply::Ok
            }
            Request::PairOpen { gate } => {
                ensure!(gate.len() == 64, "bad gate");
                inner.pairing.codes.retain(|(_, until)| *until > now());
                ensure!(inner.pairing.codes.len() < 20, "too many codes are open");
                inner.pairing.codes.push((gate, now() + CODE_LIFETIME));
                self.audit(&who_name, "pair_code", "");
                Reply::Ok
            }
            Request::PairPending => Reply::Pending { pending: inner.pairing.pending.values().map(|j| j.info.clone()).collect() },
            Request::PairNonce { id, nonce } => {
                let j = inner.pairing.pending.get_mut(&id).with_context(gone)?;
                let _ = j.nonce.take().context("already answered")?.send(nonce);
                Reply::Ok
            }
            Request::PairRefuse { id } => {
                let mut j = inner.pairing.pending.remove(&id).with_context(gone)?;
                self.audit(&who_name, "pair_declined", format!("{} {}", j.info.name, short(&id)));
                // Dropping what is left ends the wait on the other side.
                if let Some(tell) = j.answer.take() {
                    let _ = tell.send(false);
                }
                Reply::Ok
            }
            Request::Approvals => {
                let when = |a: &Approval| inner.rules.approved.get(&a.key).map_or(0, |d| d.at.max(1));
                Reply::Approvals { approvals: inner.saved.approvals.values().map(|a| Approval { approved: when(a), ..a.clone() }).collect() }
            }
            Request::Dismiss { key } => {
                ensure!(!inner.rules.approved.contains_key(&key), "that task is approved");
                let a = inner.saved.approvals.remove(&key).context("no such task")?;
                self.audit(&who_name, "not_approved", format!("{}/{}", a.project, a.name));
                self.refuse(&mut inner, &key);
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
        ensure!(!inner.saved.stopped, t!("現在是「全部停止」，先按恢復", "everything is stopped; resume first"));
        ensure!(s.order.by == who, "that order is signed by another machine");
        ensure!(s.order.body.len() <= 256 * 1024 && s.title.len() <= 1000, "too much at once");
        let order = inner.rules.check_order(&s.order, Some(now()))?;
        inner.rules.files_for(&s.order, &order, 0, s.files.clone(), &[], &self.id)?;
        let missing = self.store.missing(s.files.iter().map(|f| f.hash.clone()));
        ensure!(missing.is_empty(), "{} files were not sent", missing.len());
        let probe = std::path::Path::new("/x");
        for f in &s.files {
            crate::blobs::safe_join(probe, &f.path)?;
        }
        crate::project::check_name(&order.project)?;
        for c in &order.chain {
            crate::project::check_task(&c.name, &c.task)?;
        }

        let work_id = if s.work.is_empty() { new_id() } else { s.work.clone() };
        let work = match inner.saved.works.get(&work_id) {
            Some(w) => {
                ensure!(w.submitter == who, t!("這個任務是在另一台電腦上開的", "that work was started on another machine"));
                ensure!(w.merged.is_none(), t!("它已經合併了", "it is already merged"));
                ensure!(w.jobs.iter().all(|j| inner.saved.jobs.get(j).is_none_or(|j| j.state.done())), t!("上一輪還在進行中", "the last round is still going"));
                w.clone()
            }
            None => {
                ensure!(s.work.is_empty(), "no such work");
                blank_work(&work_id, s.title.clone(), order.project.clone(), who, who_name)
            }
        };

        let mut ids: Vec<String> = vec![];
        let mut needs_approval = false;
        for (index, c) in order.chain.into_iter().enumerate() {
            let id = new_id();
            let key = approval_key(&order.project, &c.name, &c.task);
            inner.saved.approvals.entry(key.clone()).or_insert_with(|| Approval {
                key: key.clone(),
                project: order.project.clone(),
                name: c.name.clone(),
                task: c.task.clone(),
                approved: 0,
            });
            needs_approval |= !inner.rules.approved.contains_key(&key);
            let mut job = blank_job(&id, &work_id, &order.project, c.name, c.task, key, who);
            job.index = index;
            job.after = ids.last().cloned();
            job.keep = s.keep && job.task.kind == Kind::VmTest;
            if job.task.kind == Kind::Develop {
                job.instruction = order.instruction.clone();
            }
            self.audit(who_name, "submit", format!("{id} {}/{}", order.project, job.name));
            write_json(&self.job_file(&id, "order"), &s.order)?;
            inner.saved.jobs.insert(id.clone(), job);
            ids.push(id);
        }
        write_json(&self.job_file(&ids[0], "source"), &(&s.files, Vec::<String>::new()))?;
        inner
            .saved
            .works
            .insert(work_id.clone(), Work { jobs: ids.clone(), dropped: false, tree: tree_hash(&s.files), full: order.full, note: String::new(), ..work });
        self.make_ready(inner, &ids[0])?;
        self.schedule(inner);
        self.save(inner);
        Ok(Reply::Submitted { work: work_id, jobs: ids, needs_approval })
    }

    /// The job's turn has come: put its files together and see if it is approved.
    fn make_ready(&self, inner: &mut Inner, id: &str) -> Result<()> {
        let job = inner.saved.jobs.get(id).context("no such job")?;
        if let Some(prev) = &job.after {
            let (files, _) = self.files(prev, "source")?;
            let task = inner.saved.jobs.get(prev).context("no such job")?.task.clone();
            let files = overlay(files, &self.result(prev)?.open()?, &task)?;
            if inner.saved.jobs.get(prev).is_some_and(|p| p.task.kind == Kind::Develop)
                && let Some(w) = inner.saved.works.get_mut(&job.work)
            {
                w.tree = tree_hash(&files);
            }
            write_json(&self.job_file(id, "source"), &(files, Vec::<String>::new()))?;
        }
        let ok = inner.rules.approved.contains_key(&job.approval);
        if let Some(job) = inner.saved.jobs.get_mut(id) {
            job.state = if ok { State::Queued } else { State::NeedsApproval };
            job.reason = if ok { String::new() } else { t!("等你在指揮電腦上核准", "waiting for your approval on a control computer") };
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
                    j.error = t!("前一步沒有成功", "the step before it did not succeed");
                }
            }
        }
    }

    fn sync(&self, inner: &mut Inner, who: &str, res: Resources, active: Vec<String>) -> SyncReply {
        let name = inner.rules.members.get(who).map_or("", |m| &m.name).to_string();
        let clean = |s: &str| s.chars().filter(|c| !c.is_control()).take(300).collect::<String>();
        let (version, update) = (clean(&res.version), res.update.clone());
        let resting = crate::ledger::resting(&res);
        let settings = inner.saved.settings.get(who).filter(|n| n.hash::<Settings>() != res.remote.seen).cloned();
        let before = inner.seen.insert(who.into(), Seen { at: now(), res });
        if let Some(b) = before.map(|b| b.res) {
            if b.version != version {
                self.audit(&name, "updated", format!("{} -> {version}", b.version));
            } else if b.update.state != update.state && update.state == "failed" {
                self.audit(&name, "update_failed", clean(&update.error));
            }
        }
        let mut changed = false;
        for j in inner.saved.jobs.values_mut().filter(|j| j.machine == who && j.state.active()) {
            j.lost = false;
            if active.contains(&j.id) {
                changed |= !std::mem::replace(&mut j.delivered, true);
            } else if resting && !j.delivered && !j.cancelling {
                // Handed out just as the machine began to change to a new version.
                reset(j);
                j.state = State::Queued;
                changed = true;
            } else if j.delivered {
                interrupt(j, t!("那台電腦重新啟動或關過 masterbrain", "that machine restarted, or masterbrain was closed on it"));
                changed = true;
            }
        }
        self.fail_followers(inner);
        self.schedule(inner);
        let mut out = SyncReply {
            rules: inner.rules.seq,
            wanted: inner.saved.decided.note.as_ref().map(crate::update::name_of).unwrap_or_default(),
            settings,
            ..Default::default()
        };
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
            let Ok(Some(order)) = read_json(&self.job_file(&j.id, "order")) else { continue };
            if j.cancelling {
                j.state = State::Cancelled;
                j.finished = now();
                changed = true;
                continue;
            }
            out.start.push(Assignment { id: j.id.clone(), order, index: j.index, vm: j.vm.clone(), gpu: j.gpu.clone(), keep: j.keep });
        }
        if changed || !out.start.is_empty() {
            self.save(inner);
        }
        out
    }

    fn progress(&self, inner: &mut Inner, id: &str, p: Progress) -> Result<()> {
        ensure!(p.log.len() <= 1024 * 1024 && p.step.len() <= 2000, "too much at once");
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

    fn finish(&self, inner: &mut Inner, who: &str, id: &str, f: Finish, signed: Signed) -> Result<()> {
        ensure!(signed.by == who, "that result is signed by another machine");
        let (order, index) = self.order(inner, id)?;
        let done = inner.rules.check_result(&order, &order.open()?, index, &signed)?;
        ensure!(done.ok == f.ok, "the result contradicts itself");
        let cut = |s: String| s.chars().take(2000).collect::<String>();
        let f = Finish { error: cut(f.error), summary: f.summary.into_iter().take(40).map(cut).collect(), ..f };
        let missing = self.store.missing(done.outputs.iter().map(|o| o.hash.clone()));
        ensure!(missing.is_empty(), "{} output files were not sent", missing.len());
        let job = inner.saved.jobs.get_mut(id).context("no such job")?;
        // A result that comes after the job was given up is still a result.
        if !(job.state.active() || job.state == State::Interrupted) {
            return Ok(());
        }
        write_json(&self.job_file(id, "outputs"), &(&done.outputs, &done.deleted))?;
        write_json(&self.job_file(id, "result"), &signed)?;
        job.state = match (f.cancelled || job.cancelling, f.ok) {
            (true, _) => State::Cancelled,
            (_, true) => State::Succeeded,
            _ => State::Failed,
        };
        job.finished = now();
        (job.lost, job.cancelling, job.mem_mb) = (false, false, 0);
        (job.exit_code, job.error, job.summary) = (f.exit_code, f.error, f.summary);
        job.peak_mb = job.peak_mb.max(f.peak_mb);
        job.outputs = done.outputs.len();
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

    /// Why a job cannot go to a machine because this host may do work but not
    /// approve. See `Rules::keeps_to_itself`, which the other machines go by: here it
    /// only keeps jobs from being sent where they would be turned down.
    fn kept_apart(&self, inner: &Inner, id: &str, to: &Device) -> Option<String> {
        if !inner.rules.keeps_to_itself(&self.id) {
            return None;
        }
        let jobs = &inner.saved.jobs;
        let before = std::iter::successors(jobs.get(id), |j| j.after.as_ref().and_then(|a| jobs.get(a)));
        if to.id != self.id {
            return before.skip(1).take(20).any(|j| j.machine == self.id).then(|| {
                t!(
                    "前一步是主機做的，主機不能核准，所以只能在主機上接著做",
                    "the host did the step before and may not approve, so only the host can go on with it"
                )
            });
        }
        // It takes only what it can see through to the end by itself.
        let mut at = jobs.get(id);
        while let Some(j) = at {
            if j.task.kind == Kind::Develop {
                return Some(t!("主機不能核准，所以不在它上面改程式碼", "the host may not approve, so code is not edited on it"));
            }
            let res = inner.seen.get(&to.id).map(|s| &s.res)?;
            let alone = ledger::Machine { id: &to.id, name: &to.name, online: true, res, loads: &[], has_files: false, no: None };
            if j.id != id
                && let ledger::Fit::No(why) = ledger::fit(&alone, &j.task)
            {
                return Some(t!("主機做不了後面的「{}」：{}", "the host cannot do “{}” after it: {}", j.name, why));
            }
            at = jobs.values().find(|n| n.after.as_deref() == Some(j.id.as_str()));
        }
        None
    }

    /// Steps that the host did are done again if nobody else may go on with them and
    /// it cannot do so itself any more. Otherwise the rest would wait for ever.
    fn take_back(&self, inner: &mut Inner) -> Result<()> {
        let Some(host) = inner.rules.members.get(&self.id).filter(|d| !d.owner).cloned() else { return Ok(()) };
        let waiting: Vec<String> = inner.saved.jobs.values().filter(|j| j.state == State::Queued && j.after.is_some()).map(|j| j.id.clone()).collect();
        for id in waiting {
            let jobs = &inner.saved.jobs;
            let mut chain: Vec<&Job> = std::iter::successors(jobs.get(&id), |j| j.after.as_ref().and_then(|a| jobs.get(a))).take(20).collect();
            chain.reverse();
            let (Some(from), Some(job)) = (chain.iter().position(|j| j.machine == self.id), chain.last()) else { continue };
            let Some(res) = inner.seen.get(&self.id).map(|s| &s.res) else { continue };
            let alone =
                ledger::Machine { id: &host.id, name: &host.name, online: true, res, loads: &[], has_files: false, no: self.kept_apart(inner, &id, &host) };
            if host.work && !matches!(ledger::fit(&alone, &job.task), ledger::Fit::No(_)) {
                continue;
            }
            let again: Vec<String> = chain[from..].iter().map(|j| j.id.clone()).collect();
            for a in &again {
                if let Some(j) = inner.saved.jobs.get_mut(a) {
                    reset(j);
                }
                for what in ["log", "outputs", "result"] {
                    let _ = std::fs::remove_file(self.job_file(a, what));
                }
            }
            self.make_ready(inner, &again[0])?;
            self.audit(&self.name, "again", again.join(" "));
        }
        Ok(())
    }

    fn schedule(&self, inner: &mut Inner) {
        if inner.saved.stopped {
            return;
        }
        if let Err(e) = self.take_back(inner) {
            eprintln!("take_back: {e:#}");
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
                .rules
                .members
                .values()
                .filter(|d| d.work && !set_aside.contains(&d.id))
                .filter_map(|d| {
                    let seen = inner.seen.get(&d.id)?;
                    Some(ledger::Machine {
                        id: &d.id,
                        name: &d.name,
                        online: now() - seen.at <= OFFLINE_AFTER,
                        res: &seen.res,
                        loads: loads.get(&d.id).unwrap_or(&empty),
                        has_files: inner.saved.jobs.values().any(|j| j.machine == d.id && j.project == job.project),
                        no: self.kept_apart(inner, &id, d),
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
            let name = |id: &str| inner.rules.members.get(id).map(|d| d.name.clone()).unwrap_or_default();
            let placed = choice.map(|p| (name(&p.machine), p));
            let Some(job) = inner.saved.jobs.get_mut(&id) else { continue };
            match placed {
                Ok((machine_name, p)) => {
                    self.audit(&machine_name, "assign", format!("{id} {}/{} {} MB", job.project, job.name, p.reserve_mb));
                    job.state = State::Running;
                    job.started = now();
                    (job.reason, job.why) = (String::new(), vec![]);
                    job.step = t!("準備檔案", "getting files");
                    (job.machine, job.machine_name, job.vm) = (p.machine, machine_name, p.vm);
                    (job.reserved_mb, job.reserved_cpus, job.gpu) = (p.reserve_mb, p.cpus, p.gpu);
                }
                Err((why, could_wait)) => {
                    job.reason = if why.is_empty() {
                        t!("沒有電腦在線上", "no machine is online")
                    } else if could_wait {
                        t!("排隊：現在沒有電腦有空位", "queued: no machine has room right now")
                    } else {
                        t!("沒有一台電腦能接：要先改設定", "no machine can take it until a setting changes")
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
        let since = inner.since;
        let last: HashMap<String, u64> = inner.seen.iter().map(|(k, s)| (k.clone(), s.at)).collect();
        for j in inner.saved.jobs.values_mut().filter(|j| j.state.active()) {
            // After a restart of the host, give each machine the time to come back.
            let quiet = time.saturating_sub(last.get(&j.machine).copied().unwrap_or(j.started).max(since));
            if quiet > OFFLINE_AFTER {
                j.lost = true;
            }
            if quiet > OFFLINE_AFTER && j.cancelling {
                j.state = State::Cancelled;
                j.finished = time;
                changed = true;
            } else if quiet > GIVE_UP_AFTER {
                interrupt(j, t!("和那台電腦失去聯絡太久", "that machine has been out of reach for too long"));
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
            for what in ["source", "outputs", "log", "order", "result"] {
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
            .rules
            .members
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
        // A machine that only works sees its own jobs and nothing of the others.
        let sees = |j: &Job| inner.rules.may_send(who) || j.machine == who || j.submitter == who;
        let mut works: Vec<Work> = inner
            .saved
            .works
            .values()
            .filter(|w| inner.rules.may_send(who) || w.submitter == who || w.jobs.iter().filter_map(|j| inner.saved.jobs.get(j)).any(sees))
            .cloned()
            .collect();
        for w in &mut works {
            w.stage = Some(stage(w, &inner.saved.jobs));
        }
        works.sort_by_key(|w| std::cmp::Reverse(w.created));
        works.truncate(200);
        let shown: HashSet<&String> = works.iter().flat_map(|w| &w.jobs).collect();
        let jobs = inner.saved.jobs.values().filter(|j| shown.contains(&j.id) && sees(j)).map(|j| Job { instruction: String::new(), ..j.clone() }).collect();
        Overview {
            host_name: self.name.clone(),
            stopped: inner.saved.stopped,
            machines,
            works,
            jobs,
            owner: inner.rules.owner(who),
            rules: inner.rules.seq,
            heard: inner.heard.values().cloned().collect(),
            settings: if inner.rules.owner(who) { inner.saved.settings.values().cloned().collect() } else { vec![] },
        }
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
            gpu: j.gpu.clone(),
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
        "最近 {} 次最多用了 {} MB，建議把 memory_mb 設成 {}（現在是 {}）",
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
        index: j.index,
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
        index: 0,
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
        gpu: String::new(),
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

fn gone() -> String {
    t!("它已經沒有在等了", "it is no longer waiting")
}

fn short(id: &str) -> String {
    id.chars().take(10).collect()
}

/// Names come from the other machine and are shown to the person, so keep them short and plain.
pub fn clean_name(s: &str) -> String {
    let s: String = s.chars().filter(|c| c.is_alphanumeric() || " -_.".contains(*c)).take(40).collect();
    if s.trim().is_empty() { "computer".into() } else { s.trim().into() }
}
