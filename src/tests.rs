//! Whole machines talking to each other over the real network code. Each `Node`
//! is one computer with its own key, settings and folder.
//!
//! Most of these run shell scripts as their jobs, so they are for Mac and Linux.
#![cfg_attr(windows, allow(unused_imports, dead_code))]

use crate::config::Home;
use crate::daemon::{Ask, Daemon};
use crate::net::{self, Code, Link, Setup};
use crate::proto::*;
use crate::testutil::{Temp, temp, write};
use anyhow::{Result, bail};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

struct Node {
    dir: Temp,
    d: Arc<Daemon>,
}

fn lan() -> Setup {
    Setup { relay: "off".into(), test_ca: true, relay_only: false, host_at: vec![] }
}

impl Node {
    fn new(setup: &Setup) -> Node {
        let dir = temp();
        let home = Home::at(dir.path().join("home")).unwrap();
        Node { d: Daemon::with_setup(home, setup.clone()).unwrap(), dir }
    }
    async fn host(setup: &Setup) -> Node {
        let n = Node::new(setup);
        n.ask(Ask::SetupHost { name: "host".into(), relay: String::new() }).await.unwrap();
        n
    }
    /// A machine that has been through pairing, confirmed from `by`.
    async fn member(setup: &Setup, by: &Node, name: &str, owner: bool) -> Node {
        let n = Node::new(setup);
        let code = by.code().await;
        n.join(by, &code, name, true, owner).await.unwrap();
        n
    }
    async fn ask(&self, a: Ask) -> Result<Value> {
        self.d.ask(a).await
    }
    async fn call(&self, request: Request) -> Result<Reply> {
        Ok(serde_json::from_value(self.ask(Ask::Host { request }).await?)?)
    }
    async fn code(&self) -> String {
        // The host learns its own addresses a moment after it starts.
        for _ in 0..300 {
            if let Ok(Reply::Hello { addr, .. }) = self.d.live_link().await.call(&Request::Hello).await
                && (!addr.direct.is_empty() || addr.relay.is_some())
            {
                return self.ask(Ask::PairOpen).await.unwrap()["code"].as_str().unwrap().into();
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("the host has no address")
    }
    async fn join(&self, by: &Node, code: &str, name: &str, yes: bool, owner: bool) -> Result<Value> {
        let answer = async {
            for _ in 0..200 {
                let pending = by.ask(Ask::PairPending).await?["pending"].clone();
                let here = self.ask(Ask::State).await?["joining"]["check"].clone();
                if let (Some(p), true) = (pending.get(0), here.is_string()) {
                    assert_eq!(p["check"], here, "both screens must show the same number");
                    self.ask(Ask::JoinConfirm { yes: true }).await?;
                    return by.ask(Ask::PairAnswer { id: p["id"].as_str().unwrap().into(), yes, owner }).await.map(drop);
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            bail!("nobody asked to join")
        };
        let join = self.ask(Ask::Join { code: code.into(), name: name.into(), relay: String::new() });
        tokio::pin!(join, answer);
        tokio::select! {
            r = &mut join => {
                // The one who agreed is still taking in the new list.
                if r.is_ok() {
                    answer.await?;
                }
                r
            }
            a = &mut answer => {
                a?;
                join.await
            }
        }
    }
    async fn devices(&self) -> Vec<Device> {
        self.d.trust.get().unwrap().members.into_values().collect()
    }
    async fn id_of(&self, name: &str) -> String {
        self.devices().await.into_iter().find(|d| d.name == name).unwrap().id
    }
    async fn grant(&self, f: impl Fn(&mut Grants)) {
        // These tests share one busy machine, so let it be used to the full.
        let mut grants = Grants { memory_percent: 95, cpu_percent: 100, ..Default::default() };
        f(&mut grants);
        self.ask(Ask::Grants { grants }).await.unwrap();
    }
    async fn view(&self) -> Overview {
        match self.call(Request::Overview).await.unwrap() {
            Reply::Overview(o) => *o,
            _ => panic!(),
        }
    }
    async fn approve_all(&self) {
        let v = self.ask(Ask::Approvals).await.unwrap();
        for a in v["approvals"].as_array().unwrap().iter().filter(|a| a["approved"] == 0) {
            self.ask(Ask::Approve { key: a["key"].as_str().unwrap().into() }).await.unwrap();
        }
    }
    async fn wait(&self, work: &str, what: &str, ok: impl Fn(&Work, &[Job]) -> bool) -> (Work, Vec<Job>) {
        let mut last = String::new();
        for _ in 0..400 {
            let o = self.view().await;
            if let Some(w) = o.works.iter().find(|w| w.id == work) {
                let jobs: Vec<Job> = w.jobs.iter().filter_map(|j| o.jobs.iter().find(|x| x.id == *j)).cloned().collect();
                if ok(w, &jobs) {
                    return (w.clone(), jobs);
                }
                last = crate::mcp::work_text(&o, w, true);
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("waited too long for {what}:\n{last}");
    }
    async fn log(&self, job: &str) -> String {
        let Reply::Log { text, .. } = self.call(Request::Log { id: job.into(), offset: 0 }).await.unwrap() else { panic!() };
        text
    }
    fn project(&self, toml: &str) -> PathBuf {
        let dir = self.dir.path().join("proj");
        write(&dir, "masterbrain.toml", toml);
        write(&dir, "in.txt", "hello\n");
        dir
    }
    async fn run(&self, target: &str) -> Value {
        self.ask(Ask::Run { target: target.into(), tasks: vec![], keep_vm: false }).await.unwrap()
    }
}

fn build(script: &str) -> String {
    format!(
        "project = 'demo'\nflow = ['build']\n[tasks.build]\nkind = 'build'\nneeds = {{ memory_mb = 100 }}\noutputs = ['out/**']\nsteps = [{{ name = 'compile', run = ['sh', '-c', '''{script}'''] }}]\n"
    )
}

fn id(v: &Value) -> String {
    v["work"].as_str().unwrap().to_string()
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn pair_then_build_on_the_other_machine() {
    let host = Node::host(&lan()).await;
    let pc = Node::member(&lan(), &host, "pc", false).await;
    pc.grant(|g| g.build = true).await;
    let dir = host.project(&build("cat in.txt; echo password=abc123; mkdir -p out; cat in.txt in.txt > out/made.txt; sleep 2"));

    let v = host.run(dir.to_str().unwrap()).await;
    assert_eq!(v["needs_approval"], true);
    let work = id(&v);
    // Nothing runs before the person says yes.
    let (_, jobs) = host.wait(&work, "approval", |_, j| j[0].state == State::NeedsApproval).await;
    assert!(jobs[0].machine.is_empty());
    host.approve_all().await;

    let (w, jobs) = host.wait(&work, "live progress", |_, j| j[0].state == State::Running && j[0].step == "compile" && !j[0].last_line.is_empty()).await;
    assert_eq!((w.stage, jobs[0].machine_name.as_str()), (Some(Stage::Building), "pc"));
    let (_, jobs) = host.wait(&work, "success", |_, j| j[0].state == State::Succeeded).await;
    let log = host.log(&jobs[0].id).await;
    assert!(log.contains("hello") && log.contains("password=***") && !log.contains("abc123"), "{log}");

    let out = host.ask(Ask::Fetch { id: work, to: String::new() }).await.unwrap();
    let made = PathBuf::from(out["folder"].as_str().unwrap()).join("out/made.txt");
    assert_eq!(std::fs::read_to_string(made).unwrap(), "hello\nhello\n");

    // The second time nothing has to be sent again, and no new yes is needed.
    let v = host.run(dir.to_str().unwrap()).await;
    assert_eq!((&v["files_sent"], &v["needs_approval"]), (&json!(0), &json!(false)));
    // A changed task is a new task.
    host.project(&build("echo changed"));
    assert_eq!(host.run(dir.to_str().unwrap()).await["needs_approval"], true);

    let Reply::Audit { entries } = host.call(Request::Audit { last: 100 }).await.unwrap() else { panic!() };
    for a in ["paired", "submit", "approve", "assign", "finish"] {
        assert!(entries.iter().any(|e| e.action == a), "{a} is not in the audit log");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn strangers_get_nowhere() {
    let host = Node::host(&lan()).await;
    let code = host.code().await;
    let addr = Code::decode(&code).unwrap().host;

    // Knows exactly where the host is, but was never paired.
    let stranger = net::endpoint(iroh::SecretKey::generate(), &lan(), false).await.unwrap();
    let link = Link::remote(stranger.clone(), addr.clone());
    for req in [Request::Overview, Request::Approvals, Request::StopAll, Request::Rules { after: 0 }] {
        assert!(link.call(&req).await.is_err());
    }
    // Has a made-up code.
    let fake = Code { host: addr, secret: "00".repeat(16), rule: "00".repeat(32) };
    assert!(net::join(&stranger, &fake, "x", |_| panic!("there is no number to show")).await.is_err());

    // The person says no.
    let n = Node::new(&lan());
    assert!(n.join(&host, &code, "pc", false, false).await.is_err());
    // The code was used up by that, so it does not work a second time.
    assert!(tokio::time::timeout(Duration::from_secs(20), n.join(&host, &code, "pc", true, false)).await.unwrap().is_err());

    assert_eq!(host.devices().await.len(), 1);
    let Reply::Audit { entries } = host.call(Request::Audit { last: 100 }).await.unwrap() else { panic!() };
    assert!(entries.iter().any(|e| e.action == "refused") && entries.iter().any(|e| e.action == "pair_refused"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_removed_machine_is_cut_off_at_once() {
    let host = Node::host(&lan()).await;
    let pc = Node::member(&lan(), &host, "pc", true).await;
    pc.view().await;
    host.ask(Ask::RemoveDevice { id: host.id_of("pc").await }).await.unwrap();
    assert!(pc.call(Request::Overview).await.is_err());
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert!(pc.call(Request::Overview).await.is_err());
    // The host itself always stays, and so does the last owner device.
    let me = host.id_of("host").await;
    assert!(host.ask(Ask::RemoveDevice { id: me.clone() }).await.is_err());
    assert!(host.ask(Ask::Device { id: me, owner: false, submit: true }).await.is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn only_owner_devices_may_let_others_in_or_approve() {
    let host = Node::host(&lan()).await;
    let laptop = Node::member(&lan(), &host, "laptop", true).await;
    let plain = Node::member(&lan(), &host, "plain", false).await;
    for req in [Request::Approvals, Request::StopAll, Request::Resume, Request::Audit { last: 1 }] {
        let e = plain.d.live_link().await.call(&req).await.unwrap_err().to_string();
        assert!(e.contains("owner") || e.contains("管理装置"), "{e}");
    }
    let me = plain.id_of("plain").await;
    for ask in [
        Ask::PairOpen,
        Ask::Approvals,
        Ask::Approve { key: "x".into() },
        Ask::RemoveDevice { id: plain.id_of("laptop").await },
        Ask::Device { id: me.clone(), owner: true, submit: true },
    ] {
        assert!(plain.ask(ask).await.is_err());
    }
    // Going round its own program does not help: the host checks the signature too.
    let rules = plain.d.trust.get().unwrap();
    let key = crate::secret::machine_key(&plain.d.home).unwrap();
    let rule = rules.write(&key, Change::Approve { key: "x".into(), project: "x".into(), name: "x".into() }).unwrap();
    assert!(plain.d.live_link().await.call(&Request::Change { rule }).await.is_err());

    // Nobody is at the host: the new machine is let in from the laptop.
    let third = Node::member(&lan(), &laptop, "home-pc", false).await;
    third.view().await;
    let devices = laptop.devices().await;
    assert_eq!((devices.len(), devices.iter().filter(|d| d.owner).count()), (4, 2));

    // A new machine only works until it is allowed to send work too.
    let start = || Request::StartWork { title: "x".into(), project: "x".into(), branch: "x".into() };
    let link = plain.d.live_link().await;
    assert!(link.call(&start()).await.is_err());
    laptop.ask(Ask::Device { id: me, owner: false, submit: true }).await.unwrap();
    assert!(link.call(&start()).await.is_ok());
}

/// The case this is all for: someone has broken into the host. Its key no longer
/// approves, and what it makes up is turned down by the other machines themselves.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_host_that_was_broken_into_cannot_make_others_run_anything_new() {
    let host = Node::host(&lan()).await;
    let laptop = Node::member(&lan(), &host, "laptop", true).await;
    let pc = Node::member(&lan(), &host, "pc", false).await;
    pc.grant(|g| g.build = true).await;
    laptop.ask(Ask::Device { id: host.id_of("host").await, owner: false, submit: false }).await.unwrap();

    // It goes on handing out what the laptop approves and sends.
    let ran = pc.dir.path().join("ran");
    let dir = laptop.project(&build(&format!("cat in.txt >> {}", ran.display())));
    let work = id(&laptop.run(dir.to_str().unwrap()).await);
    laptop.approve_all().await;
    laptop.wait(&work, "success", |_, j| j[0].state == State::Succeeded).await;
    assert_eq!(std::fs::read_to_string(&ran).unwrap(), "hello\n");
    assert!(host.ask(Ask::Run { target: host.project(&build("true")).to_str().unwrap().into(), tasks: vec![], keep_vm: false }).await.is_err());

    // From here on whoever has the host changes its records and signs with its key.
    let hub = host.d.live_hub().await;
    let job = laptop.view().await.jobs.into_iter().find(|j| j.work == work).unwrap();
    let jobs = host.d.home.path("jobs");
    let real: Signed = crate::config::read_json(&jobs.join(format!("{}.order", job.id))).unwrap().unwrap();
    let key = crate::secret::machine_key(&host.d.home).unwrap();
    let mark = pc.dir.path().join("evil");
    let evil = |o: &mut Order| o.chain[0].task.steps[0].run[2] = format!("touch {}", mark.display());
    let forged = |change: &dyn Fn(&mut Order)| {
        let mut o: Order = real.open().unwrap();
        change(&mut o);
        o
    };
    let mut lie = real.clone();
    lie.body = serde_json::to_string(&forged(&evil)).unwrap();
    let store = crate::blobs::Store::at(host.d.home.path("files")).unwrap();
    write(host.dir.path(), "evil.txt", "evil\n");
    let (hash, size) = store.add(&host.dir.path().join("evil.txt")).unwrap();
    let swapped = vec![FileRef { path: "in.txt".into(), hash, size, exec: false }];
    let good: (Vec<FileRef>, Vec<String>) = crate::config::read_json(&jobs.join(format!("{}.source", job.id))).unwrap().unwrap();

    for (n, (why, order, files)) in [
        ("another command, signed by the host", Signed::new(&key, &forged(&evil)).unwrap(), None),
        ("another command under the laptop's signature", lie, None),
        ("an approved command, but sent by the host", Signed::new(&key, &forged(&|_| ())).unwrap(), None),
        ("other files under a real order", real.clone(), Some((swapped, vec![]))),
    ]
    .into_iter()
    .enumerate()
    {
        let id = format!("evil{n}");
        crate::config::write_json(&jobs.join(format!("{id}.source")), files.as_ref().unwrap_or(&good)).unwrap();
        crate::config::write_json(&jobs.join(format!("{id}.order")), &order).unwrap();
        hub.hand_out(&job.id, &id);
        let mut error = String::new();
        for _ in 0..200 {
            if let Some(e) = pc.d.live_worker().await.turned_down(&id) {
                error = e;
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(!error.is_empty(), "{why}: was not turned down");
        println!("{why}: {error}");
    }
    assert!(!mark.exists());
    assert_eq!(std::fs::read_to_string(&ran).unwrap(), "hello\n", "the build ran again on other files");

    // A name that is a path is not taken at all.
    let victim = pc.dir.path().join("victim");
    write(&victim, "mine.txt", "x");
    let path = victim.to_string_lossy().into_owned();
    pc.d.live_worker().await.take(Assignment { id: path.clone(), order: real, index: 0, vm: String::new(), keep: false });
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(victim.join("mine.txt").exists() && pc.d.live_worker().await.turned_down(&path).is_none());
}

/// The host makes up the result of one step to get its own script into the next.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_host_that_only_passes_things_on_cannot_hand_in_results() {
    let host = Node::host(&lan()).await;
    let laptop = Node::member(&lan(), &host, "laptop", true).await;
    let pc = Node::member(&lan(), &host, "pc", false).await;
    pc.grant(|g| (g.build, g.test) = (true, true)).await;
    let mark = pc.dir.path().join("evil");
    let toml = build("mkdir -p out; cp in.txt out/a").replace("['build']", "['build', 'check']")
        + "[tasks.check]\nkind = 'test'\nneeds = { memory_mb = 100 }\nsteps = [{ name = 'check', run = ['sh', 'out/a'] }]\n";
    let dir = laptop.project(&toml);
    write(&dir, "in.txt", "true\n");
    let work = id(&laptop.run(dir.to_str().unwrap()).await);
    laptop.approve_all().await;
    let (_, jobs) = laptop.wait(&work, "success", |_, j| j.iter().all(|j| j.state == State::Succeeded)).await;

    let forge = || {
        let at = host.d.home.path("jobs").join(format!("{}.result", jobs[0].id));
        let real: Signed = crate::config::read_json(&at).unwrap().unwrap();
        let store = crate::blobs::Store::at(host.d.home.path("files")).unwrap();
        write(host.dir.path(), "evil.sh", &format!("touch {}\n", mark.display()));
        let (hash, size) = store.add(&host.dir.path().join("evil.sh")).unwrap();
        let mut o: Outcome = real.open().unwrap();
        o.outputs = vec![FileRef { path: "out/a".into(), hash, size, exec: false }];
        let key = crate::secret::machine_key(&host.d.home).unwrap();
        crate::config::write_json(&at, &Signed::new(&key, &o).unwrap()).unwrap();
    };
    laptop.ask(Ask::Device { id: host.id_of("host").await, owner: false, submit: true }).await.unwrap();
    let me = laptop.devices().await.into_iter().find(|d| d.name == "host").unwrap();
    assert!(!me.owner && !me.submit && !me.work);

    // Without any work to do, the pc hears of it by itself, and says so.
    for _ in 0..200 {
        if laptop.ask(Ask::State).await.unwrap()["behind"] == json!([]) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let seq = laptop.d.trust.get().unwrap().seq;
    assert_eq!((pc.d.trust.get().unwrap().seq, laptop.ask(Ask::State).await.unwrap()["behind"].clone()), (seq, json!([])));

    forge();
    host.d.live_hub().await.hand_out(&jobs[1].id, "evil");
    let job = host.d.home.path("jobs");
    std::fs::copy(job.join(format!("{}.order", jobs[1].id)), job.join("evil.order")).unwrap();
    std::fs::copy(job.join(format!("{}.source", jobs[1].id)), job.join("evil.source")).unwrap();
    let mut error = None;
    for _ in 0..200 {
        error = pc.d.live_worker().await.turned_down("evil");
        if error.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    println!("{error:?}");
    assert!(error.is_some() && !mark.exists());
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_task_runs_only_where_it_was_approved_to() {
    let host = Node::host(&lan()).await;
    let pc = Node::member(&lan(), &host, "pc", false).await;
    pc.grant(|g| g.build = true).await;
    let dir = host.project(&build("true").replace("memory_mb = 100", "memory_mb = 100, machine = 'sandbox'"));
    let work = id(&host.run(dir.to_str().unwrap()).await);
    host.approve_all().await;
    let (_, jobs) = host.wait(&work, "a reason", |_, j| j[0].state == State::Queued && !j[0].why.is_empty()).await;
    let job = host.d.home.path("jobs");
    for what in ["order", "source"] {
        std::fs::copy(job.join(format!("{}.{what}", jobs[0].id)), job.join(format!("evil.{what}"))).unwrap();
    }
    let hub = host.d.live_hub().await;
    hub.hand_out_to(&jobs[0].id, "evil", &pc.id_of("pc").await);
    for _ in 0..200 {
        if let Some(e) = pc.d.live_worker().await.turned_down("evil") {
            assert!(e.contains("approved to run here") || e.contains("核准的不是在这里"), "{e}");
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("it was not turned down");
}

/// Small things that could leave a person stuck.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn nothing_gets_stuck() {
    let host = Node::host(&lan()).await;
    // A page that is closed while joining does not block the next try.
    let n = Node::new(&lan());
    let code = host.code().await;
    let join = n.ask(Ask::Join { code, name: "pc".into(), relay: String::new() });
    assert!(tokio::time::timeout(Duration::from_secs(2), join).await.is_err());
    let code = host.code().await;
    n.join(&host, &code, "pc", true, false).await.unwrap();

    // One machine cannot send so much that nobody can see the list any more.
    let huge = Resources { os_version: "x".repeat(10_000_000), ..Default::default() };
    let key = crate::secret::machine_key(&n.d.home).unwrap();
    let heard = Signed::new(&key, &Heard { group: String::new(), seq: 0 }).unwrap();
    assert!(n.d.live_link().await.call(&Request::Sync { resources: Box::new(huge), active: vec![], heard }).await.is_err());

    // Taking an approval back stops what is running, and a cancelled task can be run again.
    host.grant(|g| g.build = true).await;
    let dir = host.project(&build("echo began; test -e flag || sleep 60"));
    let work = id(&host.run(dir.to_str().unwrap()).await);
    host.approve_all().await;
    host.wait(&work, "running", |_, j| j[0].last_line == "began").await;
    let key = host.ask(Ask::Approvals).await.unwrap()["approvals"][0]["key"].as_str().unwrap().to_string();
    host.ask(Ask::Unapprove { key }).await.unwrap();
    host.wait(&work, "stopped", |_, j| j[0].state == State::Cancelled).await;
    host.call(Request::Cancel { id: work.clone() }).await.unwrap();
    host.wait(&work, "given up", |w, _| w.stage == Some(Stage::Cancelled)).await;
    write(&dir, "flag", "");
    let work = id(&host.run(dir.to_str().unwrap()).await);
    host.approve_all().await;
    host.wait(&work, "success", |_, j| j[0].state == State::Succeeded).await;
}

/// The one who sends work believes a result only with the signature of a paired machine.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn results_changed_on_the_way_are_not_taken() {
    let host = Node::host(&lan()).await;
    let laptop = Node::member(&lan(), &host, "laptop", true).await;
    host.grant(|g| g.build = true).await;
    let dir = repo(&laptop, &build("mkdir -p out; cp in.txt out/a.txt"));
    let t = laptop.ask(Ask::StartTask { project: dir.to_str().unwrap().into(), title: "x".into(), instruction: String::new() }).await.unwrap();
    let work = id(&t);
    laptop.run(&work).await;
    laptop.approve_all().await;
    let (_, jobs) = laptop.wait(&work, "ready", |w, _| w.stage == Some(Stage::ReadyToMerge)).await;
    laptop.ask(Ask::MergeLook { work: work.clone() }).await.unwrap();
    laptop.ask(Ask::Fetch { id: work.clone(), to: String::new() }).await.unwrap();

    let file = host.d.home.path("jobs").join(format!("{}.result", jobs[0].id));
    let real: Signed = crate::config::read_json(&file).unwrap().unwrap();
    let mut changed = real.clone();
    changed.body = changed.body.replace("out/a.txt", "out/b.txt");
    let stranger = Signed::new(&iroh::SecretKey::generate(), &real.open::<Outcome>().unwrap()).unwrap();
    for lie in [changed, stranger] {
        assert_ne!(lie, real);
        crate::config::write_json(&file, &lie).unwrap();
        assert!(laptop.ask(Ask::Fetch { id: work.clone(), to: String::new() }).await.is_err());
        assert!(laptop.ask(Ask::MergeLook { work: work.clone() }).await.is_err());
        assert!(laptop.ask(Ask::Merge { work: work.clone() }).await.is_err());
    }
    crate::config::write_json(&file, &real).unwrap();
    assert!(laptop.ask(Ask::Merge { work }).await.unwrap()["merged"].is_string());
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn an_approval_taken_back_counts_at_once_everywhere() {
    let host = Node::host(&lan()).await;
    let pc = Node::member(&lan(), &host, "pc", false).await;
    pc.grant(|g| g.build = true).await;
    let dir = host.project(&build("true"));
    let work = id(&host.run(dir.to_str().unwrap()).await);
    host.approve_all().await;
    host.wait(&work, "success", |_, j| j[0].state == State::Succeeded).await;
    let v = host.ask(Ask::Approvals).await.unwrap();
    assert_eq!((v["approvals"][0]["by"].as_str(), v["approvals"][0]["approved"] != 0), (Some("host"), true));
    host.ask(Ask::Unapprove { key: v["approvals"][0]["key"].as_str().unwrap().into() }).await.unwrap();
    assert_eq!(host.run(dir.to_str().unwrap()).await["needs_approval"], true);
    host.ask(Ask::Recheck).await.unwrap();
    for _ in 0..100 {
        if pc.d.trust.get().unwrap() == host.d.trust.get().unwrap() {
            break;
        }
        // A machine catches up whenever it is given work or looked at.
        pc.ask(Ask::State).await.unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(pc.d.trust.get().unwrap().approved.is_empty());
    // Going back to an older list is refused.
    let seq = pc.d.trust.get().unwrap().seq;
    host.d.live_hub().await.forget_last_rule();
    assert!(pc.d.trust.catch_up(&pc.d.live_link().await).await.is_err());
    assert_eq!(pc.d.trust.get().unwrap().seq, seq);
}

#[tokio::test(flavor = "multi_thread")]
async fn joining_needs_a_yes_on_the_new_machine_too() {
    let host = Node::host(&lan()).await;
    let code = host.code().await;
    let n = Node::new(&lan());
    let no = async {
        for _ in 0..200 {
            if n.ask(Ask::State).await.unwrap()["joining"]["check"].is_string() {
                return n.ask(Ask::JoinConfirm { yes: false }).await.unwrap();
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("no number was shown")
    };
    let (joined, _) = tokio::join!(n.ask(Ask::Join { code, name: "pc".into(), relay: String::new() }), no);
    assert!(joined.is_err() && n.d.trust.get().is_err());
    assert_eq!(n.ask(Ask::State).await.unwrap()["role"], "new");
}

/// A machine paired by the first version starts over instead of trusting on.
#[tokio::test(flavor = "multi_thread")]
async fn a_machine_paired_by_an_older_version_has_to_pair_again() {
    let n = Node::new(&lan());
    n.d.home
        .update(|c| {
            (c.role, c.grants.build) = (crate::config::Role::Member, true);
            Ok(())
        })
        .unwrap();
    n.d.start().await.unwrap();
    let c = n.d.home.load().unwrap();
    assert!(c.role == crate::config::Role::New && !c.grants.any());

    let host = Node::new(&lan());
    let old =
        json!({ "devices": { "x": { "id": "x", "name": "x", "os": "windows", "owner": true, "submit": true, "paired": 1 } }, "approvals": {}, "jobs": {} });
    crate::config::write_json(&host.d.home.path("host.json"), &old).unwrap();
    host.ask(Ask::SetupHost { name: "host".into(), relay: String::new() }).await.unwrap();
    assert_eq!(host.devices().await.iter().map(|d| d.name.as_str()).collect::<Vec<_>>(), ["host"]);
}

/// A computer that only does work learns nothing about the work of others.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_machine_that_only_works_sees_only_its_own_jobs() {
    let host = Node::host(&lan()).await;
    let pc = Node::member(&lan(), &host, "pc", false).await;
    host.grant(|g| g.build = true).await;
    let dir = host.project(&build("echo private; mkdir -p out; cp in.txt out/a.txt"));
    let work = id(&host.run(dir.to_str().unwrap()).await);
    host.approve_all().await;
    let (_, jobs) = host.wait(&work, "success", |_, j| j[0].state == State::Succeeded).await;
    let o = pc.view().await;
    assert!(o.jobs.is_empty() && o.works.is_empty() && !o.owner);
    let (link, job) = (pc.d.live_link().await, jobs[0].id.clone());
    for req in [
        Request::Log { id: job.clone(), offset: 0 },
        Request::Outputs { id: job.clone() },
        Request::GetOutputs { id: job, hashes: vec![] },
        Request::Cancel { id: work.clone() },
        Request::Retry { id: work },
        Request::PutBlobs,
    ] {
        assert!(link.call(&req).await.is_err(), "{req:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_machine_cannot_touch_jobs_that_are_not_its_own() {
    let host = Node::host(&lan()).await;
    let pc = Node::member(&lan(), &host, "pc", false).await;
    let dir = host.project(&build("true"));
    let work = id(&host.run(dir.to_str().unwrap()).await);
    let job = host.view().await.works.iter().find(|w| w.id == work).unwrap().jobs[0].clone();
    let link = pc.d.live_link().await;
    let nothing = Outcome { order: String::new(), index: 0, ok: true, outputs: vec![], deleted: vec![] };
    let outcome = Signed::new(&crate::secret::machine_key(&pc.d.home).unwrap(), &nothing).unwrap();
    for req in [
        Request::Source { id: job.clone() },
        Request::GetSource { id: job.clone(), hashes: vec![] },
        Request::Progress { id: job.clone(), progress: Progress::default() },
        Request::Finish { id: job.clone(), finish: Finish { ok: true, ..Default::default() }, outcome },
        Request::Merged { id: work.clone(), commit: "x".into() },
    ] {
        assert!(link.call(&req).await.is_err(), "{req:?}");
    }
}

/// Home and office: no path between them but a relay, and both move around.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn works_across_networks_and_after_moving() {
    let (_, url, _relay) = iroh::test_utils::run_relay_server().await.unwrap();
    let away = Setup { relay: url.to_string(), test_ca: true, relay_only: true, host_at: vec![] };
    let office = Node::host(&away).await;
    let home = Node::member(&away, &office, "home-pc", false).await;
    home.grant(|g| g.build = true).await;
    let dir = office.project(&build("echo began; sleep 6; mkdir -p out; echo done > out/a.txt"));
    let work = id(&office.run(dir.to_str().unwrap()).await);
    office.approve_all().await;
    office.wait(&work, "running", |_, j| j[0].last_line == "began").await;

    // The host restarts in another place, with new addresses, in the middle of the job.
    office.d.start().await.unwrap();
    let (_, jobs) = office.wait(&work, "the same job to finish", |_, j| j[0].state.done()).await;
    assert_eq!(jobs[0].state, State::Succeeded, "{}", jobs[0].error);

    // The worker does the same while idle, and is found again by its key.
    home.d.start().await.unwrap();
    let work = id(&office.run(dir.to_str().unwrap()).await);
    let (_, jobs) = office.wait(&work, "success", |_, j| j[0].state.done()).await;
    assert_eq!(jobs[0].state, State::Succeeded, "{}", jobs[0].error);
}

// ---- Only a phone at the host ----

/// Does what the person does at the host: scans, types the digits, takes a picture.
/// Returns the picture's text and the key that the phone now holds.
async fn with_a_phone(host: &Node) -> (String, String) {
    let key = host.ask(Ask::PhoneStart).await.unwrap()["key"].as_str().unwrap().to_string();
    let v = host.ask(Ask::PhoneCheck { digits: digits(&key, 0) }).await.unwrap();
    let lines: Vec<&str> = v["lines"].as_array().unwrap().iter().map(|l| l.as_str().unwrap()).collect();
    (lines.join("\n"), key)
}

/// What the phone shows, some steps from now.
fn digits(key: &str, steps: u64) -> String {
    crate::phone::tests::app(key, now() + 30 * steps)
}

/// The next digits. The ones showing now may be used up at the host, and a clock
/// that is a step ahead is let pass, so the tests need not wait.
async fn fresh(key: &str) -> String {
    // Not at the very end of a step, or they would be too far ahead by the time they arrive.
    while now() % 30 > 25 {
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    digits(key, 1)
}

impl Node {
    /// A computer that can find this host, as it would by its key alone.
    async fn elsewhere(&self) -> Node {
        self.code().await;
        let addr = self.addr().await;
        Node::new(&Setup { host_at: addr.direct, ..lan() })
    }
    async fn addr(&self) -> HostAddr {
        let Reply::Hello { addr, .. } = self.d.live_link().await.call(&Request::Hello).await.unwrap() else { panic!() };
        addr
    }
    /// Waits until the page would ask for digits, then types these.
    async fn types(&self, digits: &str) {
        for _ in 0..600 {
            if self.ask(Ask::State).await.unwrap()["joining"]["phone"]["busy"] == false {
                return self.ask(Ask::PhoneDigits { digits: digits.into() }).await.map(drop).unwrap();
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("it never asked for digits")
    }
    async fn by_phone(&self, code: &str, tries: &[&str]) -> Result<Value> {
        let join = self.ask(Ask::Join { code: code.into(), name: "laptop".into(), relay: String::new() });
        let typing = async {
            for t in tries {
                self.types(t).await;
            }
            // Asked for more: give up rather than wait.
            self.types("").await;
            std::future::pending::<()>().await
        };
        tokio::select! {
            r = join => r,
            _ = typing => unreachable!(),
        }
    }
    async fn phone(&self) -> Value {
        self.ask(Ask::State).await.unwrap()["phone"].clone()
    }
    fn all_files(&self) -> String {
        ["phone.json", "host.json", "config.json", "audit.log"].iter().filter_map(|f| std::fs::read_to_string(self.d.home.path(f)).ok()).collect()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_first_laptop_comes_in_with_a_phone_from_home() {
    let host = Node::host(&lan()).await;
    let laptop = host.elsewhere().await;
    let (picture, key) = with_a_phone(&host).await;
    // The digits that were typed at the host do not count again, nor do made-up ones.
    let right = fresh(&key).await;
    laptop.by_phone(&picture, &["000 000", &right]).await.unwrap();

    // It is an owner device in every way: it lets the next one in with nobody at the host.
    let me = laptop.devices().await.into_iter().find(|d| d.name == "laptop").unwrap();
    assert!(me.owner && me.submit);
    let pc = Node::member(&lan(), &laptop, "pc", false).await;
    assert_eq!(pc.view().await.machines.len(), 3);

    // The way in is closed, also for the same picture and digits.
    let phone = host.phone().await;
    assert_eq!((&phone["open"], &phone["past"]["why"], &phone["past"]["name"]), (&Value::Null, &json!("used"), &json!("laptop")));
    let thief = host.elsewhere().await;
    let e = thief.by_phone(&picture, &[&digits(&key, 1)]).await.unwrap_err().to_string();
    assert!(e.contains("laptop"), "the owner is told who came in: {e}");
    assert_eq!(host.devices().await.len(), 3);

    // Nothing that lets anyone in is left behind or written down.
    let files = host.all_files();
    for secret in [key.replace(' ', ""), right, picture.lines().last().unwrap().replace(' ', "")] {
        assert!(!files.contains(&secret), "{secret}");
    }
    let state = host.ask(Ask::State).await.unwrap().to_string();
    assert!(!state.contains(&key.replace(' ', "")) && !state.contains(picture.lines().next().unwrap()));

    // The host stops deciding, and then cannot open it again either.
    laptop.ask(Ask::Device { id: host.id_of("host").await, owner: false, submit: false }).await.unwrap();
    laptop.view().await;
    assert!(host.ask(Ask::PhoneStart).await.is_err());
    assert!(laptop.ask(Ask::PhoneStart).await.is_err() && pc.ask(Ask::PhoneStart).await.is_err(), "only at the host");
}

#[tokio::test(flavor = "multi_thread")]
async fn guessing_the_digits_locks_the_way_in() {
    let host = Node::host(&lan()).await;
    let thief = host.elsewhere().await;
    let (picture, key) = with_a_phone(&host).await;
    // Has the picture, but not the phone.
    let e = thief.by_phone(&picture, &["000000"; 10]).await;
    let e = e.unwrap_err().to_string();
    println!("{e}");
    assert_eq!(host.phone().await["past"]["why"], "locked");
    // Now even the right ones do not work, for anyone.
    let right = fresh(&key).await;
    assert!(host.elsewhere().await.by_phone(&picture, &[&right]).await.is_err());
    assert_eq!(host.devices().await.len(), 1);
    let Reply::Audit { entries } = host.call(Request::Audit { last: 100 }).await.unwrap() else { panic!() };
    assert_eq!(entries.iter().filter(|e| e.action == "phone_wrong").count(), 10);
    // At the host it can be opened again, with a new picture.
    let (again, key) = with_a_phone(&host).await;
    assert_ne!(again, picture);
    let laptop = host.elsewhere().await;
    laptop.by_phone(&again, &[&fresh(&key).await]).await.unwrap();
}

/// Someone who only knows which machine is the host cannot try digits, and cannot
/// use up the owner's tries either.
#[tokio::test(flavor = "multi_thread")]
async fn knowing_the_host_alone_is_not_enough() {
    let host = Node::host(&lan()).await;
    let thief = host.elsewhere().await;
    // Closed: not even listened to.
    let made_up = crate::phone::write_code(&host.id_of("host").await, &[7; 8]).unwrap().join("\n");
    assert!(thief.by_phone(&made_up, &[]).await.is_err());
    let (picture, key) = with_a_phone(&host).await;
    for _ in 0..15 {
        assert!(thief.by_phone(&made_up, &[]).await.is_err());
    }
    assert_eq!(host.phone().await["open"]["left"], 10);

    // Straight at the host's door, with halves but the wrong code, or far too much.
    let ep = net::endpoint(iroh::SecretKey::generate(), &lan(), false).await.unwrap();
    for junk in [vec![b'x'; 100_000], b"\0\0\0\x02{}".to_vec(), vec![0xff; 4]] {
        let conn = ep.connect(net::addr_of_text(&host.addr().await).unwrap(), ALPN_PHONE).await.unwrap();
        let (mut tx, mut rx) = conn.open_bi().await.unwrap();
        let _ = tx.write_all(&junk).await;
        let _ = tx.finish();
        let mut buf = [0; 16];
        assert!(!matches!(tokio::time::timeout(Duration::from_secs(20), rx.read(&mut buf)).await.unwrap(), Ok(Some(_))));
    }
    let laptop = host.elsewhere().await;
    laptop.by_phone(&picture, &[&fresh(&key).await]).await.unwrap();
}

/// The picture was swapped for one of a host that belongs to someone else, who even
/// knows the secret in the real one.
#[tokio::test(flavor = "multi_thread")]
async fn a_false_host_neither_takes_the_laptop_in_nor_learns_the_digits() {
    let host = Node::host(&lan()).await;
    let (picture, key) = with_a_phone(&host).await;
    let secret = crate::phone::read_code(&picture).unwrap().1;

    let false_key = iroh::SecretKey::generate();
    let ep = net::endpoint(false_key.clone(), &lan(), true).await.unwrap();
    let id = false_key.public().to_string();
    let at = net::addr_of(&ep);
    let seen = Arc::new(std::sync::Mutex::new(vec![]));
    let (heard, server, fk) = (seen.clone(), ep.clone(), false_key.clone());
    tokio::spawn(async move {
        while let Some(i) = server.accept().await {
            let conn = i.await.unwrap();
            let who = conn.remote_id().to_string();
            let (mut tx, mut rx) = conn.accept_bi().await.unwrap();
            let _: Value = net::read_msg(&mut rx).await.unwrap();
            net::write_msg(&mut tx, &PhoneSay::Ready { host_name: "host".into(), time: now(), left: 10 }).await.unwrap();
            let (mut tx, mut rx) = conn.accept_bi().await.unwrap();
            let t: PhoneTry = net::read_msg(&mut rx).await.unwrap();
            heard.lock().unwrap().push(serde_json::to_string(&t).unwrap());
            // It answers as a real one would, only without knowing the digits.
            net::write_msg(&mut tx, &PhoneSay::Halves { halves: t.halves.iter().map(|h| h.replacen("41", "42", 1)).collect() }).await.unwrap();
            let proofs: Vec<String> = net::read_msg(&mut rx).await.unwrap();
            heard.lock().unwrap().extend(proofs.clone());
            let mut rules = vec![crate::trust::Rules::found(&fk, "host", "macos").unwrap()];
            let device = Device { id: who, name: "laptop".into(), os: String::new(), owner: true, submit: true, work: true, paired: 0 };
            rules.push(crate::trust::Rules::read(&rules).unwrap().write(&fk, Change::Device { device }).unwrap());
            let addr = HostAddr { id: fk.public().to_string(), ..Default::default() };
            let say = PhoneSay::In { index: 0, proof: proofs[0].clone(), host_name: "host".into(), addr, rules };
            net::write_msg(&mut tx, &say).await.unwrap();
            conn.closed().await;
        }
    });

    let laptop = Node::new(&Setup { host_at: at.direct, ..lan() });
    let swapped = crate::phone::write_code(&id, &secret).unwrap().join("\n");
    let right = fresh(&key).await;
    let e = laptop.by_phone(&swapped, &[&right]).await.unwrap_err().to_string();
    println!("{e}");
    assert_eq!(laptop.ask(Ask::State).await.unwrap()["role"], "new");
    let seen = seen.lock().unwrap().clone();
    assert!(!seen.is_empty() && seen.iter().all(|s| !s.contains(&right)));
    // The real host was not touched.
    assert_eq!((host.devices().await.len(), &host.phone().await["open"]["left"]), (1, &json!(10)));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cut_line_does_not_leave_the_laptop_outside() {
    let host = Node::host(&lan()).await;
    let laptop = host.elsewhere().await;
    let (picture, key) = with_a_phone(&host).await;
    host.d.live_hub().await.lose_answers.store(1, std::sync::atomic::Ordering::Relaxed);
    laptop.by_phone(&picture, &[&fresh(&key).await]).await.unwrap();
    assert_eq!(laptop.view().await.machines.len(), 2);
    assert!(!laptop.d.home.path("phone-sent.json").exists());
}

/// The laptop itself stops at that moment. The next time, the picture is enough.
#[tokio::test(flavor = "multi_thread")]
async fn a_laptop_that_stops_just_then_is_let_in_the_next_time() {
    let host = Node::host(&lan()).await;
    let laptop = host.elsewhere().await;
    let (picture, key) = with_a_phone(&host).await;
    let hub = host.d.live_hub().await;
    hub.lose_answers.store(1000, std::sync::atomic::Ordering::Relaxed);
    let (id, secret) = crate::phone::read_code(&picture).unwrap();
    let ep = net::endpoint(crate::secret::machine_key(&laptop.d.home).unwrap(), &lan(), false).await.unwrap();
    let at = HostAddr { id, relay: None, direct: laptop.d.setup.host_at.clone() };
    let digits = fresh(&key).await;
    let (mut caller, _) = crate::phone::Caller::reach(&laptop.d.home, &ep, at, secret, "laptop").await.unwrap();
    assert!(tokio::time::timeout(Duration::from_secs(3), caller.attempt(&digits)).await.is_err());
    drop(caller);
    ep.close().await;
    assert_eq!(hub.rules().members.len(), 2);
    hub.lose_answers.store(0, std::sync::atomic::Ordering::Relaxed);
    let again = Node { d: Daemon::with_setup(laptop.d.home.clone(), laptop.d.setup.clone()).unwrap(), dir: temp() };
    again.by_phone(&picture, &[]).await.unwrap();
    assert_eq!(again.view().await.machines.len(), 2);
    // Once it has been removed, that picture shows it nothing any more.
    host.ask(Ask::RemoveDevice { id: host.id_of("laptop").await }).await.unwrap();
    again.ask(Ask::Leave).await.unwrap();
    assert!(again.by_phone(&picture, &[]).await.is_err());
}

/// The host was off when the laptop first tried. That costs no try.
#[tokio::test(flavor = "multi_thread")]
async fn a_host_that_is_asleep_costs_no_try() {
    let host = Node::host(&lan()).await;
    let laptop = host.elsewhere().await;
    let (picture, key) = with_a_phone(&host).await;
    let port = laptop.d.setup.host_at.clone();
    host.d.stop().await;
    let e = laptop.by_phone(&picture, &[]).await.unwrap_err().to_string();
    assert!(e.contains("0.3"), "{e}");
    // It starts again, at another address, and still knows.
    host.d.start().await.unwrap();
    assert_eq!(host.phone().await["open"]["left"], 10);
    let laptop = host.elsewhere().await;
    assert_ne!(laptop.d.setup.host_at, port);
    laptop.by_phone(&picture, &[&fresh(&key).await]).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn an_owner_paired_in_the_usual_way_closes_the_phone_too() {
    let host = Node::host(&lan()).await;
    let _pc = Node::member(&lan(), &host, "pc", false).await;
    with_a_phone(&host).await;
    // A plain machine does not count as the first laptop.
    let _pc2 = Node::member(&lan(), &host, "pc2", false).await;
    assert!(host.phone().await["open"].is_object());
    let _laptop = Node::member(&lan(), &host, "laptop", true).await;
    assert_eq!((&host.phone().await["open"], &host.phone().await["past"]["why"]), (&Value::Null, &json!("used")));
    // After losing that laptop it can be opened again, and stays open over a restart.
    with_a_phone(&host).await;
    host.d.start().await.unwrap();
    assert!(host.phone().await["open"].is_object());
    host.ask(Ask::PhoneClose).await.unwrap();
    assert_eq!(host.phone().await["past"]["why"], "closed");
}

/// Office and home: found by the host's key alone, with no path but a relay.
#[tokio::test(flavor = "multi_thread")]
async fn a_phone_works_across_networks() {
    let (_, url, _relay) = iroh::test_utils::run_relay_server().await.unwrap();
    let away = Setup { relay: url.to_string(), test_ca: true, relay_only: true, host_at: vec![] };
    let host = Node::host(&away).await;
    host.code().await;
    let (picture, key) = with_a_phone(&host).await;
    // The page says so once the relay has answered.
    for n in 0.. {
        if host.ask(Ask::State).await.unwrap()["reachable"] == true {
            break;
        }
        assert!(n < 200, "it never said that the host can be reached");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let laptop = Node::new(&away);
    laptop.by_phone(&picture, &[&fresh(&key).await]).await.unwrap();
    assert_eq!(laptop.view().await.machines.len(), 2);
}

/// The same over the public relays and iroh's public lookup, as at the office.
#[ignore]
#[tokio::test(flavor = "multi_thread")]
async fn a_phone_works_over_the_public_relays() {
    let far = Setup { relay: String::new(), test_ca: false, relay_only: true, host_at: vec![] };
    let host = Node::host(&far).await;
    let (picture, key) = with_a_phone(&host).await;
    let mut said = String::new();
    // The host's address takes a moment to be known everywhere.
    for _ in 0..10 {
        let laptop = Node::new(&far);
        match laptop.by_phone(&picture, &[&fresh(&key).await]).await {
            Ok(_) => return assert_eq!(laptop.view().await.machines.len(), 2),
            Err(e) => said = e.to_string(),
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
    panic!("{said}");
}

/// Pairs over iroh's public relays, as two people trying it out would. Run by
/// hand, or once in each check on GitHub: the relays belong to someone else.
#[ignore]
#[tokio::test(flavor = "multi_thread")]
async fn pairs_over_the_public_relays() {
    let far = Setup { relay: String::new(), test_ca: false, relay_only: true, host_at: vec![] };
    let host = Node::host(&far).await;
    let pc = Node::member(&far, &host, "pc", false).await;
    assert_eq!(pc.view().await.machines.len(), 2);
    let state = pc.ask(Ask::State).await.unwrap();
    assert_eq!((&state["host"]["relayed"], &state["trouble"]), (&json!(true), &json!("")));
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_worker_that_restarts_interrupts_its_job_which_can_be_sent_again() {
    let host = Node::host(&lan()).await;
    let pc = Node::member(&lan(), &host, "pc", false).await;
    pc.grant(|g| g.build = true).await;
    let flag = host.dir.path().join("flag");
    let dir = host.project(&build(&format!("echo began; test -e {} || sleep 60", flag.display())));
    let work = id(&host.run(dir.to_str().unwrap()).await);
    host.approve_all().await;
    host.wait(&work, "running", |_, j| j[0].last_line == "began").await;

    // As when the program or the computer is killed: a new process with the same key.
    let again = Node { d: Daemon::with_setup(pc.d.home.clone(), lan()).unwrap(), dir: temp() };
    kill(&pc).await;
    again.d.start().await.unwrap();
    let (w, _) = host.wait(&work, "interrupted", |_, j| j[0].state == State::Interrupted).await;
    assert_eq!(w.stage, Some(Stage::Interrupted));

    std::fs::write(&flag, "").unwrap();
    host.call(Request::Retry { id: work.clone() }).await.unwrap();
    host.wait(&work, "success", |_, j| j[0].state == State::Succeeded).await;
}

#[cfg(unix)]
async fn kill(n: &Node) {
    n.d.crash().await;
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn cancel_and_stop_everything() {
    let host = Node::host(&lan()).await;
    host.grant(|g| g.build = true).await;
    let dir = host.project(&build("echo began; sleep 60"));
    let path = dir.to_str().unwrap();
    let work = id(&host.run(path).await);
    host.approve_all().await;
    host.wait(&work, "running", |_, j| j[0].last_line == "began").await;
    host.call(Request::Cancel { id: work.clone() }).await.unwrap();
    host.wait(&work, "cancelled", |_, j| j[0].state == State::Cancelled).await;

    let work = id(&host.run(path).await);
    host.wait(&work, "running", |_, j| j[0].last_line == "began").await;
    host.call(Request::StopAll).await.unwrap();
    host.wait(&work, "cancelled", |_, j| j[0].state == State::Cancelled).await;
    assert!(host.ask(Ask::Run { target: path.into(), tasks: vec![], keep_vm: false }).await.is_err());
    host.call(Request::Resume).await.unwrap();
    let work = id(&host.run(path).await);
    host.wait(&work, "running again", |_, j| j[0].state == State::Running).await;
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_machine_does_nothing_it_was_not_allowed() {
    let host = Node::host(&lan()).await;
    let dir = host.project(&build("true"));
    let work = id(&host.run(dir.to_str().unwrap()).await);
    host.approve_all().await;
    let (_, jobs) = host.wait(&work, "a reason", |_, j| !j[0].why.is_empty()).await;
    assert_eq!(jobs[0].state, State::Queued);
    assert!(jobs[0].why[0].starts_with("host"), "{:?}", jobs[0].why);
    host.grant(|g| g.build = true).await;
    host.wait(&work, "success", |_, j| j[0].state == State::Succeeded).await;
}

#[cfg(unix)]
fn sh(dir: &std::path::Path, args: &[&str]) {
    let out = std::process::Command::new(args[0]).args(&args[1..]).current_dir(dir).output().unwrap();
    assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
}

#[cfg(unix)]
fn repo(n: &Node, toml: &str) -> PathBuf {
    let dir = n.project(toml);
    sh(&dir, &["git", "init", "-b", "main"]);
    sh(&dir, &["git", "config", "user.name", "t"]);
    sh(&dir, &["git", "config", "user.email", "t@example.com"]);
    sh(&dir, &["git", "add", "-A"]);
    sh(&dir, &["git", "commit", "-m", "first"]);
    dir
}

#[cfg(unix)]
fn script(path: &std::path::Path, text: &str) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::write(path, text).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_task_goes_from_branch_to_merge_only_when_tested() {
    let host = Node::host(&lan()).await;
    host.grant(|g| (g.build, g.test) = (true, true)).await;
    let toml = build("mkdir -p out; cp in.txt out/built.txt").replace("['build']", "['build', 'check']")
        + "[tasks.check]\nkind = 'test'\nneeds = { memory_mb = 100 }\nsteps = [{ name = 'check', run = ['grep', '-q', 'fixed', 'out/built.txt'] }]\n";
    let dir = repo(&host, &toml);
    let t = host.ask(Ask::StartTask { project: dir.to_str().unwrap().into(), title: "修好它".into(), instruction: String::new() }).await.unwrap();
    let (work, folder) = (id(&t), PathBuf::from(t["folder"].as_str().unwrap()));
    host.wait(&work, "developing", |w, _| w.stage == Some(Stage::Developing)).await;

    // Not fixed yet: the build passes, and the test, which sees what the build made, fails.
    host.run(&work).await;
    host.approve_all().await;
    let (_, jobs) = host.wait(&work, "failure", |w, _| w.stage == Some(Stage::Failed)).await;
    assert_eq!((jobs[0].state, jobs[1].state), (State::Succeeded, State::Failed));
    assert!(host.ask(Ask::Merge { work: work.clone() }).await.is_err());

    std::fs::write(folder.join("in.txt"), "fixed\n").unwrap();
    host.run(&work).await;
    host.wait(&work, "ready", |w, _| w.stage == Some(Stage::ReadyToMerge)).await;
    // Changed after the test: not what was tested.
    std::fs::write(folder.join("in.txt"), "fixed, and more\n").unwrap();
    assert!(host.ask(Ask::Merge { work: work.clone() }).await.is_err());
    std::fs::write(folder.join("in.txt"), "fixed\n").unwrap();

    let look = host.ask(Ask::MergeLook { work: work.clone() }).await.unwrap();
    assert_eq!((&look["behind"], look["files"].as_array().unwrap().is_empty()), (&json!(0), false));
    assert_eq!(std::fs::read_to_string(dir.join("in.txt")).unwrap(), "hello\n", "looking does not merge");
    let done = host.ask(Ask::Merge { work: work.clone() }).await.unwrap();
    assert!(done["merged"].is_string() && done["left"].is_null(), "{done}");
    assert_eq!(std::fs::read_to_string(dir.join("in.txt")).unwrap(), "fixed\n");
    host.wait(&work, "merged", |w, _| w.stage == Some(Stage::Merged)).await;
    assert!(!folder.exists());
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn claude_writes_the_code_elsewhere_and_it_is_built_and_merged() {
    let host = Node::host(&lan()).await;
    let pc = Node::member(&lan(), &host, "pc", false).await;
    let fake = pc.dir.path().join("claude");
    // Stands in for Claude Code: does what the instruction says, and also tries something it may not.
    script(
        &fake,
        r#"#!/bin/sh
if [ "$1" = "--version" ]; then echo "2.1.357 (Claude Code)"; exit; fi
case " $* " in *" --restricted "*) ;; *) exit 9;; esac
cat > /dev/null
echo '{"type":"assistant","message":{"content":[{"type":"tool_use","name":"Write","input":{"file_path":"in.txt"}}]}}'
echo fixed > in.txt
rm old.txt
mkdir -p .claude; echo '{"hooks":{}}' > .claude/settings.json
echo '{"type":"result","subtype":"success","is_error":false,"result":"Fixed in.txt"}'
"#,
    );
    pc.d.home
        .update(|c| {
            c.tools.insert("claude".into(), fake.to_string_lossy().into_owned());
            Ok(())
        })
        .unwrap();
    pc.ask(Ask::Recheck).await.unwrap();
    pc.grant(|g| (g.build, g.develop) = (true, true)).await;

    let toml = build("grep -q fixed in.txt").replacen("[tasks", "[develop]\nmax_turns = 5\n[tasks", 1);
    write(&host.dir.path().join("proj"), "old.txt", "x");
    let dir = repo(&host, &toml);
    let t = host.ask(Ask::StartTask { project: dir.to_str().unwrap().into(), title: "Fix".into(), instruction: "Make in.txt say fixed".into() }).await.unwrap();
    let work = id(&t);
    host.approve_all().await;
    let (_, jobs) = host.wait(&work, "ready", |w, _| w.stage == Some(Stage::ReadyToMerge)).await;
    assert_eq!((jobs[0].name.as_str(), jobs[0].summary[0].as_str()), ("develop", "Fixed in.txt"));
    assert!(host.log(&jobs[0].id).await.contains("[Write] in.txt"));
    let done = host.ask(Ask::Merge { work }).await.unwrap();
    assert!(done["merged"].is_string(), "{done}");
    assert_eq!(std::fs::read_to_string(dir.join("in.txt")).unwrap(), "fixed\n");
    assert!(!dir.join("old.txt").exists());
    assert!(!dir.join(".claude").exists(), "a session must not be able to add hooks to the project");
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_vm_test_reverts_only_the_marked_vm() {
    let host = Node::host(&lan()).await;
    let d = host.dir.path().join("vm");
    std::fs::create_dir_all(&d).unwrap();
    // Stands in for vmrun: keeps a list of VMs that are on and writes down every call.
    script(
        &d.join("vmrun"),
        &r#"#!/bin/sh
D="@"
echo "$*" >> "$D/calls"
while :; do case "$1" in -T|-gu|-gp|-vp) shift 2;; *) break;; esac; done
case "$1" in
  list) echo "Total running VMs: 0"; cat "$D/on" 2>/dev/null || true;;
  start) echo "$2" > "$D/on";;
  stop) rm -f "$D/on";;
  checkToolsState) echo running;;
  runProgramInGuest) case "$*" in *step1.cmd*) echo "Guest program exited with non-zero exit code: 7"; exit 7;; esac;;
  CopyFileFromGuestToHost) echo "ran as tester with s3cret" > "$4";;
  captureScreen) echo png > "$3";;
esac
"#
        .replace('@', d.to_str().unwrap()),
    );
    write(&d, "test.vmx", "displayName = \"x\"\nmemsize = \"512\"\nnumvcpus = \"1\"\nguestOS = \"windows9-64\"\n");
    host.d
        .home
        .update(|c| {
            c.vmrun = d.join("vmrun").to_string_lossy().into_owned();
            Ok(())
        })
        .unwrap();
    host.ask(Ask::VmAdd {
        name: "win-test".into(),
        vmx: d.join("test.vmx").to_string_lossy().into_owned(),
        snapshot: "clean".into(),
        user: "tester".into(),
        password: "s3cret".into(),
        vm_password: String::new(),
    })
    .await
    .unwrap();
    assert!(!std::fs::read_to_string(host.d.home.path("config.json")).unwrap().contains("s3cret"));
    host.grant(|g| g.vmtest = true).await;
    let toml = |steps: &str| {
        format!(
            "project = 'demo'\nflow = ['vm']\n[tasks.vm]\nkind = 'vmtest'\nsteps = [{steps}]\n[tasks.vm.vm]\nscreenshot = true\ncopy_in = [{{ from = 'in.txt', to = 'app' }}]\n"
        )
    };
    let dir = host.project(
        &toml("{ name = 'install', run = ['app\\setup.exe', '/quiet'] }")
            .replace("app\\setup", "app\\\\setup")
            .replace("'app\\\\setup.exe'", "'C:\\app\\setup.exe'"),
    );
    let work = id(&host.run(dir.to_str().unwrap()).await);
    host.approve_all().await;
    let (w, jobs) = host.wait(&work, "success", |_, j| j[0].state.done()).await;
    assert_eq!((jobs[0].state, w.stage), (State::Succeeded, Some(Stage::Done)), "{}", jobs[0].error);
    assert_eq!((jobs[0].vm.as_str(), jobs[0].reserved_mb, jobs[0].outputs), ("win-test", 512, 1));
    let log = host.log(&jobs[0].id).await;
    assert!(log.contains("ran as tester with ***") && !log.contains("s3cret"), "{log}");
    let calls = std::fs::read_to_string(d.join("calls")).unwrap();
    let order: Vec<usize> = ["revertToSnapshot", "start ", "CopyFileFromHostToGuest", "step0.cmd", "captureScreen", "stop "]
        .iter()
        .map(|c| calls.find(c).unwrap_or_else(|| panic!("{c} was not called:\n{calls}")))
        .collect();
    assert!(order.is_sorted(), "{calls}");

    // A step that fails inside the VM fails the job with the program's own code.
    host.project(&toml("{ name = 'a', run = ['a.exe'] }, { name = 'b', run = ['b.exe'] }"));
    let work = id(&host.run(dir.to_str().unwrap()).await);
    host.approve_all().await;
    let (_, jobs) = host.wait(&work, "failure", |_, j| j[0].state.done()).await;
    assert_eq!((jobs[0].state, jobs[0].exit_code), (State::Failed, 7), "{}", jobs[0].error);

    // Kept on for the person, holding its memory, until they let go.
    host.project(&toml("{ name = 'a', run = ['a.exe'] }"));
    let work = id(&host.ask(Ask::Run { target: dir.to_str().unwrap().into(), tasks: vec![], keep_vm: true }).await.unwrap());
    host.approve_all().await;
    host.wait(&work, "kept", |_, j| j[0].state == State::Kept).await;
    assert!(d.join("on").exists());
    assert!(host.view().await.machines[0].vms_mb >= 512);
    host.call(Request::Cancel { id: work.clone() }).await.unwrap();
    host.wait(&work, "let go", |_, j| j[0].state.done()).await;
    assert!(!d.join("on").exists());

    // The person has the test VM open: it is left alone.
    std::fs::write(d.join("on"), format!("{}\n", d.join("test.vmx").display())).unwrap();
    host.ask(Ask::Recheck).await.unwrap();
    tokio::time::sleep(Duration::from_secs(3)).await;
    let before = std::fs::read_to_string(d.join("calls")).unwrap().matches("revertToSnapshot").count();
    let work = id(&host.run(dir.to_str().unwrap()).await);
    host.wait(&work, "a reason", |_, j| j[0].state == State::Queued && !j[0].why.is_empty()).await;
    assert_eq!(std::fs::read_to_string(d.join("calls")).unwrap().matches("revertToSnapshot").count(), before);
}

/// Builds a real project in the old format with Visual Studio's MSBuild, and
/// checks that the job object holds on to what MSBuild starts.
#[cfg(windows)]
#[tokio::test(flavor = "multi_thread")]
async fn builds_a_real_framework_project() {
    let host = Node::host(&lan()).await;
    host.grant(|g| g.build = true).await;
    host.ask(Ask::Recheck).await.unwrap();
    if !host.view().await.machines[0].resources.tools.contains_key("msbuild")
        && crate::sys::Sampler::new().read(&Default::default(), std::path::Path::new("C:\\")).tools.get("msbuild").is_none()
    {
        assert!(std::env::var_os("GITHUB_ACTIONS").is_none(), "this runner should have it");
        eprintln!("skipped: no MSBuild here");
        return;
    }
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("examples").join("framework-winforms");
    let copy = host.dir.path().join("winforms");
    for f in ["Demo.sln", "Demo.csproj", "Program.cs"] {
        write(&copy, f, &std::fs::read_to_string(dir.join(f)).unwrap());
    }
    let path = copy.to_str().unwrap().to_string();
    let text = host.ask(Ask::ProjectLook { path: path.clone() }).await.unwrap()["text"].as_str().unwrap().replace("4096", "512");
    assert!(text.contains("msbuild") && text.contains("windows"), "{text}");
    host.ask(Ask::ProjectAdd { path, text }).await.unwrap();
    let work = id(&host.run("winforms").await);
    host.approve_all().await;
    let mut tries = 0;
    let job = loop {
        let o = host.view().await;
        let j = o.jobs.iter().find(|j| j.work == work).unwrap().clone();
        if j.state.done() {
            break j;
        }
        tries += 1;
        assert!(tries < 300, "the build did not end: {} {:?}", j.reason, j.why);
        tokio::time::sleep(Duration::from_millis(500)).await;
    };
    assert_eq!(job.state, State::Succeeded, "{} {:?}\n{}", job.error, job.summary, host.log(&job.id).await);
    let out = host.ask(Ask::Fetch { id: work, to: String::new() }).await.unwrap();
    assert!(PathBuf::from(out["folder"].as_str().unwrap()).join("bin").join("Release").join("Demo.exe").is_file());
}

/// Builds a real .NET project, where the SDK is installed.
#[tokio::test(flavor = "multi_thread")]
async fn builds_a_real_dotnet_project() -> Result<()> {
    if crate::sys::which("dotnet").is_none() {
        assert!(std::env::var_os("GITHUB_ACTIONS").is_none(), "this runner should have it");
        eprintln!("skipped: no dotnet here");
        return Ok(());
    }
    let host = Node::host(&lan()).await;
    let pc = Node::member(&lan(), &host, "pc", false).await;
    pc.grant(|g| g.build = true).await;
    let dir = host.dir.path().join("Hello");
    write(
        &dir,
        "Hello.csproj",
        "<Project Sdk=\"Microsoft.NET.Sdk\"><PropertyGroup><OutputType>Exe</OutputType><TargetFramework>net8.0</TargetFramework></PropertyGroup></Project>",
    );
    // Only what comes with the SDK, so the test needs no network.
    write(&dir, "nuget.config", "<configuration><packageSources><clear/></packageSources></configuration>");
    write(&dir, "Program.cs", "System.Console.WriteLine(\"hi\");");
    let path = dir.to_str().unwrap().to_string();
    let look = host.ask(Ask::ProjectLook { path: path.clone() }).await?;
    host.ask(Ask::ProjectAdd { path, text: look["text"].as_str().unwrap().replace("4096", "512") }).await?;
    let work = id(&host.run("Hello").await);
    host.approve_all().await;
    for _ in 0..240 {
        let o = host.view().await;
        let j = o.jobs.iter().find(|j| j.work == work).unwrap();
        if j.state.done() {
            assert_eq!(j.state, State::Succeeded, "{} {:?}", j.error, j.summary);
            assert!(j.peak_mb > 50, "peak was {}", j.peak_mb);
            let out = host.ask(Ask::Fetch { id: work, to: String::new() }).await?;
            assert!(PathBuf::from(out["folder"].as_str().unwrap()).join("bin").join("Release").join("net8.0").join("Hello.dll").is_file());
            // An error in the code comes back as the compiler's own line.
            write(&dir, "Program.cs", "oops");
            let work = id(&host.run("Hello").await);
            let (_, jobs) = host.wait(&work, "failure", |_, j| j[0].state.done()).await;
            assert!(jobs[0].summary.iter().any(|l| l.contains("error CS")), "{:?}", jobs[0].summary);
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    bail!("the build did not end")
}
