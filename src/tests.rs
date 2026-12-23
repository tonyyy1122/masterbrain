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
    Setup { relay: "off".into(), test_ca: true, relay_only: false }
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
        for _ in 0..50 {
            if let Ok(Reply::PairCode { code, .. }) = self.call(Request::PairOpen).await {
                let host = Code::decode(&code).unwrap().host;
                if !host.direct.is_empty() || host.relay.is_some() {
                    return code;
                }
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("the host has no address")
    }
    async fn join(&self, by: &Node, code: &str, name: &str, yes: bool, owner: bool) -> Result<Value> {
        let here = self.ask(Ask::JoinCheck { code: code.into() }).await?["check"].as_str().unwrap().to_string();
        let answer = async {
            for _ in 0..200 {
                if let Ok(Reply::Pending { pending }) = by.call(Request::PairPending).await
                    && let Some(p) = pending.first()
                {
                    assert_eq!(p.check, here, "both screens must show the same number");
                    by.call(Request::PairAnswer { id: p.id.clone(), yes, owner }).await.unwrap();
                    return;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        };
        let join = self.ask(Ask::Join { code: code.into(), name: name.into(), relay: String::new() });
        tokio::select! {
            r = join => r,
            _ = async { answer.await; std::future::pending::<()>().await } => unreachable!(),
        }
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
        let Reply::Approvals { approvals } = self.call(Request::Approvals).await.unwrap() else { panic!() };
        for a in approvals.into_iter().filter(|a| a.approved == 0) {
            self.call(Request::Approve { key: a.key }).await.unwrap();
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
    for req in [Request::Overview, Request::PairOpen, Request::StopAll, Request::Approve { key: "x".into() }] {
        assert!(link.call(&req).await.is_err());
    }
    // Has a made-up code.
    let fake = Code { host: addr, secret: "00".repeat(16) };
    assert!(net::join(&stranger, &fake, "x").await.is_err());

    // The person says no.
    let n = Node::new(&lan());
    assert!(n.join(&host, &code, "pc", false, false).await.is_err());
    // The code was used up by that, so it does not work a second time.
    assert!(tokio::time::timeout(Duration::from_secs(20), n.join(&host, &code, "pc", true, false)).await.unwrap().is_err());

    let Reply::Devices { devices } = host.call(Request::Devices).await.unwrap() else { panic!() };
    assert_eq!(devices.len(), 1);
    let Reply::Audit { entries } = host.call(Request::Audit { last: 100 }).await.unwrap() else { panic!() };
    assert!(entries.iter().any(|e| e.action == "refused") && entries.iter().any(|e| e.action == "pair_refused"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_removed_machine_is_cut_off_at_once() {
    let host = Node::host(&lan()).await;
    let pc = Node::member(&lan(), &host, "pc", true).await;
    pc.view().await;
    let Reply::Devices { devices } = host.call(Request::Devices).await.unwrap() else { panic!() };
    let gone = devices.iter().find(|d| d.name == "pc").unwrap().id.clone();
    host.call(Request::RemoveDevice { id: gone }).await.unwrap();
    assert!(pc.call(Request::Overview).await.is_err());
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert!(pc.call(Request::Overview).await.is_err());
    // The host itself always stays.
    let me = devices.iter().find(|d| d.name == "host").unwrap().id.clone();
    assert!(host.call(Request::RemoveDevice { id: me.clone() }).await.is_err());
    assert!(host.call(Request::SetDevice { id: me, owner: false, submit: true }).await.is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn only_owner_devices_may_let_others_in_or_approve() {
    let host = Node::host(&lan()).await;
    let laptop = Node::member(&lan(), &host, "laptop", true).await;
    let plain = Node::member(&lan(), &host, "plain", false).await;
    for req in [
        Request::PairOpen,
        Request::Devices,
        Request::Approvals,
        Request::Approve { key: "x".into() },
        Request::StopAll,
        Request::RemoveDevice { id: "x".into() },
        Request::SetDevice { id: "x".into(), owner: true, submit: true },
        Request::Audit { last: 1 },
    ] {
        let e = plain.call(req).await.unwrap_err().to_string();
        assert!(e.contains("owner") || e.contains("管理装置"), "{e}");
    }
    // Nobody is at the host: the new machine is let in from the laptop.
    let third = Node::member(&lan(), &laptop, "home-pc", false).await;
    third.view().await;
    let Reply::Devices { devices } = laptop.call(Request::Devices).await.unwrap() else { panic!() };
    assert_eq!(devices.iter().filter(|d| d.owner).count(), 2);

    // A machine that only works may not send any work.
    let id = devices.iter().find(|d| d.name == "plain").unwrap().id.clone();
    laptop.call(Request::SetDevice { id, owner: false, submit: false }).await.unwrap();
    let e = plain.call(Request::StartWork { title: "x".into(), project: "x".into(), branch: "x".into() }).await;
    assert!(e.is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_machine_cannot_touch_jobs_that_are_not_its_own() {
    let host = Node::host(&lan()).await;
    let pc = Node::member(&lan(), &host, "pc", false).await;
    let dir = host.project(&build("true"));
    let work = id(&host.run(dir.to_str().unwrap()).await);
    let job = host.view().await.works.iter().find(|w| w.id == work).unwrap().jobs[0].clone();
    let link = Link::remote(net::endpoint(crate::secret::machine_key(&pc.d.home).unwrap(), &lan(), false).await.unwrap(), pc.d.home.load().unwrap().host);
    for req in [
        Request::Source { id: job.clone() },
        Request::GetSource { id: job.clone(), hashes: vec![] },
        Request::Progress { id: job.clone(), progress: Progress::default() },
        Request::Finish { id: job.clone(), finish: Finish { ok: true, ..Default::default() } },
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
    let away = Setup { relay: url.to_string(), test_ca: true, relay_only: true };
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
