//! The part that keeps running on every machine: it holds the connection, does
//! jobs, and serves the page and the AI tools on this machine only.

use crate::blobs::Store;
use crate::config::{Config, Home, Role, TestVm, read_json, write_json, write_private};
use crate::desktop::Desktop;
use crate::files::{Along, Files};
use crate::git::{self, Merge, Place};
use crate::hub::Hub;
use crate::near::{self, Looking, Offer, Tasks};
use crate::net::{self, Code, Link, Setup, same_text};
use crate::phone::{self, Answer, Caller, Joined, Reached};
use crate::project::{self, FILE, Project};
use crate::proto::*;
use crate::trust::{Rules, Trust, approval_key, files_hash};
use crate::update::{self, Updates};
use crate::worker::Worker;
use crate::{claude, hyperv, secret, sys, t, vmware};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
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
        /// Control computers may set this machine up. See `remote`.
        #[serde(default)]
        remote: bool,
    },
    /// Shows a check number in `State` while it waits, and needs a yes on both sides.
    /// The code is the long one, the short number, or a host's code from a picture.
    Join {
        code: String,
        name: String,
        relay: String,
        #[serde(default)]
        remote: bool,
    },
    /// Whether the other side shows the same number. A no also stops one that has
    /// no number yet.
    JoinConfirm {
        yes: bool,
    },
    /// The digits on the phone, when `Join` was given a host's code from a
    /// picture. Empty to stop.
    PhoneDigits {
        digits: String,
    },
    // At the host only: a way in for the first laptop, with a phone.
    PhoneStart,
    PhoneCheck {
        digits: String,
    },
    PhoneCode,
    PhoneClose,
    Leave,
    Settings {
        lang: Option<String>,
        relay: Option<String>,
        keep_awake: Option<bool>,
        #[serde(default)]
        awake_on_power: Option<bool>,
        work_dir: Option<String>,
        #[serde(default)]
        updates: Option<bool>,
        #[serde(default)]
        remote: Option<bool>,
        #[serde(default)]
        notify: Option<bool>,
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
    /// Which disk new work goes on, by its path in the list of disks.
    WorkDisk {
        path: String,
    },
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
    /// The folders in a folder of this machine, for the page to choose one from.
    Folders {
        path: String,
    },
    // Files between machines. See `files`.
    /// How far the transfers are.
    Files,
    /// What is in a folder of a machine, or with no path, where to start.
    FilesLook {
        machine: String,
        path: String,
    },
    /// What would go, for showing to the person.
    FilesWeigh {
        from: String,
        to: String,
        path: String,
        #[serde(default)]
        anyway: bool,
        #[serde(default)]
        backups: bool,
    },
    /// Sends it, if it is still what the person saw.
    FilesSend {
        from: String,
        to: String,
        path: String,
        #[serde(default)]
        anyway: bool,
        #[serde(default)]
        backups: bool,
        seen: String,
    },
    FilesAgain {
        id: String,
    },
    FilesStop {
        id: String,
    },
    /// What others may take from this machine, and where it puts what they send. From
    /// its own page only.
    FilesSet {
        share: Option<Vec<String>>,
        inbox: Option<String>,
    },
    // The screen of another machine. See `desktop`.
    /// Opens a door to it here, and Windows' own program for it.
    DesktopOpen {
        machine: String,
    },
    /// Whether control computers may open the screen of this machine. From its own page only.
    DesktopSet {
        on: bool,
    },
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
    // What a control computer decides. It is signed here, with this machine's key.
    PairOpen,
    PairClose,
    PairPending,
    PairAnswer {
        id: String,
        yes: bool,
        owner: bool,
        /// The number that the person saw on the new machine. A yes needs the right one.
        #[serde(default)]
        check: String,
    },
    Device {
        id: String,
        owner: bool,
        submit: bool,
        /// For a host that may not approve: whether it does work all the same.
        #[serde(default)]
        work: bool,
    },
    /// What another machine may do, or this one. It has to allow that itself.
    SetMachine {
        id: String,
        set: Set,
    },
    RemoveDevice {
        id: String,
    },
    Approvals,
    Approve {
        key: String,
    },
    Unapprove {
        key: String,
    },
    // New versions.
    UpdateLook,
    /// Every machine goes to this version, which has been shown to the person.
    UpdateAll {
        version: String,
    },
    UpdateStop,
    // For whoever publishes masterbrain. The keys pass through and are not kept.
    PublisherKeys,
    Publisher {
        on: bool,
    },
    PublisherSign {
        key: String,
        number: String,
    },
    /// A key for opening the page, which works once.
    Ticket,
    /// Passed on to the host, which checks who may do what.
    Host {
        request: Request,
    },
}

struct Live {
    link: Link,
    worker: Arc<Worker>,
    hub: Option<Arc<Hub>>,
    files: Arc<Files>,
    desktop: Arc<Desktop>,
    ep: iroh::Endpoint,
    tasks: Vec<tokio::task::JoinHandle<()>>,
}

/// A pairing code that this control computer made. Its secret is not known to the host.
struct OpenCode {
    code: Code,
    until: u64,
    /// The one machine that has used it. A second one is not listened to, or a
    /// dishonest host could try until the numbers happen to match.
    used: Option<String>,
}

/// The result of a job, as `proved` found it.
struct Proof {
    signed: Signed,
    order: Order,
    index: usize,
    done: Outcome,
    /// Made by a host that may not approve. See `Rules::keeps_to_itself`.
    weak: bool,
}

/// Clears `joining` however joining ends, also when the page that asked goes away.
struct Done<'a>(&'a Mutex<Option<Joining>>);

impl Drop for Done<'_> {
    fn drop(&mut self) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
}

/// A machine that used one of those codes.
struct Candidate {
    info: PendingPair,
    nonce: String,
    /// Known once the other side has shown its random value.
    check: Option<String>,
    /// The check number among others, for the person to pick it out: someone who
    /// only presses "same" without looking would let anyone in.
    choices: Vec<String>,
    /// The person has let it in, so it does not leave when it stops waiting.
    welcome: bool,
}

/// Three numbers in some order, one of them the right one.
fn choices(check: &str) -> Vec<String> {
    let mut all = vec![check.to_string()];
    while all.len() < 3 {
        let n = rand::random_range(0..1_000_000u32);
        let other = format!("{:03} {:03}", n / 1000, n % 1000);
        if !all.contains(&other) {
            all.push(other);
        }
    }
    let last = all.len() - 1;
    all.swap(0, rand::random_range(0..=last));
    all
}

/// The code that is being handed out just now. See `near`.
struct Adding {
    code: String,
    until: u64,
    number: Option<String>,
    /// The number can be found from other networks by now.
    ready: Arc<AtomicBool>,
    _tasks: Tasks,
}

#[derive(Default)]
struct Pairing {
    codes: HashMap<String, OpenCode>,
    candidates: BTreeMap<String, Candidate>,
    adding: Option<Adding>,
    /// Someone used the code and went away again. The person has to hear of it,
    /// because the code is gone too.
    left: Option<String>,
    watching: bool,
}

/// This machine on its way into a group.
struct Joining {
    /// Empty until the other side has answered.
    check: String,
    /// Where the same number has to show, if that is known.
    by: String,
    /// What the person here says about the number. A no counts until the very end.
    answer: Option<tokio::sync::watch::Sender<Option<bool>>>,
    /// With a phone instead of a pairing code.
    phone: Option<ByPhone>,
}

/// What the page shows while the host waits for the phone's digits.
#[derive(Clone, Serialize)]
struct ByPhone {
    host: String,
    left: u32,
    /// Digits have been typed and are being tried.
    busy: bool,
    said: String,
    /// How far the host's clock is ahead of this one, in seconds.
    ahead: i64,
    #[serde(skip)]
    digits: tokio::sync::mpsc::Sender<String>,
}

const CODE_LIFETIME: u64 = 10 * 60;

/// Counts what is being done for the person here, however it ends.
struct Doing<'a>(&'a AtomicUsize);

impl Drop for Doing<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

