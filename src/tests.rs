//! Whole machines talking to each other over the real network code. Each `Node`
//! is one computer with its own key, settings and folder.
//!
//! Most of these run shell scripts as their jobs, so they are for Mac and Linux.
#![cfg_attr(windows, allow(unused_imports, dead_code))]

use crate::config::Home;
use crate::daemon::{Ask, Daemon};
use crate::net::{self, Code, Link, Setup};
use crate::proto::*;
use crate::release;
use crate::testutil::{Page, Temp, temp, write};
use anyhow::{Result, bail};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

struct Node {
    dir: Temp,
    d: Arc<Daemon>,
}

fn lan() -> Setup {
    Setup { relay: "off".into(), port: 0, test_ca: true, relay_only: false, host_at: vec![], near: 0 }
}

impl Node {
    fn new(setup: &Setup) -> Node {
        let dir = temp();
        let home = Home::at(dir.path().join("home")).unwrap();
        Node { d: Daemon::with_setup(home, setup.clone()).unwrap(), dir }
    }
    async fn host(setup: &Setup) -> Node {
        let n = Node::new(setup);
        n.ask(Ask::SetupHost { name: "host".into(), relay: String::new(), remote: false }).await.unwrap();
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
            // With nine digits the slow hash comes first, and on a busy machine that alone
            // can take longer than all the rest.
            let start = std::time::Instant::now();
            while start.elapsed() < Duration::from_secs(60) {
                let pending = by.ask(Ask::PairPending).await?["pending"].clone();
                let here = self.ask(Ask::State).await?["joining"]["check"].clone();
                if let (Some(p), true) = (pending.get(0), here.is_string()) {
                    assert_eq!(p["check"], here, "both screens must show the same number");
                    self.ask(Ask::JoinConfirm { yes: true }).await?;
                    return by
                        .ask(Ask::PairAnswer { id: p["id"].as_str().unwrap().into(), yes, owner, check: p["check"].as_str().unwrap().into() })
                        .await
                        .map(drop);
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            bail!("nobody asked to join")
        };
        let join = self.ask(Ask::Join { code: code.into(), name: name.into(), relay: String::new(), remote: false });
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
    assert!(net::join(&stranger, &fake, &[], "x", |_| panic!("there is no number to show")).await.is_err());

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
    // The host itself always stays, and so does the last control computer.
    let me = host.id_of("host").await;
    assert!(host.ask(Ask::RemoveDevice { id: me.clone() }).await.is_err());
    assert!(host.ask(Ask::Device { id: me, owner: false, submit: true, work: false }).await.is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn only_owner_devices_may_let_others_in_or_approve() {
    let host = Node::host(&lan()).await;
    let laptop = Node::member(&lan(), &host, "laptop", true).await;
    let plain = Node::member(&lan(), &host, "plain", false).await;
    for req in [Request::Approvals, Request::StopAll, Request::Resume, Request::Audit { last: 1 }] {
        let e = plain.d.live_link().await.call(&req).await.unwrap_err().to_string();
        assert!(e.contains("control computer") || e.contains("指揮電腦"), "{e}");
    }
    let me = plain.id_of("plain").await;
    for ask in [
        Ask::PairOpen,
        Ask::Approvals,
        Ask::Approve { key: "x".into() },
        Ask::RemoveDevice { id: plain.id_of("laptop").await },
        Ask::Device { id: me.clone(), owner: true, submit: true, work: false },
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
    laptop.ask(Ask::Device { id: me, owner: false, submit: true, work: false }).await.unwrap();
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
    laptop.ask(Ask::Device { id: host.id_of("host").await, owner: false, submit: false, work: false }).await.unwrap();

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
    pc.d.live_worker().await.take(Assignment { id: path.clone(), order: real, index: 0, vm: String::new(), gpu: String::new(), keep: false });
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(victim.join("mine.txt").exists() && pc.d.live_worker().await.turned_down(&path).is_none());
}

/// Two jobs want a card, and the machine has one, so the second waits for the first.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_job_has_a_graphics_card_to_itself() {
    let host = Node::host(&lan()).await;
    let pc = Node::member(&lan(), &host, "pc", false).await;
    let toml = build("echo card=$CUDA_VISIBLE_DEVICES; mkdir -p out; while [ ! -e \"$GO\" ]; do sleep 0.1; done")
        .replace("memory_mb = 100", "memory_mb = 100, gpu_mb = 4000")
        .replace("run = [", &format!("env = {{ GO = '{}' }}, run = [", pc.dir.path().join("go").display()));
    let dir = host.project(&toml);
    // A stand-in for NVIDIA's program, which finds nothing yet.
    let smi = pc.dir.path().join("nvidia-smi");
    script(&smi, "#!/bin/sh\nexit 1\n");
    pc.d.home
        .update(|c| {
            c.tools.insert("nvidia-smi".into(), smi.to_string_lossy().into_owned());
            Ok(())
        })
        .unwrap();
    pc.grant(|g| g.build = true).await;
    pc.ask(Ask::Recheck).await.unwrap();
    let first = id(&host.run(dir.to_str().unwrap()).await);
    host.approve_all().await;
    let why = |part: String| move |_: &Work, j: &[Job]| j[0].state == State::Queued && j[0].why.iter().any(|w| w.contains(&part));
    host.wait(&first, "the reason", why("NVIDIA".into())).await;

    script(&smi, "#!/bin/sh\necho 'GPU-aa, 8192, 100, 0, Card A'\n");
    pc.ask(Ask::Recheck).await.unwrap();
    let (_, jobs) = host.wait(&first, "the first to run", |_, j| j[0].last_line.starts_with("card=")).await;
    assert_eq!((jobs[0].gpu.as_str(), jobs[0].last_line.as_str()), ("GPU-aa", "card=GPU-aa"));
    let second = id(&host.run(dir.to_str().unwrap()).await);
    host.wait(&second, "the second to queue", why(crate::t!("正在做別的工作", "taken by another job"))).await;
    write(pc.dir.path(), "go", "");
    for w in [&first, &second] {
        host.wait(w, "both to be done", |_, j| j[0].state == State::Succeeded).await;
    }

    // Not when the person at that machine keeps jobs off the card.
    pc.grant(|g| (g.build, g.gpu_percent) = (true, 0)).await;
    // The host hears of it a moment later. Until then, it is that machine that says no.
    for _ in 0..200 {
        if host.view().await.machines.iter().any(|m| m.name == "pc" && m.resources.grants.gpu_percent == 0) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let third = id(&host.run(dir.to_str().unwrap()).await);
    let (_, jobs) = host.wait(&third, "the last to queue", |_, j| !j[0].why.is_empty() || j[0].state == State::Succeeded).await;
    assert!(jobs[0].state == State::Queued && jobs[0].gpu.is_empty(), "{:?}", jobs[0].why);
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
    laptop.ask(Ask::Device { id: host.id_of("host").await, owner: false, submit: true, work: false }).await.unwrap();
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

/// It may work if the person wants that, but nobody goes on with what it made.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_host_that_works_without_approving_keeps_its_builds_to_itself() {
    let host = Node::host(&lan()).await;
    let laptop = Node::member(&lan(), &host, "laptop", true).await;
    let pc = Node::member(&lan(), &host, "pc", false).await;
    host.grant(|g| (g.build, g.test) = (true, true)).await;
    // Every machine has to have shown up, with a version that knows about this.
    for _ in 0..200 {
        if laptop.view().await.machines.iter().all(|m| m.online) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    laptop.ask(Ask::Device { id: host.id_of("host").await, owner: false, submit: true, work: true }).await.unwrap();
    let me = laptop.devices().await.into_iter().find(|d| d.name == "host").unwrap();
    assert!(!me.owner && !me.submit && me.work);

    let toml = build("mkdir -p out; cp in.txt out/a").replace("['build']", "['build', 'check']")
        + "[tasks.check]\nkind = 'test'\nneeds = { memory_mb = 100 }\nsteps = [{ name = 'check', run = ['sh', 'out/a'] }]\n";
    let dir = laptop.project(&toml);
    write(&dir, "in.txt", "true\n");
    let work = id(&laptop.run(dir.to_str().unwrap()).await);
    laptop.approve_all().await;
    let (_, jobs) = laptop.wait(&work, "success", |_, j| j.iter().all(|j| j.state == State::Succeeded)).await;
    assert!(jobs.iter().all(|j| j.machine_name == "host"));
    let out = laptop.ask(Ask::Fetch { id: work, to: String::new() }).await.unwrap();
    assert_eq!(out["by_host"], true, "the person hears whose word this is");

    // It does not begin what only another machine could finish.
    host.grant(|g| g.build = true).await;
    pc.grant(|g| g.test = true).await;
    tokio::time::sleep(Duration::from_secs(5)).await;
    let work = id(&laptop.run(dir.to_str().unwrap()).await);
    laptop.wait(&work, "a reason", |_, j| j[0].state == State::Queued && j[0].why.iter().any(|w| w.contains("後面的") || w.contains("after it"))).await;
    // One that can do all of it is given all of it.
    pc.grant(|g| (g.build, g.test) = (true, true)).await;
    let (_, done) = laptop.wait(&work, "success", |_, j| j.iter().all(|j| j.state == State::Succeeded)).await;
    assert!(done.iter().all(|j| j.machine_name == "pc"));

    // The host builds, the check fails, and by the next try it may do no more: the
    // build is done again elsewhere, as nobody may go on with the one from the host.
    host.grant(|g| (g.build, g.test) = (true, true)).await;
    pc.grant(|_| ()).await;
    tokio::time::sleep(Duration::from_secs(5)).await;
    write(&dir, "in.txt", "exit 3\n");
    let work = id(&laptop.run(dir.to_str().unwrap()).await);
    let (_, failed) = laptop.wait(&work, "a failure", |_, j| j[1].state == State::Failed).await;
    assert!(failed.iter().all(|j| j.machine_name == "host"));
    host.grant(|_| ()).await;
    pc.grant(|g| (g.build, g.test) = (true, true)).await;
    tokio::time::sleep(Duration::from_secs(5)).await;
    laptop.call(Request::Retry { id: work.clone() }).await.unwrap();
    laptop.wait(&work, "the pc to do it all", |_, j| j.iter().all(|j| j.machine_name == "pc") && j[1].state == State::Failed).await;

    // Someone in charge of the host sends the second step to the pc all the same.
    let job = host.d.home.path("jobs");
    for what in ["order", "source"] {
        std::fs::copy(job.join(format!("{}.{what}", jobs[1].id)), job.join(format!("evil.{what}"))).unwrap();
    }
    host.d.live_hub().await.hand_out_to(&jobs[1].id, "evil", &pc.id_of("pc").await);
    for _ in 0..200 {
        if let Some(e) = pc.d.live_worker().await.turned_down("evil") {
            assert!(e.contains("done by the host") || e.contains("前一步是主機做的"), "{e}");
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("it was not turned down");
}

/// A host stays awake by itself. Another machine does so only when that is chosen there.
#[tokio::test(flavor = "multi_thread")]
async fn a_worker_stays_awake_only_when_told_to() {
    let host = Node::host(&lan()).await;
    let pc = Node::member(&lan(), &host, "pc", false).await;
    let set = |on| Ask::Settings { lang: None, relay: None, keep_awake: None, awake_on_power: Some(on), work_dir: None, updates: None, remote: None, notify: None };
    assert_eq!((host.d.held_awake(), pc.d.held_awake()), (Some(false), None));
    assert_eq!(pc.ask(Ask::State).await.unwrap()["awake_on_power"], false);
    pc.ask(set(true)).await.unwrap();
    assert_eq!(pc.d.held_awake(), Some(true));
    assert_eq!(pc.ask(Ask::State).await.unwrap()["awake_on_power"], true);
    pc.ask(set(false)).await.unwrap();
    assert_eq!(pc.d.held_awake(), None);
    // At the host it changes nothing, and who has left is not kept awake any longer.
    host.ask(set(true)).await.unwrap();
    assert_eq!(host.d.held_awake(), Some(false));
    pc.ask(set(true)).await.unwrap();
    pc.ask(Ask::Leave).await.unwrap();
    assert_eq!(pc.d.held_awake(), None);
}

/// Every machine can be set up from one place, once it allows that itself.
#[tokio::test(flavor = "multi_thread")]
async fn a_control_computer_sets_up_the_others() {
    let host = Node::host(&lan()).await;
    let laptop = Node::member(&lan(), &host, "laptop", true).await;
    let pc = Node::member(&lan(), &host, "pc", false).await;
    let to = pc.id_of("pc").await;
    let set = |set: Set| Ask::SetMachine { id: to.clone(), set };
    let builds = || set(Set { build: Some(true), memory_percent: Some(55), ..Default::default() });
    let grants = || pc.d.home.load().unwrap().grants;
    // Nobody has allowed it there.
    assert!(laptop.ask(builds()).await.is_err());
    let allow = |on| Ask::Settings { lang: None, relay: None, keep_awake: None, awake_on_power: None, work_dir: None, updates: None, remote: Some(on), notify: None };
    pc.ask(allow(true)).await.unwrap();
    let mut sent = false;
    for _ in 0..100 {
        sent = laptop.ask(builds()).await.is_ok();
        if sent {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(sent);
    let arrived = async |by: &Node| {
        for _ in 0..200 {
            let s = by.ask(Ask::State).await.unwrap();
            if s["setting"] == json!({}) {
                return;
            }
            assert_eq!(s["setting"][&to]["error"], "", "{s}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("it did not arrive");
    };
    arrived(&laptop).await;
    assert_eq!(grants(), Grants { build: true, memory_percent: 55, ..Default::default() });
    let here = pc.ask(Ask::State).await.unwrap()["remote"].clone();
    assert!(here["by"] == "laptop" && here["on"] == true, "{here}");

    // The host may, for as long as it may approve. Two changes in a row both count.
    host.ask(set(Set { test: Some(true), ..Default::default() })).await.unwrap();
    host.ask(set(Set { build: Some(false), ..Default::default() })).await.unwrap();
    arrived(&host).await;
    assert_eq!(grants(), Grants { test: true, memory_percent: 55, ..Default::default() });
    // A machine that only works may not, nor see what was set.
    assert!(pc.ask(Ask::SetMachine { id: host.id_of("host").await, set: Set::default() }).await.is_err());
    assert!(pc.view().await.settings.is_empty() && !laptop.view().await.settings.is_empty());
    laptop.ask(Ask::Device { id: host.id_of("host").await, owner: false, submit: false, work: false }).await.unwrap();
    assert!(host.ask(builds()).await.is_err());
    // For itself, a machine needs nobody.
    pc.ask(set(Set { cpu_percent: Some(40), ..Default::default() })).await.unwrap();
    assert_eq!(grants().cpu_percent, 40);
    assert!(pc.ask(set(Set { cpu_percent: Some(5), ..Default::default() })).await.is_err());

    // Turned off again there: a note that is still on its way is not gone by.
    pc.ask(allow(false)).await.unwrap();
    let rules = laptop.d.trust.get().unwrap();
    let late = Settings { group: rules.group.clone(), to: to.clone(), seq: now() + 1000, at: now(), set: Set { develop: Some(true), ..Default::default() } };
    let key = crate::secret::machine_key(&laptop.d.home).unwrap();
    laptop.d.live_link().await.call(&Request::Set { note: Signed::new(&key, &late).unwrap() }).await.unwrap();
    for _ in 0..200 {
        let s = laptop.ask(Ask::State).await.unwrap();
        if s["setting"][&to]["over"] == true {
            assert_ne!(s["setting"][&to]["error"], "");
            assert!(!grants().develop);
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("nobody said that it was turned down");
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
            assert!(e.contains("approved to run here") || e.contains("核准的不是在這裡"), "{e}");
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("it was not turned down");
}

/// Work moves to another disk while a job runs: that one ends where it began.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn work_can_move_to_another_disk_without_losing_any() {
    let host = Node::host(&lan()).await;
    host.grant(|g| g.build = true).await;
    let dir = host.project(&build("mkdir -p out; pwd > out/where; echo began; sleep 3; cat in.txt >> out/where"));
    let first = id(&host.run(dir.to_str().unwrap()).await);
    host.approve_all().await;
    host.wait(&first, "running", |_, j| j[0].last_line == "began").await;
    let other = host.dir.path().join("other disk");
    std::fs::create_dir(&other).unwrap();
    let to = |d: &std::path::Path| host.d.home.update(|c| Ok(c.work_dir = d.to_string_lossy().into_owned())).unwrap();
    to(&other);
    let second = id(&host.run(dir.to_str().unwrap()).await);
    let mut said = vec![];
    for work in [first, second] {
        host.wait(&work, "success", |_, j| j[0].state == State::Succeeded).await;
        let out = host.ask(Ask::Fetch { id: work, to: String::new() }).await.unwrap();
        said.push(std::fs::read_to_string(PathBuf::from(out["folder"].as_str().unwrap()).join("out/where")).unwrap());
    }
    assert!(said.iter().all(|s| s.ends_with("hello\n")), "{said:?}");
    assert!(!said[0].contains("other disk") && said[1].contains("other disk"), "{said:?}");
    // Both cleaned up after themselves.
    for d in [&other, &host.d.home.path("work")] {
        assert_eq!(std::fs::read_dir(d.join("jobs")).unwrap().count(), 0);
    }
    // Unplugged: nothing is sent there, and the page says why.
    to(&host.dir.path().join("unplugged"));
    tokio::time::sleep(Duration::from_secs(5)).await;
    let work = id(&host.run(dir.to_str().unwrap()).await);
    host.wait(&work, "a reason", |_, j| j[0].why.iter().any(|w| w.contains("硬碟不見") || w.contains("disk for work is gone"))).await;
    to(&other);
    host.wait(&work, "success", |_, j| j[0].state == State::Succeeded).await;
}

/// Small things that could leave a person stuck.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn nothing_gets_stuck() {
    let host = Node::host(&lan()).await;
    // A page that is closed while joining does not block the next try.
    let n = Node::new(&lan());
    let code = host.code().await;
    let join = n.ask(Ask::Join { code, name: "pc".into(), relay: String::new(), remote: false });
    assert!(tokio::time::timeout(Duration::from_secs(2), join).await.is_err());
    // It is still there for a page that is opened again, and can be stopped.
    assert!(n.ask(Ask::State).await.unwrap()["joining"]["check"].is_string());
    n.ask(Ask::JoinConfirm { yes: false }).await.unwrap();
    while host.ask(Ask::PairPending).await.unwrap()["pending"] != json!([]) || !n.ask(Ask::State).await.unwrap()["joining"].is_null() {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let code = host.code().await;
    n.join(&host, &code, "pc", true, false).await.unwrap();

    // One machine cannot send so much that nobody can see the list any more.
    let huge = Resources { os_version: "x".repeat(10_000_000), ..Default::default() };
    let key = crate::secret::machine_key(&n.d.home).unwrap();
    let heard = Signed::new(&key, &Heard { group: String::new(), seq: 0, set: String::new(), version: String::new() }).unwrap();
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
    let (joined, _) = tokio::join!(n.ask(Ask::Join { code, name: "pc".into(), relay: String::new(), remote: false }), no);
    assert!(joined.is_err() && n.d.trust.get().is_err());
    assert_eq!(n.ask(Ask::State).await.unwrap()["role"], "new");
}

/// A free port, so that these tests do not hear each other or a masterbrain that
/// runs on this machine.
fn near() -> Setup {
    let port = std::net::UdpSocket::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    Setup { near: port, ..lan() }
}

impl Node {
    /// The first computer around here that is taking in a new one.
    async fn found(&self) -> Value {
        for _ in 0..200 {
            let v = self.ask(Ask::State).await.unwrap();
            if let Some(o) = v["near"].get(0) {
                return o.clone();
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("nothing was found")
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_computer_finds_the_others_by_itself() {
    let at = near();
    let host = Node::host(&at).await;
    let n = Node::new(&at);
    // Nobody pressed "Add a computer": nothing to see.
    n.ask(Ask::State).await.unwrap();
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(n.ask(Ask::State).await.unwrap()["near"], json!([]));

    host.code().await;
    let o = n.found().await;
    assert_eq!((&o["by"], &o["host"]), (&json!("host"), &json!("host")));
    let code = o["code"].as_str().unwrap().to_string();
    n.join(&host, &code, "pc", true, false).await.unwrap();
    assert_eq!(host.devices().await.len(), 2);
    // It was good for one. The others do not see it any more, and it has stopped looking.
    let state = host.ask(Ask::State).await.unwrap();
    assert_eq!(state["adding"], Value::Null);
    assert!(n.ask(Ask::State).await.unwrap()["near"].is_null());

    // A control computer that is not the host can do the same.
    let laptop = Node::member(&at, &host, "laptop", true).await;
    laptop.ask(Ask::PairOpen).await.unwrap();
    let m = Node::new(&at);
    let o = m.found().await;
    assert_eq!((&o["by"], &o["host"]), (&json!("laptop"), &json!("host")));
    m.join(&laptop, o["code"].as_str().unwrap(), "pc2", true, false).await.unwrap();
    assert_eq!(laptop.devices().await.len(), 4);
}

#[tokio::test(flavor = "multi_thread")]
async fn closing_a_code_ends_it_everywhere() {
    let at = near();
    let host = Node::host(&at).await;
    let code = host.code().await;
    let n = Node::new(&at);
    n.found().await;
    host.ask(Ask::PairClose).await.unwrap();
    assert_eq!(host.ask(Ask::State).await.unwrap()["adding"], Value::Null);
    tokio::time::sleep(Duration::from_secs(8)).await;
    assert_eq!(n.ask(Ask::State).await.unwrap()["near"], json!([]));
    // Whoever kept the code gets no number and no list. Nobody is asked.
    let join = n.ask(Ask::Join { code, name: "pc".into(), relay: String::new(), remote: false });
    assert!(tokio::time::timeout(Duration::from_secs(3), join).await.is_err());
    assert_eq!(host.ask(Ask::PairPending).await.unwrap()["pending"], json!([]));
    assert!(n.ask(Ask::State).await.unwrap()["joining"]["check"].is_null());
    // There is nothing to say yes to, and the next try takes the place of this one.
    assert!(n.ask(Ask::JoinConfirm { yes: true }).await.is_err());
    let code = host.code().await;
    n.join(&host, &code, "pc", true, false).await.unwrap();
}

/// Someone who comes and goes does not leave the person waiting for nothing.
#[tokio::test(flavor = "multi_thread")]
async fn whoever_connects_and_leaves_is_noticed() {
    let host = Node::host(&lan()).await;
    let code = host.code().await;
    let gate = Code::decode(&code).unwrap().gate();
    // Gone before the control computer looked: the code is still good.
    let guest = net::endpoint(iroh::SecretKey::generate(), &lan(), false).await.unwrap();
    let addr = Code::decode(&code).unwrap().host;
    let conn = guest.connect(net::addr_of_text(&addr).unwrap(), ALPN_PAIR).await.unwrap();
    let (mut tx, _rx) = conn.open_bi().await.unwrap();
    // Not with the hash of a value, so whether it is looked at does not matter here.
    let req = PairRequest { gate, name: "guest".into(), os: "linux".into(), commit: "00".repeat(32), version: String::new() };
    net::write_msg(&mut tx, &req).await.unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    conn.close(0u32.into(), b"");
    tokio::time::sleep(Duration::from_secs(2)).await;
    let state = host.ask(Ask::State).await.unwrap();
    assert!(!state["adding"].is_null() || state["left"] == "guest", "{state}");

    // Stops after it has shown a number: the person is told, and can start again.
    let code = host.code().await;
    assert!(host.ask(Ask::State).await.unwrap()["left"].is_null());
    let n = Node::new(&lan());
    let stop = async {
        while host.ask(Ask::PairPending).await.unwrap()["pending"] == json!([]) {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        // Even after a yes there is a way out.
        n.ask(Ask::JoinConfirm { yes: true }).await.unwrap();
        assert_eq!(n.ask(Ask::State).await.unwrap()["joining"]["confirmed"], true);
        n.ask(Ask::JoinConfirm { yes: false }).await.unwrap();
    };
    let (joined, ()) = tokio::join!(n.ask(Ask::Join { code, name: "pc".into(), relay: String::new(), remote: false }), stop);
    assert!(joined.is_err());
    for _ in 0..100 {
        let s = host.ask(Ask::State).await.unwrap();
        if s["left"] == "pc" {
            assert_eq!(s["pending"], json!([]));
            let code = host.code().await;
            n.join(&host, &code, "pc", true, false).await.unwrap();
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("nobody was told");
}

/// Pressing the wrong number, as someone does who did not look, lets nobody in.
#[tokio::test(flavor = "multi_thread")]
async fn the_number_has_to_be_picked_and_there_is_one_try() {
    let host = Node::host(&lan()).await;
    let code = host.code().await;
    let n = Node::new(&lan());
    let pick = async {
        for _ in 0..200 {
            let p = host.ask(Ask::PairPending).await.unwrap()["pending"][0].clone();
            if p.is_object() {
                let all: Vec<&str> = p["choices"].as_array().unwrap().iter().map(|c| c.as_str().unwrap()).collect();
                assert_eq!(all.len(), 3);
                assert_eq!(all.iter().filter(|c| **c == p["check"]).count(), 1);
                n.ask(Ask::JoinConfirm { yes: true }).await.unwrap();
                let id = p["id"].as_str().unwrap().to_string();
                let wrong = all.iter().find(|c| **c != p["check"]).unwrap().to_string();
                assert!(host.ask(Ask::PairAnswer { id: id.clone(), yes: true, owner: true, check: wrong }).await.is_err());
                let right = p["check"].as_str().unwrap().into();
                assert!(host.ask(Ask::PairAnswer { id, yes: true, owner: true, check: right }).await.is_err());
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("nobody asked to join")
    };
    let (joined, ()) = tokio::join!(n.ask(Ask::Join { code: code.clone(), name: "pc".into(), relay: String::new(), remote: false }), pick);
    assert!(joined.is_err());
    assert_eq!(host.devices().await.len(), 1);
}

/// Someone on the network who takes the code first is a different machine with a
/// different number, and one who answers in the host's place never gets a yes there.
#[tokio::test(flavor = "multi_thread")]
async fn a_stranger_who_overhears_the_code_shows_another_number() {
    let at = near();
    let host = Node::host(&at).await;
    host.code().await;
    let (n, thief) = (Node::new(&at), Node::new(&at));
    let code = n.found().await["code"].as_str().unwrap().to_string();
    let steal = thief.ask(Ask::Join { code: code.clone(), name: "pc".into(), relay: String::new(), remote: false });
    let look = async {
        let theirs = loop {
            let p = host.ask(Ask::PairPending).await.unwrap()["pending"][0].clone();
            if p.is_object() {
                break p;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        };
        // The real one comes too late, and there is no second number to confuse them with.
        let late = n.ask(Ask::Join { code: code.clone(), name: "pc".into(), relay: String::new(), remote: false }).await;
        assert!(late.is_err());
        assert_eq!(host.ask(Ask::PairPending).await.unwrap()["pending"].as_array().unwrap().len(), 1);
        host.ask(Ask::PairAnswer { id: theirs["id"].as_str().unwrap().into(), yes: false, owner: false, check: String::new() }).await.unwrap();
    };
    let (stolen, ()) = tokio::join!(steal, look);
    assert!(stolen.is_err());
    assert_eq!(host.devices().await.len(), 1);
}

/// Home and office, with nine digits to type. The relay is their own here, so its
/// address has to be given too.
#[tokio::test(flavor = "multi_thread")]
async fn a_short_number_works_from_another_network() {
    let (_, url, _relay) = iroh::test_utils::run_relay_server().await.unwrap();
    let away = Setup { relay: url.to_string(), port: 0, test_ca: true, relay_only: true, host_at: vec![], near: 0 };
    let host = Node::host(&away).await;
    host.code().await;
    let mut number = String::new();
    for _ in 0..200 {
        if let Some(n) = host.ask(Ask::State).await.unwrap()["adding"]["number"].as_str() {
            number = n.to_string();
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(number.len(), 11);
    let n = Node::new(&away);
    // One digit off finds nobody.
    let last = if number.ends_with('1') { "2" } else { "1" };
    let wrong = format!("{}{last}", &number[..10]);
    assert!(n.ask(Ask::Join { code: wrong, name: "pc".into(), relay: String::new(), remote: false }).await.is_err());
    n.join(&host, &number.replace(' ', ""), "pc", true, false).await.unwrap();
    assert_eq!(host.devices().await.len(), 2);
    assert_eq!(n.view().await.machines.len(), 2);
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
    host.ask(Ask::SetupHost { name: "host".into(), relay: String::new(), remote: false }).await.unwrap();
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

/// Sends a project the way an AI does, with a person at the client who gives this
/// answer to every question. Returns what the AI is told and what the person was shown.
async fn sent_by_ai(n: &Node, dir: &std::path::Path, answer: Value) -> (String, Vec<String>) {
    let home = n.d.home.clone();
    let path = dir.to_str().unwrap().to_string();
    home.update(|c| {
        c.projects.insert("demo".into(), path.clone());
        Ok(())
    })
    .unwrap();
    let (told, shown) = asked_by_ai(n, "run", json!({ "target": "demo" }), answer).await;
    (told.unwrap(), shown)
}

/// The same for any tool.
async fn asked_by_ai(n: &Node, tool: &str, args: Value, answer: Value) -> (Result<String>, Vec<String>) {
    let (out, mut said) = tokio::sync::mpsc::unbounded_channel::<String>();
    let client = Arc::new(crate::mcp::Client::new(out));
    client.hear(r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"capabilities":{"elicitation":{}}}}"#);
    let shown = Arc::new(std::sync::Mutex::new(vec![]));
    let person = tokio::spawn({
        let (client, shown) = (client.clone(), shown.clone());
        async move {
            while let Some(line) = said.recv().await {
                let v: Value = serde_json::from_str(&line).unwrap();
                assert_eq!(v["method"], "elicitation/create");
                // Nothing to fill in: only to accept or to decline.
                assert_eq!(v["params"]["requestedSchema"], json!({ "type": "object", "properties": {} }));
                shown.lock().unwrap().push(v["params"]["message"].as_str().unwrap().to_string());
                assert!(client.hear(&json!({ "jsonrpc": "2.0", "id": v["id"], "result": answer }).to_string()));
            }
        }
    });
    let told = crate::mcp::tool(&n.d.home, &client, tool, &args).await;
    person.abort();
    let shown = shown.lock().unwrap().clone();
    (told, shown)
}

#[tokio::test(flavor = "multi_thread")]
async fn an_ai_changes_settings_only_after_a_clear_yes() {
    let host = Node::host(&lan()).await;
    let pc = Node::member(&lan(), &host, "pc", false).await;
    for n in [&host, &pc] {
        let (_, server) = crate::daemon::serve(n.d.clone(), std::future::pending()).await.unwrap();
        tokio::spawn(server);
    }
    let toml = build("echo one");
    let dir = host.project(&toml);
    let file = dir.join("masterbrain.toml");
    let path = dir.to_str().unwrap();
    let new = toml.replace("echo one", "echo two");
    // All that could have changed.
    let now = async || {
        let config = serde_json::to_value(host.d.home.load().unwrap()).unwrap();
        (json!([config["grants"], config["projects"], config["updates"]]), std::fs::read_to_string(&file).unwrap(), host.view().await.stopped)
    };
    let changes = [
        ("set_machine", json!({ "machine": "host", "test": true, "memory_percent": 61 }), "61%"),
        ("add_project", json!({ "path": path, "settings": new }), "| steps = [{ name = 'compile', run = ['sh', '-c', '''echo two''']"),
        ("set_this_computer", json!({ "take_updates": false }), "masterbrain"),
        ("stop_everything", json!({ "stop": true }), "masterbrain"),
    ];
    let before = now().await;
    for (tool, args, part) in &changes {
        for no in [
            json!({ "action": "decline" }),
            json!({ "action": "cancel" }),
            json!({ "action": "something else" }),
            json!({ "content": { "action": "accept" } }),
            json!({ "action": "decline", "content": { "action": "accept" } }),
        ] {
            let (told, shown) = asked_by_ai(&host, tool, args.clone(), no.clone()).await;
            assert!(told.unwrap_err().to_string().contains("did not agree"), "{tool} {no}");
            assert!(shown.len() == 1 && shown[0].contains(part), "{tool}: {shown:?}");
            assert_eq!(now().await, before, "{tool} {no}");
        }
        // A client that has no window for it.
        let silent = crate::mcp::Client::new(tokio::sync::mpsc::unbounded_channel().0);
        assert!(crate::mcp::tool(&host.d.home, &silent, tool, args).await.unwrap_err().to_string().contains("cannot be asked"), "{tool}");
        assert_eq!(now().await, before, "{tool}");
    }

    let yes = json!({ "action": "accept" });
    // What is too long to be seen at once is for the page.
    let long = json!({ "path": path, "settings": build(&"echo a long one; ".repeat(300)) });
    let (told, shown) = asked_by_ai(&host, "add_project", long, yes.clone()).await;
    assert!(told.unwrap_err().to_string().contains("too long") && shown.is_empty());
    // Another computer has to allow it itself, and one that only works cannot stop the others.
    for (n, tool, args) in [(&host, "set_machine", json!({ "machine": "pc", "build": true })), (&pc, "stop_everything", json!({ "stop": true }))] {
        let (told, shown) = asked_by_ai(n, tool, args, yes.clone()).await;
        assert!(told.is_err() && shown.is_empty(), "{tool}: {told:?}");
    }
    assert_eq!(now().await, before);

    for (tool, args, _) in &changes {
        let (told, shown) = asked_by_ai(&host, tool, args.clone(), yes.clone()).await;
        assert!(told.unwrap().contains("agreed") && shown.len() == 1, "{tool}");
    }
    let c = host.d.home.load().unwrap();
    assert!(c.grants.test && !c.grants.build && c.grants.memory_percent == 61 && !c.updates, "{:?}", c.grants);
    assert_eq!((c.projects["demo"].as_str(), std::fs::read_to_string(&file).unwrap()), (path, new));
    assert!(host.view().await.stopped);
    for (tool, args) in [("remove_project", json!({ "project": "demo" })), ("stop_everything", json!({ "stop": false }))] {
        asked_by_ai(&host, tool, args, yes.clone()).await.0.unwrap();
    }
    assert!(host.d.home.load().unwrap().projects.is_empty() && file.is_file() && !host.view().await.stopped);
}

#[tokio::test(flavor = "multi_thread")]
async fn only_a_clear_yes_in_the_clients_window_approves() {
    let host = Node::host(&lan()).await;
    let pc = Node::member(&lan(), &host, "pc", false).await;
    host.ask(Ask::Device { id: host.id_of("pc").await, owner: false, submit: true, work: true }).await.unwrap();
    for n in [&host, &pc] {
        let (_, server) = crate::daemon::serve(n.d.clone(), std::future::pending()).await.unwrap();
        tokio::spawn(server);
    }
    let approved = async || host.ask(Ask::Approvals).await.unwrap()["approvals"].as_array().unwrap().iter().filter(|a| a["approved"] != 0).count();
    let yes = json!({ "action": "accept" });

    let dir = host.project(&build("echo one"));
    for no in [
        json!({ "action": "decline" }),
        json!({ "action": "cancel" }),
        json!({ "action": "something else" }),
        json!({ "content": { "action": "accept" } }),
        json!({ "action": "decline", "content": { "action": "accept" } }),
    ] {
        let (told, shown) = sent_by_ai(&host, &dir, no.clone()).await;
        assert!(told.contains("did not approve") && shown.len() == 1, "{no}: {told}");
        assert_eq!(approved().await, 0, "{no}");
    }

    // A computer that may only send is not even asked.
    let (told, shown) = sent_by_ai(&pc, &pc.project(&build("echo one")), yes.clone()).await;
    assert!(told.contains("WAITING FOR THE USER") && shown.is_empty(), "{told}");
    assert_eq!(approved().await, 0);

    // What is too long to be seen at once is for the page.
    let long = host.project(&build(&"echo a long one; ".repeat(300)));
    let (told, shown) = sent_by_ai(&host, &long, yes.clone()).await;
    assert!(told.contains("WAITING FOR THE USER") && shown.is_empty(), "{told}");
    assert_eq!(approved().await, 0);

    let dir = host.project(&build("echo one"));
    let (told, shown) = sent_by_ai(&host, &dir, yes.clone()).await;
    assert!(told.contains("just approved") && shown[0].contains("echo one"), "{told}\n{shown:?}");
    assert_eq!(approved().await, 1);
    // The same task is not asked about again.
    let (told, shown) = sent_by_ai(&host, &dir, yes).await;
    assert!(shown.is_empty() && !told.contains("approve"), "{told}");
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
    let away = Setup { relay: url.to_string(), port: 0, test_ca: true, relay_only: true, host_at: vec![], near: 0 };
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

// ---- New versions ----

/// A program that says it is this version, and can do nothing else.
fn program(version: &str) -> Vec<u8> {
    format!("#!/bin/sh\necho masterbrain {version}\n").into_bytes()
}

/// Puts a version on the page, signed with the publisher's key or another one.
fn publish(page: &Page, version: &str, key: &iroh::SecretKey) -> Signed {
    let r = release::tests::release(version, &program(version));
    let s = Signed::new(key, &r).unwrap();
    page.put(&format!("/latest/download/{}", release::SIGNED), serde_json::to_string(&s).unwrap());
    page.put(&format!("/latest/download/{}", release::LIST), s.body.clone());
    page.put(&format!("/download/v{version}/masterbrain-test"), program(version));
    s
}

impl Node {
    /// Lets this machine update itself as far as to the last step, which only whole programs can do.
    fn updates(&self, url: &str) -> tokio::task::JoinHandle<(String, bool, bool)> {
        self.d.updates.read_from(url);
        tokio::spawn(self.d.updates.clone().run(self.d.clone()))
    }
    async fn shows(&self, state: &str) -> UpdateView {
        for _ in 0..200 {
            let v = self.d.updates.view();
            if v.state == state {
                return v;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("never got to {state}: {:?}", self.d.updates.view())
    }
    fn next(&self) -> Option<Vec<u8>> {
        std::fs::read(crate::swap::next(&self.d.home)).ok()
    }
}

/// Whoever is given all the time still does nothing.
async fn nothing_comes(n: &Node, job: &tokio::task::JoinHandle<(String, bool, bool)>, why: &str) {
    tokio::time::sleep(Duration::from_secs(6)).await;
    assert!(!job.is_finished() && n.next().is_none(), "{why}: {:?}", n.d.updates.view());
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn one_yes_brings_every_machine_to_the_new_version_in_turn() {
    let (page, url) = Page::open().await;
    let host = Node::host(&lan()).await;
    let laptop = Node::member(&lan(), &host, "laptop", true).await;
    let pc = Node::member(&lan(), &host, "pc", false).await;
    pc.grant(|g| g.build = true).await;
    laptop.ask(Ask::Device { id: host.id_of("host").await, owner: false, submit: false, work: false }).await.unwrap();

    let (h, l, p) = (host.updates(&url), laptop.updates(&url), pc.updates(&url));
    publish(&page, "9.0.0", &release::tests::key());
    laptop.ask(Ask::UpdateLook).await.unwrap();
    let u = laptop.ask(Ask::State).await.unwrap()["updates"].clone();
    assert_eq!((&u["offer"]["version"], &u["wanted"]), (&json!("9.0.0"), &Value::Null));
    // Showing it changes nothing anywhere, and only a control computer may agree.
    nothing_comes(&pc, &p, "nobody has agreed").await;
    assert!(pc.ask(Ask::UpdateAll { version: "9.0.0".into() }).await.is_err() && host.ask(Ask::UpdateAll { version: "9.0.0".into() }).await.is_err());
    assert!(laptop.ask(Ask::UpdateAll { version: "9.0.1".into() }).await.is_err(), "another version than the one shown");

    // The pc is in the middle of a build.
    let dir = laptop.project(&build("echo began; sleep 9"));
    let work = id(&laptop.run(dir.to_str().unwrap()).await);
    laptop.approve_all().await;
    laptop.wait(&work, "running", |_, j| j[0].last_line == "began").await;
    laptop.ask(Ask::UpdateAll { version: "9.0.0".into() }).await.unwrap();

    // The build is not cut short. Meanwhile the machine gets no new work.
    pc.shows("jobs").await;
    laptop.shows("others").await;
    host.shows("others").await;
    assert!(!p.is_finished());
    let again = id(&laptop.run(dir.to_str().unwrap()).await);
    let (_, jobs) = laptop.wait(&work, "the build to end", |_, j| j[0].state.done()).await;
    assert_eq!(jobs[0].state, State::Succeeded);
    assert_eq!(p.await.unwrap(), ("9.0.0".into(), true, false));
    assert_eq!(pc.next().unwrap(), program("9.0.0"));
    let (_, jobs) = laptop.wait(&again, "waiting for another machine", |_, j| j[0].state == State::Queued).await;
    assert!(jobs[0].machine.is_empty());

    // It goes away to change over. Then the host, and then the machine with the person.
    assert!(!h.is_finished() && !l.is_finished());
    pc.d.stop().await;
    let (v, _, others) = tokio::time::timeout(Duration::from_secs(60), h).await.unwrap().unwrap();
    assert_eq!((v.as_str(), others), ("9.0.0", true));
    assert!(!l.is_finished());

    // What the page was asked for says nothing about who asks.
    let me = laptop.d.me().unwrap();
    for q in page.asked.lock().unwrap().iter() {
        let q = q.to_lowercase();
        assert!(q.contains("user-agent: masterbrain\r\n") && !q.contains("cookie") && !q.contains(&me) && !q.contains("laptop") && !q.contains(VERSION), "{q}");
    }
}

/// Another program at this port. Windows takes a moment to let go of it.
async fn taken(port: u16) -> std::net::UdpSocket {
    for _ in 0..100 {
        if let Ok(s) = std::net::UdpSocket::bind(("0.0.0.0", port)) {
            return s;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("port {port} is never let go of")
}

/// Without a relay there is nobody to ask where the host went, so it has to stay.
#[tokio::test(flavor = "multi_thread")]
async fn a_host_without_relays_is_found_again_after_a_restart() {
    let host = Node::host(&lan()).await;
    let pc = Node::member(&lan(), &host, "pc", false).await;
    pc.view().await;
    host.d.start().await.unwrap();
    let found = async {
        while pc.call(Request::Overview).await.is_err() {
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(90), found).await.expect("the host was not found again");
    // Another program has taken the port meanwhile: better another one than none.
    let port = host.d.home.load().unwrap().port;
    host.d.stop().await;
    let _taken = taken(port).await;
    host.d.start().await.unwrap();
    assert_ne!(host.d.home.load().unwrap().port, port);
}

/// The host has been broken into, and so has the download page. Neither can bring
/// a version onto the other machines, nor an old decision back.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn no_version_comes_without_both_signatures() {
    let (page, url) = Page::open().await;
    let host = Node::host(&lan()).await;
    let laptop = Node::member(&lan(), &host, "laptop", true).await;
    let pc = Node::member(&lan(), &host, "pc", false).await;
    laptop.ask(Ask::Device { id: host.id_of("host").await, owner: false, submit: false, work: false }).await.unwrap();
    let p = pc.updates(&url);
    laptop.d.updates.read_from(&url);
    let publisher = release::tests::key();
    let (host_key, laptop_key) = (host.d.home.clone(), laptop.d.home.clone());
    let (host_key, laptop_key) = (crate::secret::machine_key(&host_key).unwrap(), crate::secret::machine_key(&laptop_key).unwrap());
    let hub = host.d.live_hub().await;
    for _ in 0..100 {
        if pc.d.trust.get().unwrap().seq == laptop.d.trust.get().unwrap().seq {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let group = laptop.d.trust.get().unwrap().group;
    let note = |by: &iroh::SecretKey, seq: u64, at: u64, release: Option<Signed>| Signed::new(by, &Wanted { group: group.clone(), seq, at, release }).unwrap();

    // The page is taken over: its version has no good signature, so it is not even shown.
    let evil = publish(&page, "9.0.0", &iroh::SecretKey::generate());
    assert!(laptop.ask(Ask::UpdateLook).await.is_err());
    let u = laptop.ask(Ask::State).await.unwrap()["updates"].clone();
    assert!(u["offer"].is_null() && !u["look_error"].as_str().unwrap().is_empty());
    assert!(laptop.ask(Ask::UpdateAll { version: "9.0.0".into() }).await.is_err());

    let real = publish(&page, "9.0.0", &publisher);
    let old = Signed::new(&publisher, &release::tests::release("0.1.0", b"x")).unwrap();
    let mut far = release::tests::release("9.0.0", &program("9.0.0"));
    far.oldest = "8.0.0".into();
    let mut lie = note(&host_key, 1, now(), Some(real.clone()));
    lie.by = laptop_key.public().to_string();
    for (why, n) in [
        ("a real version, wanted only by the host", note(&host_key, 1, now(), Some(real.clone()))),
        ("the host under the laptop's name", lie),
        ("wanted by the laptop, but not by the publisher", note(&laptop_key, 2, now(), Some(evil))),
        ("signed by the laptop in the publisher's place", note(&laptop_key, 3, now(), Some(Signed::new(&laptop_key, &far).unwrap()))),
        ("an older version", note(&laptop_key, 4, now(), Some(old))),
        ("a yes from long ago", note(&laptop_key, 5, now() - crate::update::LIFETIME - 10, Some(real.clone()))),
        ("too far apart", note(&laptop_key, 6, now(), Some(Signed::new(&publisher, &far).unwrap()))),
        ("for another group", Signed::new(&laptop_key, &Wanted { group: "00".repeat(32), seq: 7, at: now(), release: Some(real.clone()) }).unwrap()),
    ] {
        hub.want_anyway(n);
        nothing_comes(&pc, &p, why).await;
    }

    // Agreed to and then stopped. The host goes on showing the first of the two.
    let yes = note(&laptop_key, 20, now(), Some(real.clone()));
    hub.want_anyway(note(&laptop_key, 21, now(), None));
    tokio::time::sleep(Duration::from_secs(4)).await;
    hub.want_anyway(yes);
    nothing_comes(&pc, &p, "a decision that was taken back").await;

    // The laptop's next decision counts, whatever the host shows: it knows its own.
    laptop.ask(Ask::UpdateLook).await.unwrap();
    laptop.ask(Ask::UpdateAll { version: "9.0.0".into() }).await.unwrap();
    assert_eq!(tokio::time::timeout(Duration::from_secs(60), p).await.unwrap().unwrap().0, "9.0.0");
}

/// A machine that has been taken off the list no longer has a say about versions.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_removed_owner_neither_pushes_nor_blocks_a_version() {
    let (page, url) = Page::open().await;
    let host = Node::host(&lan()).await;
    let lost = Node::member(&lan(), &host, "lost", true).await;
    let pc = Node::member(&lan(), &host, "pc", false).await;
    let real = publish(&page, "9.0.0", &release::tests::key());
    let key = crate::secret::machine_key(&lost.d.home).unwrap();
    let group = host.d.trust.get().unwrap().group;
    host.ask(Ask::Settings { lang: None, relay: None, keep_awake: None, awake_on_power: None, work_dir: None, updates: Some(false), remote: None, notify: None }).await.unwrap();
    // The thief wants to stay on this version for ever.
    let block = Signed::new(&key, &Wanted { group: group.clone(), seq: u64::MAX, at: now(), release: None }).unwrap();
    lost.d.live_link().await.call(&Request::Want { note: block.clone() }).await.unwrap();
    let p = pc.updates(&url);
    host.d.updates.read_from(&url);
    tokio::time::sleep(Duration::from_secs(4)).await;
    host.ask(Ask::RemoveDevice { id: host.id_of("lost").await }).await.unwrap();
    let push = Signed::new(&key, &Wanted { group, seq: u64::MAX, at: now(), release: Some(real) }).unwrap();
    host.d.live_hub().await.want_anyway(push);
    nothing_comes(&pc, &p, "wanted by a machine that was removed").await;
    host.ask(Ask::UpdateLook).await.unwrap();
    host.ask(Ask::UpdateAll { version: "9.0.0".into() }).await.unwrap();
    assert_eq!(tokio::time::timeout(Duration::from_secs(60), p).await.unwrap().unwrap().0, "9.0.0");
    // Where the person has turned updates off, nothing happens.
    let h = host.updates(&url);
    host.shows("off").await;
    nothing_comes(&host, &h, "turned off").await;
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn only_the_signed_file_is_taken_however_the_line_behaves() {
    let (page, url) = Page::open().await;
    let host = Node::host(&lan()).await;
    let h = host.updates(&url);
    publish(&page, "9.0.0", &release::tests::key());
    let at = "/download/v9.0.0/masterbrain-test";
    host.ask(Ask::UpdateLook).await.unwrap();
    let yes = || host.ask(Ask::UpdateAll { version: "9.0.0".into() });

    // Another program under the same name, of the same size and larger.
    let mut other = program("9.0.0");
    other[12] ^= 1;
    let real = program("9.0.0");
    for (why, bad) in [("changed", other), ("longer", [real.clone(), b"rm -rf /".to_vec()].concat()), ("empty", vec![]), ("shorter", real[..9].to_vec())] {
        page.put(at, bad);
        yes().await.unwrap();
        let v = host.shows("failed").await;
        assert!(!v.error.is_empty(), "{why}");
        nothing_comes(&host, &h, why).await;
        for e in std::fs::read_dir(host.d.home.path("app")).unwrap().flatten() {
            let _ = std::fs::remove_file(e.path());
        }
    }
    // Cut off twice on the way: it goes on where it stopped.
    page.put(at, real.clone());
    page.asked.lock().unwrap().clear();
    *page.cut.lock().unwrap() = vec![5, 9];
    for _ in 0..2 {
        yes().await.unwrap();
        tokio::time::sleep(Duration::from_secs(3)).await;
        assert_eq!(host.shows("failed").await.to, "9.0.0");
    }
    yes().await.unwrap();
    assert_eq!(tokio::time::timeout(Duration::from_secs(20), h).await.unwrap().unwrap().0, "9.0.0");
    assert_eq!(host.next().unwrap(), real);
    let asked = page.asked.lock().unwrap().iter().filter(|a| a.contains(at)).map(|a| a.to_lowercase()).collect::<Vec<_>>();
    assert!(asked.len() == 3 && asked[1].contains("bytes=9-") && asked[2].contains("bytes=14-"), "{asked:?}");
}

/// Before the person has put the signature on the page, and with a page that goes back.
#[tokio::test(flavor = "multi_thread")]
async fn the_publisher_signs_what_is_shown_and_nothing_else() {
    let (page, url) = Page::open().await;
    let n = Node::new(&lan());
    n.ask(Ask::SetupHost { name: "laptop".into(), relay: String::new(), remote: false }).await.unwrap();
    n.d.updates.read_from(&url);
    let list = format!("/latest/download/{}", release::LIST);
    let r = release::tests::release("9.0.0", b"x");
    page.put(&list, serde_json::to_string(&r).unwrap());
    let state = async || n.ask(Ask::State).await.unwrap()["updates"].clone();

    // Someone who only uses the program is not asked to sign anything.
    n.ask(Ask::UpdateLook).await.unwrap();
    assert!(state().await["draft"].is_null() && state().await["offer"].is_null());
    n.ask(Ask::Publisher { on: true }).await.unwrap();
    n.ask(Ask::UpdateLook).await.unwrap();
    let number = state().await["draft"]["number"].as_str().unwrap().to_string();
    assert!(state().await["offer"].is_null() && n.ask(Ask::UpdateAll { version: "9.0.0".into() }).await.is_err());

    let good = release::write_secret(&release::tests::key());
    let other = release::write_secret(&iroh::SecretKey::generate());
    let sign = |key: &str, number: &str| n.ask(Ask::PublisherSign { key: key.into(), number: number.into() });
    assert!(sign(&other, &number).await.is_err() && sign("", &number).await.is_err() && sign(&good, "0000 0000").await.is_err());
    // The page changes its mind just before.
    let mut later = r.clone();
    later.files.values_mut().for_each(|f| f.sha256 = "0".repeat(64));
    page.put(&list, serde_json::to_string(&later).unwrap());
    n.ask(Ask::UpdateLook).await.unwrap();
    assert!(sign(&good, &number).await.is_err());
    page.put(&list, serde_json::to_string(&r).unwrap());
    n.ask(Ask::UpdateLook).await.unwrap();
    let file = sign(&good, &number).await.unwrap()["file"].as_str().unwrap().to_string();
    let signed: Signed = crate::config::read_json(file.as_ref()).unwrap().unwrap();
    assert_eq!(release::Release::open(&signed, &release::keys()).unwrap(), r);
    assert!(!n.all_files().contains(&good) && !n.all_files().contains(&good.replace('-', "")), "the key was written down");
    // It can be used here at once, and still after the next look.
    n.ask(Ask::UpdateLook).await.unwrap();
    assert_eq!(state().await["offer"]["version"], "9.0.0");
    assert!(state().await["draft"].is_null());

    // Something that the person could not be shown is not signed.
    page.put(&list, serde_json::to_string(&release::tests::release("9.1.0", b"x")).unwrap().replacen('{', "{\"extra\":1,", 1));
    assert!(n.ask(Ask::UpdateLook).await.is_err() && state().await["draft"].is_null());
    page.put(&list, serde_json::to_string(&r).unwrap());

    // The page goes back to an older one, properly signed at the time.
    let old = Signed::new(&release::tests::key(), &release::tests::release("8.0.0", b"x")).unwrap();
    page.put(&format!("/latest/download/{}", release::SIGNED), serde_json::to_string(&old).unwrap());
    page.files.lock().unwrap().remove(&list);
    assert!(n.ask(Ask::UpdateLook).await.is_err() && state().await["offer"].is_null());

    // Someone with one stolen key puts the highest version there is on the page. A
    // version signed with the spare key still gets through.
    let signed = format!("/latest/download/{}", release::SIGNED);
    let high = Signed::new(&release::tests::key(), &release::tests::release("4294967295.0.0", b"x")).unwrap();
    page.put(&signed, serde_json::to_string(&high).unwrap());
    n.ask(Ask::UpdateLook).await.unwrap();
    let mended = Signed::new(&iroh::SecretKey::from_bytes(&[8; 32]), &release::tests::release("9.2.0", b"x")).unwrap();
    page.put(&signed, serde_json::to_string(&mended).unwrap());
    n.ask(Ask::UpdateLook).await.unwrap();
    assert_eq!(state().await["offer"]["version"], "9.2.0");

    let keys = n.ask(Ask::PublisherKeys).await.unwrap();
    let public = |k: &str| release::read_secret(keys[k].as_str().unwrap()).unwrap().public().to_string();
    assert_eq!(keys["public"], format!("{}\n{}", public("main"), public("spare")));
    assert!(!n.all_files().contains(keys["main"].as_str().unwrap()));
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
        let join = self.ask(Ask::Join { code: code.into(), name: "laptop".into(), relay: String::new(), remote: false });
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
        ["phone.json", "host.json", "config.json", "audit.log", "updates.json"]
            .iter()
            .filter_map(|f| std::fs::read_to_string(self.d.home.path(f)).ok())
            .collect()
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

    // It is a control computer in every way: it lets the next one in with nobody at the host.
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
    laptop.ask(Ask::Device { id: host.id_of("host").await, owner: false, submit: false, work: false }).await.unwrap();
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
    let _taken = taken(host.d.home.load().unwrap().port).await;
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
    let away = Setup { relay: url.to_string(), port: 0, test_ca: true, relay_only: true, host_at: vec![], near: 0 };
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
    let far = Setup { relay: String::new(), port: 0, test_ca: false, relay_only: true, host_at: vec![], near: 0 };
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
    let far = Setup { relay: String::new(), port: 0, test_ca: false, relay_only: true, host_at: vec![], near: 0 };
    let host = Node::host(&far).await;
    host.code().await;
    let pc = Node::new(&far);
    // With the short number, which is found over the public lookup.
    let number = loop {
        if let Some(n) = host.ask(Ask::State).await.unwrap()["adding"]["number"].as_str() {
            break n.to_string();
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    };
    pc.join(&host, &number, "pc", true, false).await.unwrap();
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

/// Results that are used again: only when that is safe, and never what else was left.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_build_goes_on_from_the_last_one_only_when_that_is_safe() {
    let host = Node::host(&lan()).await;
    host.grant(|g| g.build = true).await;
    // Counts the builds that its folder has seen, and cannot stand a third.
    let script = "test ! -e left || exit 9; touch left; mkdir -p obj out; echo x >> obj/n; grep -c x obj/n > out/n; ! grep -q bad in.txt && test $(cat out/n) -lt 3";
    let toml = |flow: &str| build(script).replace("flow = ['build']", flow).replace("outputs = ['out/**']", "outputs = ['out/**']\nreuse = ['obj']");
    let dir = host.project(&toml("flow = []"));
    write(&dir, "extra.txt", "1");
    let go = async |tasks: &[&str], ok: bool| {
        let v = host.ask(Ask::Run { target: dir.to_str().unwrap().into(), tasks: tasks.iter().map(|t| t.to_string()).collect(), keep_vm: false }).await.unwrap();
        host.approve_all().await;
        let work = id(&v);
        let (_, jobs) = host.wait(&work, "the end", |_, j| j[0].state.done()).await;
        assert_eq!(jobs[0].state == State::Succeeded, ok, "{}", host.log(&jobs[0].id).await);
        if !ok {
            return 0;
        }
        let out = host.ask(Ask::Fetch { id: work, to: String::new() }).await.unwrap();
        std::fs::read_to_string(PathBuf::from(out["folder"].as_str().unwrap()).join("out/n")).unwrap().trim().parse::<u32>().unwrap()
    };
    assert_eq!(go(&["build"], true).await, 1);
    write(&dir, "in.txt", "changed");
    assert_eq!(go(&["build"], true).await, 2, "it goes on from the last one");
    assert_eq!(go(&["build"], true).await, 1, "what fails that way is done again from scratch");
    std::fs::remove_file(dir.join("extra.txt")).unwrap();
    assert_eq!(go(&["build"], true).await, 1, "a file is gone");
    write(&dir, "in.txt", "bad");
    go(&["build"], false).await;
    write(&dir, "in.txt", "good again");
    assert_eq!(go(&["build"], true).await, 1, "the last one failed");
    // With all that a merge needs, nothing old may help.
    host.project(&toml("flow = ['build']"));
    assert_eq!(go(&[], true).await, 1);
    assert_eq!(std::fs::read_dir(host.d.home.path("work").join("jobs")).unwrap().count(), 0);
}

/// Goes on from earlier results with the real compiler, which decides by the time of
/// each file what to build again.
#[tokio::test(flavor = "multi_thread")]
async fn a_real_build_that_goes_on_is_never_out_of_date() {
    if crate::sys::which("dotnet").is_none() {
        assert!(std::env::var_os("GITHUB_ACTIONS").is_none(), "this runner should have it");
        eprintln!("skipped: no dotnet here");
        return;
    }
    let host = Node::host(&lan()).await;
    host.grant(|g| g.build = true).await;
    let dir = host.dir.path().join("Hello");
    for (f, t) in [
        ("Hello.csproj", "<Project Sdk=\"Microsoft.NET.Sdk\"><PropertyGroup><OutputType>Exe</OutputType><TargetFramework>net8.0</TargetFramework></PropertyGroup></Project>"),
        ("nuget.config", "<configuration><packageSources><clear/></packageSources></configuration>"),
        ("Program.cs", "System.Console.WriteLine(\"says \" + Part.Text);"),
        (
            "masterbrain.toml",
            "project = 'hello'\n[tasks.build]\nkind = 'build'\nneeds = { memory_mb = 512 }\nreuse = ['bin', 'obj']\nsteps = [\n  { name = 'build', run = ['dotnet', 'build', 'Hello.csproj', '-c', 'Release'] },\n  { name = 'run', run = ['dotnet', 'bin/Release/net8.0/Hello.dll'], env = { DOTNET_ROLL_FORWARD = 'Major' } },\n]\n",
        ),
    ] {
        write(&dir, f, t);
    }
    let go = async || {
        let v = host.ask(Ask::Run { target: dir.to_str().unwrap().into(), tasks: vec!["build".into()], keep_vm: false }).await.unwrap();
        host.approve_all().await;
        let work = id(&v);
        for _ in 0..400 {
            let o = host.view().await;
            if let Some(j) = o.jobs.iter().find(|j| j.work == work && j.state.done()) {
                return (j.state == State::Succeeded, host.log(&j.id).await);
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        panic!("the build did not end");
    };
    let part = |text: &str| write(&dir, "Part.cs", &format!("static class Part {{ public const string Text = \"{text}\"; }}"));
    // The second time "one" comes, its file is older than what "two" was built into.
    for (n, text) in ["one", "two", "one"].into_iter().enumerate() {
        part(text);
        let (ok, log) = go().await;
        assert!(ok && log.contains(&format!("says {text}")), "{n}:\n{log}");
        let kept = log.contains("going on from the last results") || log.contains("沿用上次的結果，有");
        assert_eq!(kept, n > 0, "{log}");
    }
    // Without its file the class is gone too, whatever is left in obj.
    std::fs::remove_file(dir.join("Part.cs")).unwrap();
    let (ok, log) = go().await;
    assert!(!ok && log.contains("error CS"), "{log}");
    assert!(log.contains("building from scratch: Part.cs") || log.contains("從頭編譯：Part.cs"), "{log}");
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
        && crate::sys::Sampler::new().read(&Default::default(), &Home("C:\\".into())).tools.get("msbuild").is_none()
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

// ---- Files between machines. See `files` ----

impl Node {
    fn folder(&self, name: &str) -> String {
        let d = self.dir.path().join(name);
        std::fs::create_dir_all(&d).unwrap();
        d.to_str().unwrap().into()
    }
    async fn exchange(&self, share: &[&str], inbox: &str) {
        self.ask(Ask::FilesSet { share: Some(share.iter().map(|s| s.to_string()).collect()), inbox: Some(inbox.into()) }).await.unwrap();
    }
    /// Waits until the host has passed on where the others are and what they take.
    async fn knows(&self, of: &[(&str, bool, bool)]) {
        for _ in 0..300 {
            let o = self.view().await;
            if of.iter().all(|(id, gives, takes)| {
                o.machines.iter().any(|m| m.id == *id && !m.resources.files.at.direct.is_empty() && m.resources.files.gives == *gives && m.resources.files.takes == *takes)
            }) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("the others are not known");
    }
    async fn weigh(&self, from: &str, to: &str, path: &str) -> Result<Value> {
        self.ask(Ask::FilesWeigh { from: from.into(), to: to.into(), path: path.into(), anyway: false, backups: false }).await
    }
    async fn send(&self, from: &str, to: &str, path: &str) -> Result<String> {
        let seen = self.weigh(from, to, path).await?["seen"].as_str().unwrap().to_string();
        let v = self.ask(Ask::FilesSend { from: from.into(), to: to.into(), path: path.into(), anyway: false, backups: false, seen }).await?;
        Ok(v["id"].as_str().unwrap().into())
    }
    async fn arrived(&self, id: &str) -> Value {
        for _ in 0..600 {
            let all = self.ask(Ask::Files).await.unwrap();
            let m = all.as_array().unwrap().iter().find(|m| m["id"] == id).unwrap().clone();
            if ["done", "failed", "stopped"].contains(&m["state"].as_str().unwrap()) {
                return m;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("it did not end");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn files_go_straight_from_one_machine_to_another() {
    let host = Node::host(&lan()).await;
    let laptop = Node::member(&lan(), &host, "laptop", true).await;
    let pc = Node::member(&lan(), &host, "pc", false).await;
    let (h, l, p) = (host.d.me().unwrap(), laptop.d.me().unwrap(), pc.d.me().unwrap());
    let (from, to) = (laptop.folder("Offers"), pc.folder("In"));
    let big: Vec<u8> = (0..3_000_000u32).flat_map(|n| n.to_le_bytes()).collect();
    for (name, text) in [("a.txt", "one"), ("deep/報價 2.txt", "two"), ("empty.txt", ""), (".env", "PASSWORD=1"), ("deep/.git/config", "x")] {
        write(Path::new(&from), name, text);
    }
    std::fs::write(Path::new(&from).join("big.bin"), &big).unwrap();

    // Nothing goes to a machine that has not chosen a folder for it.
    laptop.knows(&[(&p, false, false), (&h, false, false)]).await;
    assert!(laptop.weigh(&l, &p, &from).await.is_err());
    pc.exchange(&[], &to).await;
    laptop.knows(&[(&p, false, true)]).await;

    let m = laptop.weigh(&l, &p, &from).await.unwrap();
    assert_eq!((&m["count"], &m["held"], &m["left"]), (&json!(4), &json!([".env"]), &json!(["deep/.git"])));
    let id = laptop.send(&l, &p, &from).await.unwrap();
    let end = laptop.arrived(&id).await;
    assert_eq!(end["state"], "done", "{end}");
    let there = Path::new(&to).join("Offers");
    assert_eq!(std::fs::read(there.join("big.bin")).unwrap(), big);
    assert_eq!(std::fs::read_to_string(there.join("deep").join("報價 2.txt")).unwrap(), "two");
    assert_eq!(std::fs::read(there.join("empty.txt")).unwrap(), b"");
    assert!(!there.join(".env").exists() && !there.join("deep").join(".git").exists());
    assert!(end["place"].as_str().unwrap().ends_with("Offers"), "{end}");

    // A second time it goes beside the first, and nothing of the transfer is left over.
    let one = Path::new(&from).join("a.txt");
    for _ in 0..2 {
        let id = laptop.send(&l, &p, one.to_str().unwrap()).await.unwrap();
        assert_eq!(laptop.arrived(&id).await["state"], "done");
    }
    let mut names: Vec<String> = std::fs::read_dir(&to).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
    names.sort();
    assert_eq!(names, ["Offers", "a (2).txt", "a.txt"]);

    // Between two that are not in front of the person, one of them the host.
    let out = host.folder("Out");
    write(Path::new(&out), "h.txt", "from the host");
    host.exchange(&[&out], "").await;
    laptop.knows(&[(&h, true, false)]).await;
    let id = laptop.send(&h, &p, &out).await.unwrap();
    assert_eq!(laptop.arrived(&id).await["state"], "done");
    assert_eq!(std::fs::read_to_string(Path::new(&to).join("Out").join("h.txt")).unwrap(), "from the host");

    // What changed after the person looked does not go.
    let seen = laptop.weigh(&l, &p, &from).await.unwrap()["seen"].as_str().unwrap().to_string();
    write(Path::new(&from), "late.txt", "x");
    assert!(laptop.ask(Ask::FilesSend { from: l, to: p, path: from, anyway: false, backups: false, seen }).await.is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_machine_only_gives_what_its_own_person_opened() {
    use crate::files::{Carry, FileAsk};
    let host = Node::host(&lan()).await;
    let laptop = Node::member(&lan(), &host, "laptop", true).await;
    let pc = Node::member(&lan(), &host, "pc", false).await;
    let (l, p) = (laptop.d.me().unwrap(), pc.d.me().unwrap());
    let (open, shut) = (pc.folder("open"), pc.folder("shut"));
    write(Path::new(&open), "in.txt", "yes");
    write(Path::new(&shut), "in.txt", "no");
    let inbox = laptop.folder("In");
    laptop.exchange(&[], &inbox).await;
    pc.exchange(&[&open], "").await;
    laptop.knows(&[(&p, true, false), (&l, false, true)]).await;

    let look = async |path: &str| laptop.ask(Ask::FilesLook { machine: p.clone(), path: path.into() }).await;
    assert_eq!(look("").await.unwrap()["items"].as_array().unwrap().len(), 1);
    assert_eq!(look(&open).await.unwrap()["items"][0]["name"], "in.txt");
    let id = laptop.send(&p, &l, &open).await.unwrap();
    assert_eq!(laptop.arrived(&id).await["state"], "done");
    assert_eq!(std::fs::read_to_string(Path::new(&inbox).join("open").join("in.txt")).unwrap(), "yes");

    // Not beside it, not by way of it, and not masterbrain's own folder.
    let round = Path::new(&open).join("..").join("shut").to_str().unwrap().to_string();
    let own = pc.d.home.0.to_str().unwrap().to_string();
    let gone = Path::new(&shut).join("nothing.txt").to_str().unwrap().to_string();
    for path in [&shut, &round, &own, &gone] {
        assert!(look(path).await.is_err() && laptop.weigh(&p, &l, path).await.is_err(), "{path}");
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&shut, Path::new(&open).join("link")).unwrap();
        let link = Path::new(&open).join("link").to_str().unwrap().to_string();
        assert!(look(&link).await.is_err() && laptop.weigh(&p, &l, &link).await.is_err());
        assert_eq!(laptop.weigh(&p, &l, &open).await.unwrap()["count"], 1);
    }
    assert!(pc.ask(Ask::FilesSet { share: Some(vec![own]), inbox: None }).await.is_err());

    // One that only works may not ask for anything, also not with a note of its own.
    let files = laptop.d.live_files().await;
    for ask in [FileAsk::Look { path: String::new() }, FileAsk::Measure { path: inbox.clone(), anyway: false, backups: false }, FileAsk::Progress] {
        assert!(files.answer(&p, ask).await.is_err());
    }
    let c = Carry {
        group: pc.d.trust.get().unwrap().group,
        id: "abc".into(),
        from: l.clone(),
        to: p.clone(),
        path: inbox,
        name: "x".into(),
        single: false,
        count: 1,
        bytes: 3,
        list: String::new(),
        anyway: false,
        backups: false,
        turn: 1,
        at: now(),
    };
    let key = |n: &Node| crate::secret::machine_key(&n.d.home).unwrap();
    let good = Signed::new(&key(&laptop), &c).unwrap();
    assert!(files.check(&good).is_ok());
    let mut other = good.clone();
    other.body = other.body.replace("\"bytes\":3", "\"bytes\":4");
    let bad = [
        ("signed by one that may not", Signed::new(&key(&pc), &c).unwrap()),
        ("changed on its way", other),
        ("old", Signed::new(&key(&laptop), &Carry { at: now() - 3 * 24 * 3600, ..c.clone() }).unwrap()),
        ("another group", Signed::new(&key(&laptop), &Carry { group: "x".into(), ..c.clone() }).unwrap()),
        ("a name that leads elsewhere", Signed::new(&key(&laptop), &Carry { name: "..".into(), ..c.clone() }).unwrap()),
        ("a stranger", Signed::new(&key(&laptop), &Carry { to: iroh::SecretKey::generate().public().to_string(), ..c.clone() }).unwrap()),
    ];
    for (why, note) in bad {
        assert!(files.check(&note).is_err(), "{why}");
    }
    // Once stopped, the same note is worth nothing. Only a new one goes on with it.
    assert!(files.answer(&p, FileAsk::Stop { id: c.id.clone(), turn: 1 }).await.is_err() && files.check(&good).is_ok());
    files.answer(&l, FileAsk::Stop { id: c.id.clone(), turn: 1 }).await.unwrap();
    assert!(files.check(&good).is_err());
    assert!(files.check(&Signed::new(&key(&laptop), &Carry { turn: 2, ..c }).unwrap()).is_ok());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_transfer_that_was_stopped_goes_on_where_it_was() {
    let host = Node::host(&lan()).await;
    let pc = Node::member(&lan(), &host, "pc", false).await;
    let (h, p) = (host.d.me().unwrap(), pc.d.me().unwrap());
    let (from, to) = (host.folder("Big"), pc.folder("In"));
    let big: Vec<u8> = (0..60_000_000u32).map(|n| (n / 7) as u8).collect();
    std::fs::write(Path::new(&from).join("big.bin"), &big).unwrap();
    pc.exchange(&[], &to).await;
    host.knows(&[(&p, false, true), (&h, false, false)]).await;

    let id = host.send(&h, &p, &from).await.unwrap();
    host.ask(Ask::FilesStop { id: id.clone() }).await.unwrap();
    // Unless it was quicker.
    let end = host.arrived(&id).await;
    assert!(["stopped", "done"].contains(&end["state"].as_str().unwrap()), "{end}");
    // Something that was damaged on the disk meanwhile is noticed.
    let part = Path::new(&to).join(format!(".masterbrain-{id}")).join("big.bin");
    if end["state"] == "stopped" && std::fs::metadata(&part).is_ok_and(|m| m.len() > 10) {
        let mut raw = std::fs::read(&part).unwrap();
        raw[5] ^= 1;
        std::fs::write(&part, raw).unwrap();
    }
    host.ask(Ask::FilesAgain { id: id.clone() }).await.unwrap();
    let end = host.arrived(&id).await;
    assert_eq!(end["state"], "done", "{end}");
    assert!(std::fs::read(Path::new(&to).join("Big").join("big.bin")).unwrap() == big);
    assert_eq!(std::fs::read_dir(&to).unwrap().count(), 1, "it is there once");
}

/// Speaks for a machine that someone else has taken over.
#[tokio::test(flavor = "multi_thread")]
async fn a_machine_that_does_not_play_fair_gets_nowhere() {
    use crate::files::{Carry, FileAsk, FileSay};
    use sha2::{Digest, Sha256};
    use tokio::io::AsyncWriteExt;
    let host = Node::host(&lan()).await;
    let pc = Node::member(&lan(), &host, "pc", false).await;
    let (h, p) = (host.d.me().unwrap(), pc.d.me().unwrap());
    let to = host.folder("In");
    host.exchange(&[], &to).await;
    host.knows(&[(&h, false, true)]).await;
    let at = host.view().await.machines.into_iter().find(|m| m.id == h).unwrap().resources.files.at;
    pc.d.stop().await;
    let key = |n: &Node| crate::secret::machine_key(&n.d.home).unwrap();
    let ep = net::endpoint(key(&pc), &lan(), false).await.unwrap();
    let conn = ep.connect(net::addr_of_text(&at).unwrap(), ALPN_FILES).await.unwrap();
    let files = host.d.live_files().await;
    let hex = |b: &[u8]| data_encoding::HEXLOWER.encode(&Sha256::digest(b));

    // The latest time there is, and more in it than was said.
    let list = format!(r#"[{{"path":"a.txt","size":3,"at":{}}}]"#, u64::MAX);
    let note = |id: &str, bytes: u64| {
        let c = Carry {
            group: host.d.trust.get().unwrap().group,
            id: id.into(),
            from: p.clone(),
            to: h.clone(),
            path: "/x/a.txt".into(),
            name: "a.txt".into(),
            single: true,
            count: 1,
            bytes,
            list: hex(list.as_bytes()),
            anyway: false,
            backups: false,
            turn: 1,
            at: now(),
        };
        Signed::new(&key(&host), &c).unwrap()
    };
    let open = async |note: Signed| {
        let (mut tx, mut rx) = conn.open_bi().await.unwrap();
        net::write_msg(&mut tx, &FileAsk::Carry { note }).await.unwrap();
        let said: FileSay = net::read_small(&mut rx).await.unwrap();
        (tx, rx, said)
    };
    for (id, bytes) in [("good", 3), ("more", 2)] {
        let (mut tx, mut rx, said) = open(note(id, bytes)).await;
        assert!(matches!(said, FileSay::Ok));
        tx.write_u32(0).await.unwrap();
        tx.write_u32(list.len() as u32).await.unwrap();
        tx.write_all(list.as_bytes()).await.unwrap();
        let said: FileSay = net::read_small(&mut rx).await.unwrap();
        if id == "more" {
            assert!(matches!(said, FileSay::Error { .. }), "{said:?}");
            continue;
        }
        assert!(matches!(said, FileSay::Have { .. }), "{said:?}");
        tx.write_u32(3).await.unwrap();
        tx.write_all(b"abc").await.unwrap();
        tx.write_u32(0).await.unwrap();
        tx.write_all(&Sha256::digest(b"abc")).await.unwrap();
        let said: FileSay = net::read_small(&mut rx).await.unwrap();
        assert!(matches!(said, FileSay::There { .. }), "{said:?}");
    }
    // The same yes brings nothing more.
    assert!(matches!(open(note("good", 3)).await.2, FileSay::There { .. }));
    assert_eq!(std::fs::read_dir(&to).unwrap().filter(|e| e.as_ref().unwrap().path().is_file()).count(), 1);

    // One that says nothing any more can be stopped here, and cannot begin again.
    let quiet = open(note("quiet", 3)).await;
    assert!(matches!(quiet.2, FileSay::Ok) && !files.idle());
    files.answer(&h, FileAsk::Stop { id: "quiet".into(), turn: 1 }).await.unwrap();
    for n in 0.. {
        if files.idle() {
            break;
        }
        assert!(n < 100, "it still counts as going on");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(matches!(open(note("quiet", 3)).await.2, FileSay::Error { .. }));
    // Nor may it ask for anything else.
    let (mut tx, mut rx) = conn.open_bi().await.unwrap();
    net::write_msg(&mut tx, &FileAsk::Look { path: String::new() }).await.unwrap();
    assert!(matches!(net::read_small::<FileSay>(&mut rx).await.unwrap(), FileSay::Error { .. }));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_ai_sends_files_only_after_a_clear_yes() {
    let host = Node::host(&lan()).await;
    let pc = Node::member(&lan(), &host, "pc", false).await;
    let (_, server) = crate::daemon::serve(host.d.clone(), std::future::pending()).await.unwrap();
    tokio::spawn(server);
    let (from, to) = (host.folder("Plans"), pc.folder("In"));
    write(Path::new(&from), "a.txt", "one");
    write(Path::new(&from), "my.key", "secret");
    pc.exchange(&[], &to).await;
    host.knows(&[(&pc.d.me().unwrap(), false, true), (&host.d.me().unwrap(), false, false)]).await;
    let args = json!({ "path": from, "to": "pc" });
    let (told, shown) = asked_by_ai(&host, "send_files", args.clone(), json!({ "action": "decline" })).await;
    assert!(told.unwrap_err().to_string().contains("did not agree"));
    assert!(shown.len() == 1 && ["pc", "Plans", "| a.txt", "| my.key"].iter().all(|w| shown[0].contains(w)), "{shown:?}");
    assert_eq!(std::fs::read_dir(&to).unwrap().count(), 0);

    let (told, _) = asked_by_ai(&host, "send_files", args, json!({ "action": "accept" })).await;
    assert!(told.unwrap().contains("my.key"));
    let (told, shown) = asked_by_ai(&host, "transfers", json!({ "wait_seconds": 30 }), json!({})).await;
    let told = told.unwrap();
    assert!(told.contains("[done]") && told.contains("to pc") && shown.is_empty(), "{told}");
    // Going on with one is asked about as well, but not when there is nothing left to do.
    let id = told.split(' ').next().unwrap().to_string();
    let (told, shown) = asked_by_ai(&host, "transfer_control", json!({ "id": id, "stop": false }), json!({ "action": "accept" })).await;
    assert!(told.is_err() && shown.is_empty());
    assert!(Path::new(&to).join("Plans").join("a.txt").is_file() && !Path::new(&to).join("Plans").join("my.key").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn an_ai_sends_backups_only_when_the_person_saw_each_one() {
    let host = Node::host(&lan()).await;
    let pc = Node::member(&lan(), &host, "pc", false).await;
    let (_, server) = crate::daemon::serve(host.d.clone(), std::future::pending()).await.unwrap();
    tokio::spawn(server);
    let (h, p) = (host.d.me().unwrap(), pc.d.me().unwrap());
    let (from, to, theirs) = (host.folder("Db"), pc.folder("In"), pc.folder("Theirs"));
    for d in [&from, &theirs] {
        write(Path::new(d), "erp.bak", "MSSQLBAK and more");
        write(Path::new(d), "web.config.bak", "password=1");
        write(Path::new(d), "my.key", "secret");
    }
    pc.exchange(&[&theirs], &to).await;
    host.exchange(&[], &host.folder("In")).await;
    host.knows(&[(&p, true, true), (&h, false, true)]).await;
    let one = Path::new(&from).join("erp.bak").to_str().unwrap().to_string();
    let yes = json!({ "action": "accept" });

    // Not without a word about them. What to do then is said, and nobody is asked.
    let (told, shown) = asked_by_ai(&host, "send_files", json!({ "path": one, "to": "pc" }), yes.clone()).await;
    assert!(told.unwrap_err().to_string().contains("database_backups") && shown.is_empty());
    // Nor from a computer that the person is not at, whoever asks.
    let away = json!({ "path": theirs, "from": "pc", "to": "host", "database_backups": true });
    let (told, shown) = asked_by_ai(&host, "send_files", away, yes.clone()).await;
    assert!(told.unwrap_err().to_string().contains("the user is at") && shown.is_empty());
    let v = host.ask(Ask::FilesWeigh { from: p.clone(), to: h.clone(), path: theirs, anyway: false, backups: true }).await.unwrap();
    assert!(v["count"] == 0 && v["backups"] == json!([]) && v["held"].as_array().unwrap().len() == 3, "{v}");

    let args = json!({ "path": from, "to": "pc", "database_backups": true });
    let (told, shown) = asked_by_ai(&host, "send_files", args.clone(), json!({ "action": "decline" })).await;
    assert!(told.unwrap_err().to_string().contains("did not agree"));
    assert!(shown.len() == 1 && ["| erp.bak", "| web.config.bak", "| my.key"].iter().all(|w| shown[0].contains(w)), "{shown:?}");
    assert_eq!(std::fs::read_dir(&to).unwrap().count(), 0);

    let (told, shown) = asked_by_ai(&host, "send_files", args, yes.clone()).await;
    assert!(told.unwrap().contains("my.key") && shown.len() == 1);
    let (told, _) = asked_by_ai(&host, "transfers", json!({ "wait_seconds": 30 }), json!({})).await;
    let told = told.unwrap();
    assert!(told.contains("[done]"), "{told}");
    let there = |n: &str| Path::new(&to).join("Db").join(n).exists();
    assert!(there("erp.bak") && !there("web.config.bak") && !there("my.key"));
    // That yes was for that time.
    let (told, shown) = asked_by_ai(&host, "send_files", json!({ "path": one, "to": "pc" }), yes.clone()).await;
    assert!(told.is_err() && shown.is_empty());

    // More than a window shows: nobody is asked about a part of them.
    let many = host.folder("Many");
    for i in 0..45 {
        write(Path::new(&many), &format!("{i}.bak"), "TAPE and more");
    }
    let (told, shown) = asked_by_ai(&host, "send_files", json!({ "path": many, "to": "pc", "database_backups": true }), yes).await;
    assert!(told.unwrap_err().to_string().contains("too long") && shown.is_empty());
}

// ---- The screen of another machine. See `desktop` ----

/// Stands in for Remote Desktop: says back what it hears, and counts who came.
async fn echo() -> (u16, Arc<std::sync::atomic::AtomicUsize>) {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (port, came) = (l.local_addr().unwrap().port(), Arc::new(std::sync::atomic::AtomicUsize::new(0)));
    let n = came.clone();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = l.accept().await {
            n.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            tokio::spawn(async move {
                let (mut r, mut w) = s.split();
                let _ = tokio::io::copy(&mut r, &mut w).await;
            });
        }
    });
    (port, came)
}

/// Whether what is said on it comes back.
async fn answers(s: &mut tokio::net::TcpStream) -> bool {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut back = [0; 5];
    s.write_all(b"hello").await.is_ok() && matches!(tokio::time::timeout(Duration::from_secs(15), s.read_exact(&mut back)).await, Ok(Ok(_))) && back == *b"hello"
}

/// Whether the other end lets go of it, without anything being said.
async fn ends(s: &mut tokio::net::TcpStream) -> bool {
    use tokio::io::AsyncReadExt;
    matches!(tokio::time::timeout(Duration::from_secs(20), s.read(&mut [0; 5])).await, Ok(Ok(0) | Err(_)))
}

impl Node {
    async fn screen(&self, of: &str) -> Result<tokio::net::TcpStream> {
        let v = self.ask(Ask::DesktopOpen { machine: of.into() }).await?;
        // Only Windows has a program for it, and no test opens one.
        assert_eq!(v["shown"], false);
        let at: std::net::SocketAddr = v["at"].as_str().unwrap().parse().unwrap();
        assert!(at.ip().is_loopback(), "nobody else on the network may come in: {at}");
        Ok(tokio::net::TcpStream::connect(at).await?)
    }
    async fn pretend(&self, port: u16) {
        *self.d.live_desktop().await.pretend.lock().unwrap() = Some(port);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_screen_is_opened_only_where_its_own_person_allows_it() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let host = Node::host(&lan()).await;
    let laptop = Node::member(&lan(), &host, "laptop", true).await;
    let pc = Node::member(&lan(), &host, "pc", false).await;
    let (h, l, p) = (host.d.me().unwrap(), laptop.d.me().unwrap(), pc.d.me().unwrap());
    let (port, came) = echo().await;
    host.pretend(port).await;
    pc.pretend(port).await;
    laptop.knows(&[(&p, false, false), (&h, false, false)]).await;

    // Off at first, on every machine, and then nothing on it is even touched.
    for m in [&h, &p] {
        assert!(laptop.screen(m).await.is_err());
    }
    assert_eq!(came.load(std::sync::atomic::Ordering::Relaxed), 0);
    assert!(laptop.screen(&l).await.is_err(), "its own");

    pc.ask(Ask::DesktopSet { on: true }).await.unwrap();
    let mut one = laptop.screen(&p).await.unwrap();
    assert!(answers(&mut one).await);
    // The program for it connects more than once, by the same door.
    let mut two = tokio::net::TcpStream::connect(one.peer_addr().unwrap()).await.unwrap();
    assert!(answers(&mut two).await && answers(&mut one).await);
    assert_eq!(laptop.screen(&p).await.unwrap().peer_addr().unwrap(), one.peer_addr().unwrap());
    let much: Vec<u8> = (0..5_000_000u32).map(|n| (n / 3) as u8).collect();
    let (mut r, mut w) = two.split();
    let mut back = vec![0; much.len()];
    let (a, b) = tokio::join!(w.write_all(&much), r.read_exact(&mut back));
    assert!(a.is_ok() && b.is_ok() && back == much);

    // It shows on both, and no new version takes over meanwhile.
    assert_eq!(pc.ask(Ask::State).await.unwrap()["desktop"], json!({ "on": true, "by": [l] }));
    for n in [&laptop, &pc] {
        assert!(!n.d.live_desktop().await.idle());
    }

    // Turned off, it also ends what is going on.
    pc.ask(Ask::DesktopSet { on: false }).await.unwrap();
    assert!(ends(&mut one).await && ends(&mut two).await);
    assert!(laptop.screen(&p).await.is_err());
    for n in 0.. {
        if laptop.d.live_desktop().await.idle() && pc.d.live_desktop().await.idle() {
            break;
        }
        assert!(n < 150, "it still counts as going on");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    // The host is reached the same way. Where nothing answers, no window opens.
    host.ask(Ask::DesktopSet { on: true }).await.unwrap();
    assert!(answers(&mut laptop.screen(&h).await.unwrap()).await);
    let nobody = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap().local_addr().unwrap().port();
    host.pretend(nobody).await;
    assert!(laptop.screen(&h).await.is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn only_a_control_computer_gets_to_a_screen() {
    use crate::desktop::DesktopAsk;
    let host = Node::host(&lan()).await;
    let laptop = Node::member(&lan(), &host, "laptop", true).await;
    let pc = Node::member(&lan(), &host, "pc", false).await;
    let other = Node::member(&lan(), &host, "other", false).await;
    let (l, p) = (laptop.d.me().unwrap(), pc.d.me().unwrap());
    let (port, came) = echo().await;
    pc.pretend(port).await;
    pc.ask(Ask::DesktopSet { on: true }).await.unwrap();
    laptop.knows(&[(&p, false, false)]).await;
    let at = laptop.view().await.machines.into_iter().find(|m| m.id == p).unwrap().resources.files.at;

    // One that only works, by the usual way and past it.
    assert!(other.screen(&p).await.is_err());
    for ask in [DesktopAsk::Try, DesktopAsk::Open] {
        assert!(other.d.live_desktop().await.knock(&at, &ask).await.is_err());
    }
    // A stranger, who only knows the address.
    let ep = net::endpoint(iroh::SecretKey::generate(), &lan(), false).await.unwrap();
    let conn = ep.connect(net::addr_of_text(&at).unwrap(), ALPN_DESKTOP).await.unwrap();
    let said = async {
        let (mut tx, mut rx) = conn.open_bi().await?;
        net::write_msg(&mut tx, &DesktopAsk::Open).await?;
        net::read_small::<Value>(&mut rx).await
    };
    assert!(tokio::time::timeout(Duration::from_secs(20), said).await.unwrap().is_err());
    assert_eq!(came.load(std::sync::atomic::Ordering::Relaxed), 0);

    // A computer that is removed is not told, so the control computer breaks off itself.
    let o = other.d.me().unwrap();
    other.pretend(port).await;
    other.ask(Ask::DesktopSet { on: true }).await.unwrap();
    let mut s = laptop.screen(&o).await.unwrap();
    assert!(answers(&mut s).await);
    host.ask(Ask::RemoveDevice { id: o.clone() }).await.unwrap();
    assert!(ends(&mut s).await && laptop.screen(&o).await.is_err());
    // What was opened to that group is not open to the next one.
    let next = Node::host(&lan()).await;
    let code = next.code().await;
    other.join(&next, &code, "other", true, false).await.unwrap();
    assert!(!other.d.home.load().unwrap().desktop);

    // One that may not approve any more loses the screen, and so does one that is removed.
    let mut s = laptop.screen(&p).await.unwrap();
    assert!(answers(&mut s).await);
    host.ask(Ask::Device { id: l.clone(), owner: false, submit: true, work: false }).await.unwrap();
    assert!(ends(&mut s).await && laptop.screen(&p).await.is_err());
    host.ask(Ask::Device { id: l.clone(), owner: true, submit: true, work: false }).await.unwrap();
    let mut again = None;
    for _ in 0..200 {
        again = laptop.screen(&p).await.ok();
        if again.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let mut s = again.expect("both have heard of it");
    assert!(answers(&mut s).await);
    host.ask(Ask::RemoveDevice { id: l }).await.unwrap();
    assert!(ends(&mut s).await);
    assert!(laptop.d.live_desktop().await.knock(&at, &DesktopAsk::Open).await.is_err());

    // Whoever leaves the group takes nothing of this along.
    pc.ask(Ask::Leave).await.unwrap();
    assert!(!pc.d.home.load().unwrap().desktop);
}