pub struct Daemon {
    pub trust: Arc<Trust>,
    pub updates: Arc<Updates>,
    doing: AtomicUsize,
    pairing: Mutex<Pairing>,
    joining: Mutex<Option<Joining>>,
    looking: Arc<Looking>,
    tickets: Mutex<Vec<(String, u64)>>,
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
            trust: Arc::new(Trust::open(&home)?),
            updates: Updates::open(&home)?,
            doing: Default::default(),
            pairing: Default::default(),
            joining: Default::default(),
            looking: Default::default(),
            tickets: Default::default(),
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
        Setup { relay: relay.into(), port: 0 }
    }

    /// Where to ask and answer on the local network.
    fn near(&self) -> Option<u16> {
        #[cfg(test)]
        return Some(self.setup.near).filter(|p| *p != 0);
        #[cfg(not(test))]
        Some(near::PORT)
    }

    /// Goes on the network in whatever role this machine has.
    pub async fn start(&self) -> Result<()> {
        let _ = sys::FETCHED.set(self.home.path("tools"));
        self.stop().await;
        let mut config = self.home.load()?;
        if config.role == Role::Member && self.trust.get().is_err() {
            // Paired by a version that took the host's word for everything.
            config.role = Role::New;
            self.home.update(|c| {
                (c.role, c.host, c.grants, c.remote, c.desktop) = (Role::New, HostAddr::default(), Grants::default(), false, false);
                Ok(())
            })?;
        }
        self.stay_awake(&config);
        if config.role == Role::New {
            return Ok(());
        }
        let result = self.go_live(&config).await;
        *self.trouble.lock().unwrap() = result.as_ref().err().map(|e| format!("{e:#}")).unwrap_or_default();
        result
    }

    /// The others need the host, so it stays awake by itself. A machine that only works
    /// does so when its own person wants it, and not on battery.
    fn stay_awake(&self, config: &Config) {
        let only_on_power = match config.role {
            Role::Host => config.keep_awake.then_some(false),
            Role::Member => config.awake_on_power.then_some(true),
            Role::New => None,
        };
        let mut awake = self.awake.lock().unwrap();
        if awake.as_ref().map(|a| a.only_on_power) != only_on_power {
            *awake = only_on_power.map(sys::Awake::hold);
        }
    }

    /// Whether this machine is kept awake, and if so, whether only on power.
    #[cfg(test)]
    pub fn held_awake(&self) -> Option<bool> {
        self.awake.lock().unwrap().as_ref().map(|a| a.only_on_power)
    }

    async fn go_live(&self, config: &Config) -> Result<()> {
        let key = secret::machine_key(&self.home)?;
        let is_host = config.role == Role::Host;
        let setup = Setup { port: if is_host { config.port } else { 0 }, ..self.setup(&config.relay) };
        let ep = net::endpoint(key.clone(), &setup, is_host).await?;
        let port = net::port(&ep);
        if is_host && port != config.port {
            self.home.update(|c| {
                c.port = port;
                Ok(())
            })?;
        }
        let files = Files::new(self.home.clone(), self.trust.clone(), key.clone(), ep.clone());
        let desktop = Desktop::new(self.home.clone(), self.trust.clone(), &key, ep.clone());
        let f = files.clone();
        tokio::task::spawn_blocking(move || f.clean());
        let mut tasks = vec![];
        let (link, hub) = if is_host {
            let hub = Hub::open(&self.home, &key, config.name.clone())?;
            self.trust.set(Some(hub.rules()))?;
            tasks.push(tokio::spawn(hub.clone().listen(ep.clone(), files.clone(), desktop.clone())));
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
            tasks.push(tokio::spawn(files.clone().listen(desktop.clone())));
            (link, None)
        };
        let worker = Worker::new(self.home.clone(), link.clone(), key, self.trust.clone(), self.updates.clone(), files.clone())?;
        tasks.push(tokio::spawn(worker.clone().run()));
        // Tests would fill the screen of whoever runs them.
        if cfg!(not(test)) {
            tasks.push(tokio::spawn(crate::notify::run(self.home.clone(), link.clone(), ep.id().to_string())));
        }
        *self.live.write().await = Some(Live { link, worker, hub, files, desktop, ep, tasks });
        Ok(())
    }

    pub async fn stop(&self) {
        self.pairing.lock().unwrap().adding = None;
        if let Some(l) = self.live.write().await.take() {
            l.worker.stop_all();
            l.files.stop_all();
            l.desktop.stop_all();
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

    #[cfg(test)]
    pub async fn live_link(&self) -> Link {
        self.link().await.unwrap()
    }
    #[cfg(test)]
    pub async fn live_worker(&self) -> Arc<Worker> {
        self.live.read().await.as_ref().unwrap().worker.clone()
    }
    #[cfg(test)]
    pub async fn live_files(&self) -> Arc<Files> {
        self.live.read().await.as_ref().unwrap().files.clone()
    }
    #[cfg(test)]
    pub async fn live_desktop(&self) -> Arc<Desktop> {
        self.live.read().await.as_ref().unwrap().desktop.clone()
    }
    #[cfg(test)]
    pub async fn live_hub(&self) -> Arc<Hub> {
        self.live.read().await.as_ref().unwrap().hub.clone().unwrap()
    }

    async fn link(&self) -> Result<Link> {
        let live = self.live.read().await;
        let l = live.as_ref().context(t!("masterbrain 還沒設定好，請先打開它的頁面", "masterbrain is not set up yet; open its page first"))?;
        Ok(l.link.clone())
    }

    /// For exchanging files, with the machines as they are now.
    async fn files(&self) -> Result<(Arc<Files>, Overview)> {
        let (files, link) = {
            let live = self.live.read().await;
            let l = live.as_ref().context(t!("masterbrain 還沒設定好，請先打開它的頁面", "masterbrain is not set up yet; open its page first"))?;
            (l.files.clone(), l.link.clone())
        };
        let Reply::Overview(o) = link.call(&Request::Overview).await? else { bail!("unexpected reply") };
        Ok((files, *o))
    }

    async fn hub(&self) -> Result<Arc<Hub>> {
        let live = self.live.read().await;
        live.as_ref().and_then(|l| l.hub.clone()).context(t!("這一步只能在主機上做", "this can only be done at the host"))
    }

    fn key(&self) -> Result<iroh::SecretKey> {
        secret::machine_key(&self.home)
    }

    // ---- New versions. See `update` ----

    pub fn me(&self) -> Result<String> {
        Ok(self.key()?.public().to_string())
    }

    /// Stops taking work, or takes it again. Says whether nothing is going on here.
    pub async fn rest(&self, yes: bool) -> bool {
        let live = self.live.read().await;
        // Files can take hours. Until they are there, other work goes on as well.
        let idle = live.as_ref().is_none_or(|l| {
            // Nor is a screen taken away from the person who is working on it.
            let still = l.files.idle() && l.desktop.idle();
            l.worker.rest(yes && still) && still
        });
        let joining = self.joining.lock().unwrap().is_some();
        let pairing = self.pairing.lock().unwrap().codes.values().any(|c| c.until > now() && c.used.is_none()) || !self.pair_pending().is_empty();
        idle && !joining && !pairing && self.doing.load(Ordering::Relaxed) == 0
    }

    /// Whether this machine is connected, and at the host, whether others are.
    pub async fn connection(&self) -> (bool, bool) {
        let live = self.live.read().await;
        let Some(l) = live.as_ref() else { return (false, false) };
        match &l.hub {
            Some(hub) => (net::reachable(&l.ep), hub.has_company()),
            None => (l.link.status().connected, false),
        }
    }

    /// Whether this new version does what the one before did, some time after its start.
    pub async fn works(&self, before: &crate::swap::Trial, up: Duration) -> bool {
        if self.live.read().await.is_none() {
            // Nothing to go on the network for, on a machine that is not set up.
            return self.home.load().is_ok_and(|c| c.role == Role::New) && up > Duration::from_secs(3);
        }
        let (connected, others) = self.connection().await;
        (connected || !before.connected) && (others || !before.others) && up > Duration::from_secs(3)
    }

    /// The host goes after the others, so that they can still ask it, and the
    /// machine with the person in front of it goes last, so that they can watch.
    pub async fn my_turn(&self, decided_by: &str, version: &str) -> bool {
        let Ok(me) = self.me() else { return true };
        let host = self.trust.get().is_ok_and(|r| r.host == me);
        if !host && me != decided_by {
            return true;
        }
        let Ok(link) = self.link().await else { return true };
        let Ok(Reply::Overview(o)) = link.call(&Request::Overview).await else { return false };
        !o.machines.iter().any(|m| {
            let r = &m.resources;
            let before_me = m.id != me && (if host { m.id != decided_by } else { true });
            // What has given up, or never updates by itself, is not waited for.
            let coming = !matches!(r.update.state.as_str(), "failed" | "off" | "no_keys") && !crate::release::newer("0.4.0", &r.version);
            before_me && m.online && coming && (crate::release::newer(version, &r.version) || r.update.state == "trying")
        })
    }

    async fn want(&self, release: Option<Signed>) -> Result<()> {
        let (link, key) = (self.link().await?, self.key()?);
        for _ in 0..5 {
            let rules = self.trust.catch_up(&link).await?;
            ensure!(rules.owner(&key.public().to_string()), t!("只有指揮電腦能決定更新", "only a control computer may decide about updates"));
            let known = link.call(&Request::Wanted).await;
            if known.as_ref().is_err_and(|e| e.to_string().contains("unknown variant")) {
                bail!(t!("主機還是舊版，要先在主機上手動裝一次新版", "the host is on an old version; install the new one there by hand first"));
            }
            if let Reply::Wanted { note: Some(note) } = known? {
                let _ = self.updates.accept(note, &rules);
            }
            let note = Signed::new(&key, &Wanted { group: rules.group.clone(), seq: self.updates.after(&rules), at: now(), release: release.clone() })?;
            match link.call(&Request::Want { note: note.clone() }).await? {
                Reply::Ok => return self.updates.accept(note, &rules),
                Reply::Behind => continue,
                _ => bail!("unexpected reply"),
            }
        }
        bail!(t!("別的指揮電腦正在改，請再試一次", "another control computer is making changes; try again"))
    }

    /// Signs a change and hands it to the host, on top of the latest rules.
    async fn change(&self, make: impl Fn(&Rules) -> Result<Change>) -> Result<()> {
        let (link, key) = (self.link().await?, self.key()?);
        for _ in 0..10 {
            let rules = self.trust.catch_up(&link).await?;
            let rule = rules.write(&key, make(&rules)?)?;
            // Try it here first, for a plain reason if it cannot be.
            rules.clone().add(&rule)?;
            // Once it is sent, it is signed. If the answer gets lost, it may still count.
            let sent = link.call(&Request::Change { rule }).await;
            match sent.with_context(|| t!("不確定有沒有生效，請重新看一次名單", "it is not certain whether this took effect; look at the list again"))?
            {
                Reply::Ok => return self.trust.catch_up(&link).await.map(drop),
                Reply::Behind => continue,
                _ => bail!("unexpected reply"),
            }
        }
        bail!(t!("別的指揮電腦正在改，請再試一次", "another control computer is making changes; try again"))
    }

    /// Tasks that have been asked for. The host lists them, but which are approved
    /// comes from the signed rules, and one whose key does not match what it shows
    /// is not shown at all: the person would approve something they did not see.
    async fn approvals(&self, link: &Link) -> Result<Vec<Value>> {
        let rules = self.trust.catch_up(link).await?;
        let Reply::Approvals { approvals } = link.call(&Request::Approvals).await? else { bail!("unexpected reply") };
        let mut out: Vec<Value> = vec![];
        let mut known = std::collections::HashSet::new();
        for a in approvals {
            if approval_key(&a.project, &a.name, &a.task) != a.key || project::check_name(&a.project).is_err() || project::check_task(&a.name, &a.task).is_err()
            {
                continue;
            }
            let done = rules.approved.get(&a.key);
            known.insert(a.key.clone());
            out.push(json!({ "key": a.key, "project": a.project, "name": a.name, "task": a.task, "approved": done.map_or(0, |d| d.at.max(1)), "by": done.map(|d| rules.members.get(&d.by).map_or("?", |m| &m.name)) }));
        }
        // Approved, though the host does not list it: it still counts, so show it.
        for (key, d) in rules.approved.iter().filter(|(k, _)| !known.contains(*k)) {
            out.push(
                json!({ "key": key, "project": d.project, "name": d.name, "approved": d.at.max(1), "by": rules.members.get(&d.by).map_or("?", |m| &m.name) }),
            );
        }
        Ok(out)
    }

    async fn pair_open(self: &Arc<Self>) -> Result<Value> {
        let link = self.link().await?;
        let rules = self.trust.catch_up(&link).await?;
        let Reply::Hello { addr, .. } = link.call(&Request::Hello).await? else { bail!("unexpected reply") };
        // The host may say where it is, but not that it is another machine.
        ensure!(addr.id == rules.host, "the host's key does not match");
        let secret = data_encoding::HEXLOWER.encode(&rand::random::<[u8; 16]>());
        let code = Code { host: addr, secret, rule: rules.head };
        // As the other side will read it, so both work out the same number.
        let text = code.encode()?;
        let code = Code::decode(&text)?;
        link.call(&Request::PairOpen { gate: code.gate() }).await?;
        let until = now() + CODE_LIFETIME;
        let config = self.home.load()?;
        let host = rules.members.get(&rules.host).map(|m| m.name.clone()).unwrap_or_default();
        let offer = Offer { by: config.name, host, code: text.clone() };
        let ready = Arc::new(AtomicBool::new(false));
        let mut tasks = Tasks::default();
        if let Some(port) = self.near() {
            tasks.0.push(tokio::spawn(near::announce(port, offer.clone())));
        }
        // Without any relay, a machine elsewhere could not reach the host either.
        let setup = self.setup(&config.relay);
        let number = (setup.relay != "off").then(near::new_number);
        if let Some(n) = number.clone() {
            let ready = ready.clone();
            tasks.0.push(tokio::spawn(near::stand_by(n, setup, offer, move || ready.store(true, Ordering::Relaxed))));
        }
        let start = {
            let mut p = self.pairing.lock().unwrap();
            // The one before, which nobody has used, stops working.
            p.codes.retain(|_, c| c.used.is_some());
            p.left = None;
            p.adding = Some(Adding { code: text.clone(), until, number: number.clone(), ready, _tasks: tasks });
            p.codes.insert(code.gate(), OpenCode { code, until, used: None });
            !std::mem::replace(&mut p.watching, true)
        };
        if start {
            let me = Arc::downgrade(self);
            tokio::spawn(async move {
                while let Some(d) = me.upgrade() {
                    let _ = d.pair_step().await;
                    let over = {
                        let mut p = d.pairing.lock().unwrap();
                        p.codes.retain(|_, c| c.until + CODE_LIFETIME > now());
                        if p.adding.as_ref().is_some_and(|a| a.until <= now()) {
                            p.adding = None;
                        }
                        p.watching = !p.codes.is_empty();
                        !p.watching
                    };
                    drop(d);
                    if over {
                        return;
                    }
                    tokio::time::sleep(Duration::from_millis(500)).await;
                }
            });
        }
        Ok(json!({ "code": text, "number": number, "expires": until }))
    }

    /// Moves pairings on that use a code made here. See `net::check_number`.
    async fn pair_step(&self) -> Result<()> {
        let link = self.link().await?;
        let Reply::Pending { pending } = link.call(&Request::PairPending).await? else { bail!("unexpected reply") };
        let mut send = vec![];
        {
            let mut p = self.pairing.lock().unwrap();
            let mut left = None;
            p.candidates.retain(|id, c| {
                let there = pending.iter().any(|n| n.id == *id && n.commit == c.info.commit);
                if !there && !c.welcome {
                    left = Some(c.info.name.clone());
                }
                there
            });
            if left.is_some() && p.adding.is_none() {
                p.left = left;
            }
            let Pairing { codes, candidates, adding, .. } = &mut *p;
            for n in pending {
                let Some(open) = codes.get_mut(&n.gate) else { continue };
                match candidates.get_mut(&n.id) {
                    None if open.used.is_some() => send.push(Request::PairRefuse { id: n.id }),
                    None => {
                        open.used = Some(n.id.clone());
                        *adding = None;
                        let nonce = net::nonce();
                        send.push(Request::PairNonce { id: n.id.clone(), nonce: nonce.clone() });
                        // Names are shown to the person and signed, so keep them plain whoever sent them.
                        let info = PendingPair { name: crate::hub::clean_name(&n.name), os: crate::hub::clean_name(&n.os), ..n };
                        candidates.insert(info.id.clone(), Candidate { info, nonce, check: None, choices: vec![], welcome: false });
                    }
                    Some(c) if c.check.is_none() && !n.reveal.is_empty() => {
                        if crate::trust::sha(&n.reveal) == c.info.commit {
                            let check = net::check_number(&open.code, &n.id, &c.nonce, &n.reveal)?;
                            c.choices = choices(&check);
                            c.check = Some(check);
                        } else {
                            send.push(Request::PairRefuse { id: n.id });
                        }
                    }
                    Some(_) => {}
                }
            }
        }
        for r in send {
            link.call(&r).await?;
        }
        Ok(())
    }

    fn pair_pending(&self) -> Vec<Value> {
        let p = self.pairing.lock().unwrap();
        p.candidates
            .values()
            .filter_map(|c| Some(json!({ "id": c.info.id, "name": c.info.name, "os": c.info.os, "check": c.check.as_ref()?, "choices": c.choices })))
            .collect()
    }

    async fn join(&self, text: &str, name: &str, relay: &str, remote: bool) -> Result<Value> {
        let number = near::read_number(text)?;
        if number.is_none() {
            // Say so at once if it is no code at all.
            Code::decode(text)?;
        }
        let mut config = self.home.load()?;
        ensure!(config.role != Role::Host, t!("這台電腦是主機，不能加入別的主機", "this machine is a host and cannot join another"));
        let (answer, mut sure) = tokio::sync::watch::channel(None);
        let found = self.looking.known(text);
        // One that nobody has said yes to makes room for the next try.
        let before = self.joining.lock().unwrap().as_ref().and_then(|j| j.answer.clone()).filter(|a| a.borrow().is_none());
        if let Some(a) = before {
            a.send_replace(Some(false));
            for _ in 0..80 {
                if self.joining.lock().unwrap().is_none() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
        {
            let mut joining = self.joining.lock().unwrap();
            ensure!(joining.is_none(), t!("已經在加入了", "already joining"));
            let by = found.as_ref().map(|f| f.0.by.clone()).unwrap_or_default();
            *joining = Some(Joining { check: String::new(), by, answer: Some(answer), phone: None });
        }
        let _done = Done(&self.joining);
        set_name(&mut config, name);
        let name = config.name.clone();
        let show = |f: &dyn Fn(&mut Joining)| {
            if let Some(j) = self.joining.lock().unwrap().as_mut() {
                f(j);
            }
        };
        let open = Mutex::new(None);
        let call = async {
            let relay = check_relay(relay)?;
            let (text, also) = match (&number, found) {
                (Some(n), _) => {
                    let offer = near::fetch(n, &self.setup(&relay)).await?;
                    show(&|j| j.by = offer.by.clone());
                    (offer.code, vec![])
                }
                (None, Some((_, also))) => (text.to_string(), also),
                (None, None) => (text.to_string(), vec![]),
            };
            let code = Code::decode(&text)?;
            // A host with its own relay hands that on in the code.
            let own = code.host.relay.clone().filter(|r| !r.contains("iroh.link") && !r.contains("iroh.network"));
            let relay = if relay.is_empty() { own.unwrap_or_default() } else { relay };
            let ep = net::endpoint(self.key()?, &self.setup(&relay), false).await?;
            *open.lock().unwrap() = Some(ep.clone());
            let (host, rules) = net::join(&ep, &code, &also, &name, |check| show(&|j| j.check = check.clone())).await?;
            anyhow::Ok((host, rules, relay, code.host))
        };
        // Without a yes here too, someone who had swapped the code could take this
        // machine in while the real host knows nothing of it.
        let unsure = || t!("沒有加入：你沒有確認數字一樣", "did not join: you did not confirm that the numbers match");
        let mut stop = sure.clone();
        let yes = async {
            match tokio::time::timeout(Duration::from_secs(12 * 60), sure.wait_for(|a| *a == Some(true))).await {
                Ok(Ok(_)) => Ok(()),
                _ => bail!(unsure()),
            }
        };
        let joined = tokio::select! {
            r = async { tokio::try_join!(call, yes) } => r,
            _ = stop.wait_for(|a| *a == Some(false)) => Err(anyhow::anyhow!("{}", unsure())),
        };
        // Also after a no, so that the other side hears of it at once.
        let ep = open.lock().unwrap().take();
        if let Some(ep) = ep {
            ep.close().await;
        }
        let ((host, rules, relay, addr), ()) = joined?;
        self.settle(&host, rules, config.name, relay, addr, remote).await
    }

    /// Joins with a host's code from a picture and the digits on the phone.
    async fn join_by_phone(&self, code: &str, name: &str, relay: &str, remote: bool) -> Result<Value> {
        let (id, secret) = phone::read_code(code)?;
        let mut config = self.home.load()?;
        ensure!(config.role != Role::Host, t!("這台電腦是主機，不能加入別的主機", "this machine is a host and cannot join another"));
        {
            let mut joining = self.joining.lock().unwrap();
            ensure!(joining.is_none(), t!("已經在加入了", "already joining"));
            *joining = Some(Joining { check: String::new(), by: String::new(), answer: None, phone: None });
        }
        let _done = Done(&self.joining);
        set_name(&mut config, name);
        let relay = check_relay(relay)?;
        let setup = self.setup(&relay);
        // The code only says who the host is. Where it is gets looked up, or the
        // person's own relay knows.
        let at = HostAddr {
            id,
            relay: (!setup.relay.is_empty() && setup.relay != "off").then(|| setup.relay.clone()),
            #[cfg(test)]
            direct: setup.host_at.clone(),
            #[cfg(not(test))]
            direct: vec![],
        };
        let ep = net::endpoint(self.key()?, &setup, false).await?;
        let joined = self.by_phone(&ep, at, secret, &config.name).await;
        ep.close().await;
        let Joined { host_name, addr, rules } = joined?;
        let out = self.settle(&host_name, rules, config.name, relay, addr, remote).await?;
        phone::forget_sent(&self.home);
        Ok(out)
    }

    async fn by_phone(&self, ep: &iroh::Endpoint, at: HostAddr, secret: [u8; 8], name: &str) -> Result<Joined> {
        let (send, mut digits) = tokio::sync::mpsc::channel(1);
        let (mut caller, reached) = Caller::reach(&self.home, ep, at, secret, name).await?;
        let (left, time) = match reached {
            Reached::Ready { left, time } => (left, time),
            Reached::In(joined) => return Ok(*joined),
        };
        let ahead = |time: u64| i64::try_from(time).unwrap_or(i64::MAX).saturating_sub(now() as i64);
        let mut view = ByPhone { host: caller.host_name.clone(), left, busy: false, said: String::new(), ahead: ahead(time), digits: send };
        let show = |v: &ByPhone| {
            if let Some(j) = self.joining.lock().unwrap().as_mut() {
                j.phone = Some(v.clone());
            }
        };
        loop {
            show(&view);
            let typed = tokio::time::timeout(Duration::from_secs(14 * 60), digits.recv()).await.ok().flatten().unwrap_or_default();
            ensure!(!typed.is_empty(), t!("沒有加入：沒有輸入 6 位數", "did not join: no digits were typed"));
            view.said = match caller.attempt(&typed).await? {
                Answer::In(joined) => return Ok(*joined),
                Answer::Wrong { left, time } => {
                    (view.left, view.ahead) = (left, ahead(time));
                    t!("數字不對或剛過期。請等下一組數字出現再輸入。", "Those digits are wrong or have just run out. Wait for the next ones.")
                }
                Answer::Lost { left } => {
                    view.left = left;
                    t!("剛才斷線了，請輸入現在的 6 位數。", "The line was cut. Type the digits that show now.")
                }
            };
        }
    }

    /// Belongs to that host from now on.
    async fn settle(&self, host: &str, rules: Rules, name: String, relay: String, addr: HostAddr, remote: bool) -> Result<Value> {
        self.stop().await;
        self.looking.enough();
        let me = self.key()?.public().to_string();
        let name = rules.members.get(&me).map_or(name, |m| m.name.clone());
        self.trust.set(Some(rules))?;
        self.home.update(|c| {
            (c.role, c.name, c.relay, c.host) = (Role::Member, name, relay, addr);
            // What another host was allowed to have done here is not passed on.
            (c.grants, c.remote, c.desktop) = (Grants::default(), remote, false);
            Ok(())
        })?;
        crate::remote::forget(&self.home);
        self.start().await?;
        Ok(json!({ "host": host }))
    }

    /// Lets a page in once, so the real key is never on a command line.
    pub fn ticket(&self) -> String {
        let t = net::nonce();
        let mut all = self.tickets.lock().unwrap();
        all.retain(|(_, until)| *until > now());
        all.push((t.clone(), now() + 10 * 60));
        t
    }

    fn use_ticket(&self, t: &str) -> bool {
        let mut all = self.tickets.lock().unwrap();
        all.retain(|(_, until)| *until > now());
        let at = all.iter().position(|(x, _)| same_text(x, t));
        at.map(|i| all.remove(i)).is_some()
    }

    /// The result of a job with its proof: the order it belongs to and the word of
    /// the machine that did it, both checked here.
    async fn proved(&self, link: &Link, rules: &Rules, job: &str) -> Result<Proof> {
        ensure!(valid_id(job), "bad id");
        let Reply::Outcome { order, index, outcome } = link.call(&Request::Outputs { id: job.into() }).await? else { bail!("unexpected reply") };
        let o = rules.check_order(&order, None)?;
        let done = rules.check_result(&order, &o, index, &outcome)?;
        let weak = rules.keeps_to_itself(&outcome.by);
        Ok(Proof { signed: order, order: o, index, done, weak })
    }

    /// A host without a say may only do work if all the others know not to go on
    /// with what it made. They say so themselves.
    async fn know_better_than_the_host(&self) -> Result<()> {
        let link = self.link().await?;
        let rules = self.trust.catch_up(&link).await?;
        let Reply::Overview(o) = link.call(&Request::Overview).await? else { bail!("unexpected reply") };
        let old = rules.unaware(&o.heard);
        ensure!(
            old.is_empty(),
            t!(
                "這幾台還沒確認是 0.5 版：{}。先讓它們更新並連上一次，或取消勾選「讓主機繼續做工作」。",
                "these have not confirmed that they are on version 0.5: {}. Let them update and connect once, or untick “Let the host go on doing work”.",
                old.join(", ")
            )
        );
        Ok(())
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
        // Looking does not hold a new version up. Everything else is let finish.
        let looking = matches!(
            ask,
            Ask::State | Ask::Ticket | Ask::Quit | Ask::UpdateLook | Ask::PairPending | Ask::Folders { .. } | Ask::Files | Ask::FilesLook { .. } | Ask::Host { request: Request::Overview }
        );
        self.doing.fetch_add(usize::from(!looking), Ordering::Relaxed);
        let _doing = (!looking).then(|| Doing(&self.doing));
        match ask {
            Ask::State => self.state().await,

            Ask::SetupHost { name, relay, remote } => {
                self.home.update(|c| {
                    ensure!(c.role != Role::Member, t!("這台電腦已經加入別的主機，要先離開", "this machine already belongs to another host; leave it first"));
                    c.role = Role::Host;
                    c.remote = remote;
                    set_name(c, &name);
                    c.relay = check_relay(&relay)?;
                    Ok(())
                })?;
                self.start().await?;
                Ok(json!({}))
            }
            Ask::Join { code, name, relay, remote } => {
                // Goes on if the page is closed: the other side may have said yes already.
                let me = self.clone();
                let by_phone = near::read_number(&code)?.is_none() && phone::is_code(&code);
                tokio::spawn(async move {
                    if by_phone { me.join_by_phone(&code, &name, &relay, remote).await } else { me.join(&code, &name, &relay, remote).await }
                })
                .await?
            }
            Ask::PhoneDigits { digits } => {
                let digits = if digits.trim().is_empty() { String::new() } else { phone::six(&digits)? };
                let mut joining = self.joining.lock().unwrap();
                let to = joining.as_mut().and_then(|j| j.phone.as_mut()).filter(|p| !p.busy);
                let to = to.with_context(|| t!("現在沒有在等數字", "no digits are being waited for"))?;
                // At once, so that a second press cannot use up a second try.
                to.busy = true;
                to.digits.try_send(digits)?;
                Ok(json!({}))
            }
            Ask::PhoneStart => {
                let config = self.home.load()?;
                ensure!(
                    config.relay != "off",
                    t!("中繼站關掉了，從別的網路連不到這台主機", "relays are off, so this host cannot be reached from another network")
                );
                let (rows, key) = self.hub().await?.with_phone(|p, _| p.draft(&config.name))?;
                Ok(json!({ "qr": rows, "key": key }))
            }
            Ask::PhoneCheck { digits } => {
                let hub = self.hub().await?;
                hub.with_phone(|p, rules| p.confirm(&digits, rules, now()))?;
                hub.note_phone("phone_opened");
                Box::pin(self.ask(Ask::PhoneCode)).await
            }
            Ask::PhoneCode => {
                let hub = self.hub().await?;
                let lines = hub.with_phone(|p, _| p.code(hub.id(), now()))?;
                Ok(json!({ "lines": lines, "relay": self.home.load()?.relay }))
            }
            Ask::PhoneClose => {
                let hub = self.hub().await?;
                hub.with_phone(|p, _| p.close(Why::Closed, None))?;
                hub.note_phone("phone_closed");
                Ok(json!({}))
            }
            Ask::JoinConfirm { yes } => {
                // A yes is about a number, so there has to be one.
                let tell = self.joining.lock().unwrap().as_ref().filter(|j| !yes || !j.check.is_empty()).and_then(|j| j.answer.clone());
                tell.context(t!("現在沒有在加入", "nothing is being joined"))?.send_replace(Some(yes));
                Ok(json!({}))
            }
            Ask::Leave => {
                self.stop().await;
                self.home.update(|c| {
                    ensure!(c.role == Role::Member, t!("主機不能離開自己", "the host cannot leave itself"));
                    c.role = Role::New;
                    c.host = HostAddr::default();
                    (c.grants, c.remote, c.desktop) = (Grants::default(), false, false);
                    Ok(())
                })?;
                self.stay_awake(&self.home.load()?);
                self.trust.set(None)?;
                crate::remote::forget(&self.home);
                Ok(json!({}))
            }
            Ask::Settings { lang, relay, keep_awake, awake_on_power, work_dir, updates, remote, notify } => {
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
                    if let Some(a) = awake_on_power {
                        c.awake_on_power = a;
                    }
                    if let Some(u) = updates {
                        c.updates = u;
                    }
                    if let Some(r) = remote {
                        c.remote = r;
                    }
                    if let Some(n) = notify {
                        c.notify = n;
                    }
                    if let Some(w) = work_dir {
                        ensure!(w.is_empty() || Path::new(&w).is_absolute(), t!("請寫完整路徑", "give a full path"));
                        c.work_dir = w;
                    }
                    Ok(())
                })?;
                self.stay_awake(&self.home.load()?);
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
            Ask::ConnectClaudeCode => {
                let home = self.home.clone();
                let said = tokio::task::spawn_blocking(move || claude::add_to_claude_code(&home)).await??;
                Box::pin(self.ask(Ask::Recheck)).await?;
                Ok(json!({ "said": said }))
            }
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
                Set { memory_percent: Some(grants.memory_percent), cpu_percent: Some(grants.cpu_percent), gpu_percent: Some(grants.gpu_percent), ..Default::default() }.check()?;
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
            Ask::WorkDisk { path } => {
                let (home, me) = (self.home.clone(), self.me()?);
                tokio::task::spawn_blocking(move || crate::disks::choose(&home, &path, &me)).await??;
                Box::pin(self.ask(Ask::Recheck)).await
            }
            Ask::Folders { path } => {
                let home = self.home.clone();
                Ok(serde_json::to_value(tokio::task::spawn_blocking(move || crate::disks::folders(&home, &path)).await??)?)
            }
            Ask::Files => {
                let (files, o) = self.files().await?;
                Ok(json!(files.all(&o).await?))
            }
            Ask::FilesLook { machine, path } => {
                let (files, o) = self.files().await?;
                Ok(json!(files.look_at(&o, &machine, &path).await?))
            }
            Ask::FilesWeigh { from, to, path, anyway, backups } => {
                let (files, o) = self.files().await?;
                Ok(json!(files.weigh(&o, &from, &to, &path, Along::wanted(anyway, backups)).await?))
            }
            Ask::FilesSend { from, to, path, anyway, backups, seen } => {
                let (files, o) = self.files().await?;
                Ok(json!({ "id": files.send(&o, &from, &to, &path, Along::wanted(anyway, backups), &seen).await? }))
            }
            Ask::FilesAgain { id } => {
                let (files, o) = self.files().await?;
                files.again(&o, &id).await?;
                Ok(json!({}))
            }
            Ask::FilesStop { id } => {
                let (files, o) = self.files().await?;
                files.stop(&o, &id).await?;
                Ok(json!({}))
            }
            Ask::FilesSet { share, inbox } => {
                let live = self.live.read().await;
                let files = live.as_ref().context(t!("masterbrain 還沒設定好，請先打開它的頁面", "masterbrain is not set up yet; open its page first"))?.files.clone();
                drop(live);
                tokio::task::spawn_blocking(move || files.set(share, inbox)).await??;
                Box::pin(self.ask(Ask::Recheck)).await
            }
            Ask::DesktopOpen { machine } => {
                let (desktop, link) = {
                    let live = self.live.read().await;
                    let l = live.as_ref().context(t!("masterbrain 還沒設定好，請先打開它的頁面", "masterbrain is not set up yet; open its page first"))?;
                    (l.desktop.clone(), l.link.clone())
                };
                let Reply::Overview(o) = link.call(&Request::Overview).await? else { bail!("unexpected reply") };
                // One that has just joined may not be on the list here yet.
                if o.rules != self.trust.get()?.seq {
                    self.trust.catch_up(&link).await?;
                }
                let at = desktop.open(&o, &machine).await?;
                Ok(json!({ "at": at, "shown": crate::desktop::show(at)? }))
            }
            Ask::DesktopSet { on } => {
                self.home.update(|c| {
                    ensure!(c.role != Role::New, t!("masterbrain 還沒設定好，請先打開它的頁面", "masterbrain is not set up yet; open its page first"));
                    c.desktop = on;
                    Ok(())
                })?;
                Box::pin(self.ask(Ask::Recheck)).await
            }
            Ask::Snapshots { vmx } if hyperv::ours(&vmx) => Ok(json!({ "snapshots": tokio::task::spawn_blocking(move || hyperv::snapshots(&vmx)).await?? })),
            Ask::Snapshots { vmx } => {
                let v = vmware::find(&self.home.load()?).context(t!("找不到 VMware 的 vmrun", "VMware's vmrun was not found"))?;
                Ok(json!({ "snapshots": tokio::task::spawn_blocking(move || v.snapshots(&vmx)).await?? }))
            }
            Ask::VmAdd { name, vmx, snapshot, user, password, vm_password } => {
                let known = match self.live.read().await.as_ref() {
                    Some(l) if hyperv::ours(&vmx) => l.worker.vm_paths().iter().any(|(_, p)| *p == vmx),
                    _ => Path::new(&vmx).is_file(),
                };
                ensure!(known, t!("找不到這個虛擬機", "that VM was not found"));
                ensure!(
                    !name.trim().is_empty() && !snapshot.is_empty() && !user.is_empty(),
                    t!("名稱、快照和帳號都要填", "name, snapshot and user are all needed")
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
                let (place, weak) = self.ready_to_merge(&work).await?;
                let mut v = serde_json::to_value(git::preview(&place)?)?;
                v["by_host"] = json!(weak);
                Ok(v)
            }
            Ask::Merge { work } => self.merge(&work).await,
            Ask::PairOpen => self.pair_open().await,
            Ask::PairPending => Ok(json!({ "pending": self.pair_pending() })),
            Ask::PairClose => {
                let mut p = self.pairing.lock().unwrap();
                (p.adding, p.left) = (None, None);
                p.codes.retain(|_, c| c.used.is_some());
                Ok(json!({}))
            }
            Ask::PairAnswer { id, yes, owner, check } => {
                let (info, right) = {
                    let p = self.pairing.lock().unwrap();
                    let c = p.candidates.get(&id).and_then(|c| Some((c.info.clone(), c.check.clone()?)));
                    c.context(t!("它已經沒有在等了", "it is no longer waiting"))?
                };
                let rules = self.trust.get()?;
                if yes && !crate::trust::aware(&info.version) && rules.members.get(&rules.host).is_some_and(|h| h.work && !h.owner) {
                    bail!(t!(
                        "{} 是舊版，不知道不能接著用主機做的東西。先把它更新到 0.5 版，或先按「不讓它做工作」讓主機只傳話。",
                        "{} is on an old version and would go on with what the host made. Update it to 0.5 first, or press “Stop it doing work” for the host.",
                        info.name
                    ));
                }
                // One try only, like the number itself.
                let right = !yes || right == check;
                let yes = yes && right;
                {
                    let mut p = self.pairing.lock().unwrap();
                    if !yes {
                        // Before the host is told: it might not answer, or not want to.
                        p.candidates.remove(&id);
                    } else if let Some(c) = p.candidates.get_mut(&id) {
                        c.welcome = true;
                    }
                }
                if yes {
                    let me = self.key()?.public().to_string();
                    ensure!(id != me, "that is this machine");
                    self.change(|rules| {
                        let name = crate::hub::free_name(rules, &id, &info.name);
                        // A new machine does work. That it may send work too is a choice of its own.
                        Ok(Change::Device { device: Device { id: id.clone(), name, os: info.os.clone(), owner, submit: owner, work: true, paired: now() } })
                    })
                    .await?;
                } else {
                    let _ = self.link().await?.call(&Request::PairRefuse { id: id.clone() }).await;
                }
                self.pairing.lock().unwrap().candidates.remove(&id);
                ensure!(
                    right,
                    t!(
                        "選的數字和這裡算出來的不一樣，所以沒有讓它加入。請再按一次「加一台電腦」重來。",
                        "That is not the number that was worked out here, so it was not let in. Press “Add a computer” and start again."
                    )
                );
                Ok(json!({}))
            }
            Ask::Device { id, owner, submit, work } => {
                if work && !owner && self.trust.get()?.host == id {
                    self.know_better_than_the_host().await?;
                }
                self.change(|rules| {
                    let d = rules.members.get(&id).context("no such device")?;
                    let plain = id != rules.host;
                    // What a host without a say sends is never run, or it could build
                    // files of its own with a task that was approved. It may do work
                    // if the person wants that: see `Rules::keeps_to_itself`.
                    Ok(Change::Device { device: Device { owner, submit: submit && (plain || owner), work: plain || owner || work, ..d.clone() } })
                })
                .await?;
                Ok(json!({}))
            }
            Ask::RemoveDevice { id } => {
                self.change(|_| Ok(Change::Remove { id: id.clone() })).await?;
                Ok(json!({}))
            }
            Ask::SetMachine { id, set } => {
                set.check()?;
                if let Some(name) = &set.install {
                    ensure!(crate::install::known().iter().any(|k| k.name == *name), t!("不認得這個工具：{}", "that tool is not known here: {}", name));
                }
                let me = self.me()?;
                if id == me {
                    let home = self.home.clone();
                    tokio::task::spawn_blocking(move || crate::remote::apply(&home, &set, &me)).await??;
                    return Box::pin(self.ask(Ask::Recheck)).await;
                }
                let (link, key) = (self.link().await?, self.key()?);
                for _ in 0..5 {
                    let rules = self.trust.catch_up(&link).await?;
                    ensure!(rules.owner(&me), t!("只有指揮電腦能設定別的電腦", "only a control computer may set up another"));
                    let Reply::Overview(o) = link.call(&Request::Overview).await? else { bail!("unexpected reply") };
                    let note = crate::remote::next(&self.home, &key, &o, &rules, &id, set.clone())?;
                    if matches!(link.call(&Request::Set { note }).await?, Reply::Ok) {
                        return Ok(json!({}));
                    }
                }
                bail!(t!("別的指揮電腦正在改，請再試一次", "another control computer is making changes; try again"))
            }
            Ask::Approvals => Ok(json!({ "approvals": self.approvals(&self.link().await?).await? })),
            Ask::Approve { key } => {
                let all = self.approvals(&self.link().await?).await?;
                let a = all.iter().find(|a| a["key"] == key.as_str() && !a["task"].is_null()).context("no such task")?;
                let text = |k: &str| a[k].as_str().unwrap_or_default().to_string();
                let (project, name) = (text("project"), text("name"));
                self.change(|_| Ok(Change::Approve { key: key.clone(), project: project.clone(), name: name.clone() })).await?;
                Ok(json!({}))
            }
            Ask::Unapprove { key } => {
                let link = self.link().await?;
                if self.trust.catch_up(&link).await?.approved.contains_key(&key) {
                    self.change(|_| Ok(Change::Unapprove { key: key.clone() })).await?;
                } else {
                    link.call(&Request::Dismiss { key }).await?;
                }
                Ok(json!({}))
            }
            Ask::UpdateLook => {
                self.updates.look().await?;
                Ok(json!({}))
            }
            Ask::UpdateAll { version } => {
                self.want(Some(self.updates.offer(&version)?)).await?;
                Ok(json!({}))
            }
            Ask::UpdateStop => {
                self.want(None).await?;
                Ok(json!({}))
            }
            Ask::PublisherKeys => Ok(update::new_keys()),
            Ask::Publisher { on } => {
                self.home.update(|c| {
                    c.publisher = on;
                    Ok(())
                })?;
                Ok(json!({}))
            }
            Ask::PublisherSign { key, number } => {
                let r = self.updates.sign(&key, &number)?;
                // For the download page, so that others can get it too. Not needed for the machines here.
                std::fs::create_dir_all(self.home.path("out"))?;
                let file = self.home.path("out").join(crate::release::SIGNED);
                write_json(&file, &self.updates.offer(&r.version)?)?;
                Ok(json!({ "file": file }))
            }
            Ask::Ticket => Ok(json!({ "ticket": self.ticket() })),
            Ask::Host { request } => {
                ensure!(
                    matches!(
                        request,
                        Request::Overview
                            | Request::Cancel { .. }
                            | Request::Retry { .. }
                            | Request::Keep { .. }
                            | Request::Log { .. }
                            | Request::StopAll
                            | Request::Resume
                            | Request::Audit { .. }
                    ),
                    "not from here"
                );
                Ok(serde_json::to_value(self.link().await?.call(&request).await?)?)
            }
        }
    }

    async fn state(&self) -> Result<Value> {
        let config = self.home.load()?;
        let kept = crate::remote::kept(&self.home);
        let mut out = json!({
            "version": VERSION,
            "chinese": crate::lang::chinese(),
            "role": config.role,
            "name": config.name,
            "relay": config.relay,
            "keep_awake": config.keep_awake,
            "awake_on_power": config.awake_on_power,
            "work_dir": config.work_dir,
            "notify": config.notify,
            "grants": config.grants,
            "remote": { "on": config.remote, "by": kept.by, "at": kept.at },
            "projects": config.projects,
            "test_vms": config.test_vms.iter().map(|v| json!({ "name": v.name, "vmx": v.vmx, "snapshot": v.snapshot, "user": v.user })).collect::<Vec<_>>(),
            "tasks_here": self.places()?,
            "files": { "share": config.share, "inbox": config.inbox, "usual": crate::files::usual_inbox() },
            "autostart": claude::autostart_on(&self.home),
            "kits": crate::install::known(),
            "updates": self.updates.state(self.trust.get().ok().as_ref()),
            "trouble": *self.trouble.lock().unwrap(),
            "joining": self.joining.lock().unwrap().as_ref().and_then(|j| match &j.phone {
                Some(p) => Some(json!({ "phone": p })),
                None => Some(json!({ "check": (!j.check.is_empty()).then_some(&j.check), "by": j.by, "confirmed": j.answer.as_ref().is_some_and(|a| *a.borrow() == Some(true)) })),
            }),
        });
        if config.role == Role::New
            && let Some(port) = self.near()
        {
            out["near"] = json!(self.looking.look(port));
        }
        let live = self.live.read().await;
        let Some(l) = live.as_ref() else { return Ok(out) };
        out["me"] = json!(l.ep.id().to_string());
        out["is_host"] = json!(l.hub.is_some());
        if let Some(hub) = &l.hub {
            out["phone"] = hub.phone_view();
            out["reachable"] = json!(net::reachable(&l.ep));
        }
        out["check"] = serde_json::to_value(l.worker.latest())?;
        out["desktop"] = json!({ "on": config.desktop, "by": l.desktop.watching() });
        let (disks, claude) = l.worker.own();
        out["disks"] = json!(disks);
        out["claude"] = json!(claude);
        if let Some(trouble) = net::relay_trouble(&l.ep) {
            out["trouble"] = json!(trouble);
        }
        out["vm_files"] = serde_json::to_value(l.worker.vm_paths())?;
        let link = l.link.clone();
        drop(live);
        // Do not make the page wait on a host that is asleep.
        let view = tokio::time::timeout(Duration::from_secs(6), link.call(&Request::Overview)).await;
        if let Ok(Ok(Reply::Overview(o))) = view {
            if o.rules != self.trust.get()?.seq
                && let Err(e) = self.trust.catch_up(&link).await
            {
                out["trouble"] = json!(format!("{e:#}"));
            }
            let rules = self.trust.get()?;
            out["behind"] = json!(rules.behind(&o.heard));
            if rules.members.get(&rules.host).is_some_and(|h| h.work && !h.owner) {
                out["unaware"] = json!(rules.unaware(&o.heard));
            }
            out["setting"] = json!(crate::remote::waiting(&o, &rules));
            out["overview"] = serde_json::to_value(o)?;
        }
        // Not only when the host answers with an overview: a machine that spoils that
        // still has to be removable.
        let rules = self.trust.get()?;
        if rules.owner(&self.key()?.public().to_string()) {
            if let Ok(Ok(a)) = tokio::time::timeout(Duration::from_secs(6), self.approvals(&link)).await {
                out["approvals"] = json!(a);
            }
            out["devices"] = json!(rules.members.values().collect::<Vec<_>>());
            out["host_id"] = json!(rules.host);
            out["pending"] = json!(self.pair_pending());
            out["left"] = json!(self.pairing.lock().unwrap().left);
            out["adding"] = json!(self.pairing.lock().unwrap().adding.as_ref().map(|a| {
                let ready = a.ready.load(Ordering::Relaxed);
                json!({ "code": a.code, "expires": a.until, "number": a.number.as_ref().filter(|_| ready), "wait": a.number.is_some() && !ready })
            }));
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
        ensure!(Path::new(project).is_absolute(), t!("沒有叫「{}」的專案。已加入的有：{}", "there is no project \"{}\"; known ones: {}", project, known));
        folder(project)
    }

    async fn start_task(self: &Arc<Self>, project: &str, title: &str, instruction: &str) -> Result<Value> {
        let link = self.link().await?;
        let dir = self.project_dir(project)?;
        let p = Project::load(&dir)?;
        let title = title.trim().lines().next().unwrap_or("").chars().take(80).collect::<String>();
        ensure!(!title.is_empty(), t!("任務要有名稱", "the task needs a title"));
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
        let (p, scan, left_out) = tokio::task::spawn_blocking(move || {
            let p = Project::load_near(&dir, &main)?;
            let scan = project::scan(&dir, &p, &store)?;
            let left_out = project::left_out(&dir, &p, &scan)?;
            anyhow::Ok((p, scan, left_out))
        })
        .await??;
        let chain = p.chain(tasks, !instruction.is_empty())?;
        let names: Vec<&str> = chain.iter().map(|c| c.name.as_str()).collect();
        let full = !p.flow.is_empty() && p.flow.iter().all(|f| names.contains(&f.as_str()));
        let sent = link.upload(&self.store, scan.files.iter().map(|f| f.hash.clone()).collect()).await?;
        let title = place.as_ref().map(|p| p.title.clone()).unwrap_or_else(|| format!("{}: {}", p.project, names.join(" + ")));
        let order = Order {
            group: self.trust.get()?.group,
            at: now(),
            nonce: net::nonce(),
            project: p.project,
            chain,
            files: files_hash(&scan.files)?,
            instruction: instruction.into(),
            full,
        };
        let order = Signed::new(&self.key()?, &order)?;
        let work = if place.is_some() { target.into() } else { String::new() };
        let submit = Submit { work, title, order: order.clone(), files: scan.files, keep };
        let (tree, total) = (crate::blobs::tree_hash(&submit.files), submit.files.len());
        let Reply::Submitted { work, jobs, needs_approval } = link.call(&Request::Submit(submit)).await? else { bail!("unexpected reply") };
        if let Some(mut p) = place {
            (p.sent, p.applied, p.order) = (tree, String::new(), Some(order));
            self.set_place(target, Some(p))?;
        }
        Ok(json!({ "work": work, "jobs": jobs, "needs_approval": needs_approval, "files": total, "files_sent": sent, "held_back": scan.held_back, "left_out": left_out }))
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
                "Claude 在別的電腦上開發時，任務資料夾也被改過（{}）。請先還原那些改動，再合併 Claude 的結果。",
                "the task's folder was also changed while Claude worked on it elsewhere ({}). Undo those changes first, then take in Claude's.",
                place.folder.display()
            )
        );
        // These files go into the person's own folder, so the host's word is not enough.
        let rules = self.trust.catch_up(&link).await?;
        let Proof { signed, order, index, done, .. } = self.proved(&link, &rules, &job.id).await?;
        let mine = place.order.as_ref() == Some(&signed) && done.ok && order.chain.get(index).is_some_and(|c| c.task.kind == Kind::Develop);
        ensure!(mine, t!("拿到的結果不是這一輪的，沒有採用", "the result is not from this round and was not taken"));
        link.download(&self.store, done.outputs.iter().map(|f| f.hash.clone()).collect(), |hashes| Request::GetOutputs { id: job.id.clone(), hashes }).await?;
        git::apply(place, &done.outputs, &done.deleted, &self.store)?;
        place.applied = job.id.clone();
        place.sent = git::tree(place, &self.store)?;
        self.set_place(id, Some(place.clone()))
    }

    /// Also says whether only the host's word is there for some of it.
    async fn ready_to_merge(&self, id: &str) -> Result<(Place, bool)> {
        let mut place = self
            .places()?
            .remove(id)
            .context(t!("這個任務是在另一台電腦上開的，要在那台電腦上合併", "that task was started on another machine and has to be merged there"))?;
        let Reply::Overview(o) = self.link().await?.call(&Request::Overview).await? else { bail!("unexpected reply") };
        let work = o.works.iter().find(|w| w.id == id).context("no such work")?;
        ensure!(work.stage == Some(Stage::ReadyToMerge), t!("編譯和測試都通過後才能合併", "it can be merged once its builds and tests have passed"));
        self.take_in(id, &mut place).await?;
        // Whether everything passed is read from what the machines signed.
        let link = self.link().await?;
        let rules = self.trust.catch_up(&link).await?;
        let mut passed = std::collections::BTreeSet::new();
        let (mut steps, mut weak) = (None, false);
        for job in &work.jobs {
            let p = self.proved(&link, &rules, job).await?;
            if place.order.as_ref() == Some(&p.signed) && p.done.ok && p.order.full {
                passed.insert(p.index);
                steps = Some(p.order.chain.len());
                weak |= p.weak;
            }
        }
        ensure!(
            steps.is_some_and(|n| passed.len() == n),
            t!("找不到每一步都通過的證明，沒有合併。請再跑一次。", "there is no proof that every step passed, so it was not merged. Run it again.")
        );
        let secrets = git::secrets_changed(&place, &self.store)?;
        ensure!(
            secrets.is_empty(),
            t!(
                "這些檔案像是密碼或資料庫，沒有測過，也不該合併進去：{}。請移走或寫進 .gitignore。",
                "these files look like secrets or databases; they were not tested and should not be merged: {}. Move them away or add them to .gitignore.",
                secrets.join(", ")
            )
        );
        let tree = git::tree(&place, &self.store)?;
        ensure!(tree == work.tree && tree == place.sent, t!("程式碼在測試之後又改過，請再跑一次", "the code has changed since it was tested; run it again"));
        Ok((place, weak))
    }

    async fn merge(&self, id: &str) -> Result<Value> {
        let (place, _) = self.ready_to_merge(id).await?;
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
                let note = t!("和 {} 有衝突，沒有合併：{}", "conflicts with {}, not merged: {}", place.main, files.join(", "));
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
        .with_context(|| t!("{} 沒有可以取回的檔案", "{} has no files to fetch", id))?;
        // It becomes the name of a folder.
        ensure!(valid_id(&job.id), "bad id");
        let base = if to.is_empty() {
            let dir = self.places()?.get(&job.work).map(|p| p.folder.clone()).or_else(|| self.home.load().ok()?.projects.get(&job.project).map(PathBuf::from));
            dir.map(|d| d.join("masterbrain-out")).unwrap_or_else(|| self.home.path("out")).join(&job.id)
        } else {
            ensure!(Path::new(to).is_absolute(), t!("請寫完整路徑", "give a full path"));
            to.into()
        };
        let rules = self.trust.catch_up(&link).await?;
        let Proof { signed, done, weak, .. } = self.proved(&link, &rules, &job.id).await?;
        let here = self.places()?.get(&job.work).and_then(|p| p.order.clone());
        ensure!(here.is_none_or(|o| o == signed), t!("拿到的結果不是這一輪的，沒有採用", "the result is not from this round and was not taken"));
        let files = done.outputs;
        ensure!(!files.is_empty(), t!("{} 沒有可以取回的檔案", "{} has no files to fetch", id));
        link.download(&self.store, files.iter().map(|f| f.hash.clone()).collect(), |hashes| Request::GetOutputs { id: job.id.clone(), hashes }).await?;
        std::fs::create_dir_all(&base)?;
        // Keep the results out of the project's own history.
        if let Some(parent) = base.parent().filter(|p| p.ends_with("masterbrain-out")) {
            std::fs::write(parent.join(".gitignore"), "*\n")?;
        }
        self.store.lay_out(&files, &base)?;
        Ok(json!({ "folder": base, "files": files.len(), "by_host": weak }))
    }
}

/// For whoever takes in what a host without a say has made. See `Proof::weak`.
pub fn only_the_host() -> String {
    t!(
        "注意：有些步驟是主機做的。主機不能核准，所以結果和「通過」都只有它自己的說法。",
        "note: the host did some of this. It may not approve, so for the files, and that they passed, there is only its own word."
    )
}

/// Notes where the host can be reached, so it is found again after either side
/// has moved to another network.
async fn remember_host(home: Home, link: Link) {
    loop {
        if let Ok(Reply::Hello { addr, .. }) = link.call(&Request::Hello).await {
            if home.load().is_ok_and(|c| c.host.id == addr.id) {
                link.set_host(addr.clone());
            }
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
    ensure!(p.is_absolute() && p.is_dir(), t!("找不到這個資料夾，請貼上完整路徑：{}", "that folder was not found; paste its full path: {}", path));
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

    /// Where to open the page. The ticket works once: other people signed in to the
    /// same computer can see a browser's command line.
    pub fn url(&self, ticket: &str) -> String {
        // After the #, a browser keeps it to itself and never sends it anywhere.
        format!("http://127.0.0.1:{}/#{ticket}", self.port)
    }
}

pub async fn serve(daemon: Arc<Daemon>, until: impl Future<Output = ()> + Send + 'static) -> Result<(Door, impl Future<Output = Result<()>>)> {
    let old = Door::read(&daemon.home).ok().flatten();
    // The same port as last time, but a new key: while this was not running, another
    // program may have taken the port and been shown the old one.
    let want = old.as_ref().map_or(47_100, |d| d.port);
    let listener = match tokio::net::TcpListener::bind(("127.0.0.1", want)).await {
        Ok(l) => l,
        Err(_) => tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?,
    };
    let door = Door { port: listener.local_addr()?.port(), token: net::nonce() };
    write_private(&daemon.home.path("door.json"), &serde_json::to_vec(&door)?)?;
    let app = web(daemon, door.clone());
    Ok((door, async move { Ok(axum::serve(listener, app).with_graceful_shutdown(until).await?) }))
}

fn web(daemon: Arc<Daemon>, door: Door) -> axum::Router {
    use axum::extract::Request as Req;
    use axum::http::{HeaderMap, StatusCode, header};
    use axum::middleware::Next;
    use axum::response::{IntoResponse, Response};
    use axum::routing::{get, post};

    let file = |kind: &'static str, body: &'static str| get(move || async move { ([(header::CONTENT_TYPE, kind)], body) });
    let (token, giver) = (door.token.clone(), daemon.clone());
    let enter = move |body: axum::Json<Value>| async move {
        if giver.use_ticket(body.0["ticket"].as_str().unwrap_or("")) {
            axum::Json(json!({ "key": token })).into_response()
        } else {
            (StatusCode::FORBIDDEN, axum::Json(json!({ "error": wrong_key() }))).into_response()
        }
    };
    let token = door.token.clone();
    let api = move |headers: HeaderMap, body: axum::Json<Ask>| async move {
        // A page from elsewhere cannot read the token and cannot add this header
        // without the browser asking us first, which we never allow.
        let given = headers.get("x-masterbrain").and_then(|v| v.to_str().ok()).unwrap_or("");
        if !same_text(given, &token) {
            return (StatusCode::FORBIDDEN, axum::Json(json!({ "error": wrong_key() }))).into_response();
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
        .route("/icon.svg", file("image/svg+xml", include_str!("../assets/icon.svg")))
        .route("/enter", post(enter))
        .route("/api", post(api))
        .layer(axum::middleware::from_fn(guard))
}

fn wrong_key() -> String {
    t!("這個頁面已經失效，請再點一次 masterbrain 重新打開", "this page is no longer valid; open masterbrain again")
}

/// Asks the running program something, from another process on this machine.
pub async fn call(home: &Home, ask: &Ask) -> Result<Value> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let not_running = || t!("masterbrain 沒有在執行，請先打開它", "masterbrain is not running; open it first");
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

    async fn raw_enter(p: u16, ticket: String) -> String {
        raw(p, &format!("POST /enter HTTP/1.1\r\nHost: 127.0.0.1:{p}\r\nContent-Type: application/json\r\n"), &json!({ "ticket": ticket }).to_string()).await
    }

    #[tokio::test]
    async fn other_web_pages_and_other_users_cannot_call_in() {
        let d = temp();
        let daemon = Daemon::new(Home::at(d.path().into()).unwrap()).unwrap();
        let (door, server) = serve(daemon.clone(), std::future::pending()).await.unwrap();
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

        // A ticket is good for one page.
        let ticket = call(&daemon.home, &Ask::Ticket).await.unwrap()["ticket"].as_str().unwrap().to_string();
        assert_ne!(ticket, *t);
        let enter = |t: &str| raw_enter(p, t.to_string());
        assert!(enter("x").await.starts_with("HTTP/1.1 403") && enter("").await.starts_with("HTTP/1.1 403"));
        assert!(enter(&ticket).await.contains(t.as_str()));
        assert!(enter(&ticket).await.starts_with("HTTP/1.1 403"));

        // The next run has another key.
        let (again, _server) = serve(daemon.clone(), std::future::pending()).await.unwrap();
        assert_ne!(again.token, *t);
    }
}
