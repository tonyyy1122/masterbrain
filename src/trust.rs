//! Who may decide, send and work, proven by signatures rather than by the host's word.
//!
//! The host passes everything on, but it is only one computer, and whoever
//! controls it must not control the others through it. So there are three kinds
//! of signed notes, and every machine checks them for itself:
//!
//! - A **rule** is written by a control computer: this machine joins, that task is
//!   approved. Each names the one before it, so the list can only grow at its
//!   end, and a machine never goes back to an older one.
//! - An **order** is written by the machine that sends work: these tasks, on
//!   exactly these files.
//! - A **result** is written by the machine that did a job: these files came out.
//!
//! What this cannot stop is in docs/security.en.md.

use crate::blobs::safe_join;
use crate::config::{Home, read_json, write_json};
use crate::develop;
use crate::net::Link;
use crate::proto::*;
use crate::t;
use anyhow::{Context, Result, bail, ensure};
use iroh::{EndpointId, SecretKey, Signature};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashSet};
use std::path::Path;
use std::sync::Mutex;

/// An order is good for this long, so that old code cannot be run again for ever.
pub const ORDER_LIFETIME: u64 = 7 * 24 * 3600;
/// Clocks differ between computers. This much is let pass.
pub const CLOCK_SLACK: u64 = 24 * 3600;

pub fn sha(data: impl AsRef<[u8]>) -> String {
    data_encoding::HEXLOWER.encode(&Sha256::digest(data))
}

/// What a note is about. Signed with it, so one kind can never pass for another.
pub trait Note: Serialize + DeserializeOwned {
    const KIND: &'static str;
}
impl Note for Rule {
    const KIND: &'static str = "masterbrain rule 1";
}
impl Note for Order {
    const KIND: &'static str = "masterbrain order 1";
}
impl Note for Heard {
    const KIND: &'static str = "masterbrain heard 1";
}
impl Note for Settings {
    const KIND: &'static str = "masterbrain settings 1";
}
impl Note for Wanted {
    const KIND: &'static str = "masterbrain wanted version 1";
}
impl Note for Outcome {
    const KIND: &'static str = "masterbrain result 1";
}

impl Signed {
    pub fn new<T: Note>(key: &SecretKey, note: &T) -> Result<Signed> {
        Ok(Signed::text::<T>(key, serde_json::to_string(note)?))
    }

    /// Signs a note that is written down already, letter for letter.
    pub fn text<T: Note>(key: &SecretKey, body: String) -> Signed {
        let by = key.public().to_string();
        let sig = key.sign(Signed::bytes::<T>(&by, &body).as_bytes());
        Signed { sig: data_encoding::HEXLOWER.encode(&sig.to_bytes()), by, body }
    }

    fn bytes<T: Note>(by: &str, body: &str) -> String {
        format!("{}\n{by}\n{body}", T::KIND)
    }

    /// The content, if `by` really signed it.
    pub fn open<T: Note>(&self) -> Result<T> {
        let sig: Option<[u8; 64]> = data_encoding::HEXLOWER.decode(self.sig.as_bytes()).ok().and_then(|s| s.try_into().ok());
        let ok = self.by.parse::<EndpointId>().ok().zip(sig).is_some_and(|(id, sig)| {
            // One spelling only, as names are compared as text everywhere.
            id.to_string() == self.by && id.verify(Signed::bytes::<T>(&self.by, &self.body).as_bytes(), &Signature::from_bytes(&sig)).is_ok()
        });
        ensure!(ok, t!("簽名不對，內容可能被改過", "the signature is wrong; this may have been changed on the way"));
        Ok(serde_json::from_str(&self.body)?)
    }

    pub fn hash<T: Note>(&self) -> String {
        sha(Signed::bytes::<T>(&self.by, &self.body))
    }
}

/// Identifies exactly what the person agreed to. Any change makes a new key.
pub fn approval_key(project: &str, name: &str, task: &Task) -> String {
    sha(serde_json::to_vec(&(project, name, task)).unwrap_or_default())
}

/// Identifies a set of files for an order, whatever order they are listed in.
pub fn files_hash(files: &[FileRef]) -> Result<String> {
    let mut list: Vec<_> = files.iter().map(|f| (&f.path, &f.hash, f.exec)).collect();
    list.sort();
    ensure!(list.windows(2).all(|w| w[0].0 != w[1].0), "a file is listed twice");
    Ok(sha(serde_json::to_vec(&list)?))
}

/// The files that the next step works on: the ones before, with a step's results put in.
pub fn overlay(mut files: Vec<FileRef>, done: &Outcome, task: &Task) -> Result<Vec<FileRef>> {
    check_outcome(done, task)?;
    let gone: HashSet<&str> = done.deleted.iter().map(String::as_str).chain(done.outputs.iter().map(|f| f.path.as_str())).collect();
    files.retain(|f| !gone.contains(f.path.as_str()));
    files.extend(done.outputs.iter().cloned());
    Ok(files)
}

/// Results come from another machine. Whatever it says, they stay inside the
/// folder and off the files that steer git, masterbrain or an AI tool. A build
/// brings back only what was approved as its output, so it cannot replace the
/// project's own files for the step after it.
pub fn check_outcome(done: &Outcome, task: &Task) -> Result<()> {
    let kind = task.kind;
    let mut may = task.outputs.clone();
    if kind == Kind::VmTest {
        may.push(crate::guest::SCREENSHOT.into());
        may.extend(task.vm.iter().flat_map(|v| &v.copy_out).map(|c| c.to.clone()));
    }
    let may = crate::project::patterns(&may)?;
    ensure!(kind == Kind::Develop || done.deleted.is_empty(), "only a development session may remove files");
    for p in done.outputs.iter().map(|f| &f.path).chain(&done.deleted) {
        safe_join(Path::new("/x"), p)?;
        ensure!(
            kind != Kind::Develop || !develop::off_limits(p),
            t!("結果裡有不能改的檔案，沒有採用：{}", "the result was not taken: it changes a file that is off limits: {}", p)
        );
    }
    for f in done.outputs.iter().filter(|_| kind != Kind::Develop) {
        ensure!(may.is_match(&f.path), t!("結果裡有沒核准要帶回的檔案：{}", "the result has a file that was not approved as an output: {}", f.path));
    }
    files_hash(&done.outputs).map(drop)
}

/// Whether a machine on this version goes by `Rules::keeps_to_itself`.
pub fn aware(version: &str) -> bool {
    version == "0.5.0" || crate::release::newer(version, "0.5.0")
}

/// What the rules so far add up to.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Rules {
    /// The hash of the first rule. Names this group of machines.
    pub group: String,
    pub host: String,
    pub seq: u64,
    /// The hash of the latest rule.
    pub head: String,
    pub members: BTreeMap<String, Device>,
    pub approved: BTreeMap<String, Approved>,
}

impl Rules {
    /// The first rule, written by the machine that becomes the host.
    pub fn found(key: &SecretKey, name: &str, os: &str) -> Result<Signed> {
        Signed::new(key, &Rule { seq: 0, prev: String::new(), at: now(), change: Change::Start { name: name.into(), os: os.into() } })
    }

    /// Reads a list from its beginning. Whoever calls this has to know from
    /// elsewhere that it is the right list.
    pub fn read(list: &[Signed]) -> Result<Rules> {
        let (first, rest) = list.split_first().context("no rules")?;
        let r: Rule = first.open()?;
        let Change::Start { name, os } = r.change else { bail!("the first rule is not a start") };
        ensure!(r.seq == 0 && r.prev.is_empty(), "the first rule is not a start");
        let me = Device { id: first.by.clone(), name, os, owner: true, submit: true, work: true, paired: r.at };
        let hash = first.hash::<Rule>();
        let mut rules =
            Rules { group: hash.clone(), host: first.by.clone(), seq: 0, head: hash, members: [(first.by.clone(), me)].into(), approved: BTreeMap::new() };
        for s in rest {
            rules.add(s)?;
        }
        Ok(rules)
    }

    /// Takes the next rule, or leaves everything as it was.
    pub fn add(&mut self, s: &Signed) -> Result<Change> {
        let r: Rule = s.open()?;
        ensure!(r.seq == self.seq + 1 && r.prev == self.head, "this rule does not follow the last one");
        ensure!(self.owner(&s.by), t!("只有指揮電腦能改", "only a control computer may change this"));
        let mut next = self.clone();
        match &r.change {
            Change::Start { .. } => bail!("a second start"),
            Change::Device { device } => {
                ensure!(device.id.parse::<EndpointId>().is_ok_and(|i| i.to_string() == device.id), "bad machine id");
                ensure!(next.members.values().all(|m| m.id == device.id || m.name != device.name), "that name is taken");
                next.members.insert(device.id.clone(), device.clone());
            }
            Change::Remove { id } => {
                ensure!(*id != self.host, t!("主機不能移除", "the host cannot be removed"));
                next.members.remove(id).context("no such device")?;
            }
            Change::Approve { key, project, name } => {
                let a = Approved { at: r.at, by: s.by.clone(), project: project.clone(), name: name.clone() };
                next.approved.insert(key.clone(), a);
            }
            Change::Unapprove { key } => drop(next.approved.remove(key).context("no such approval")?),
        }
        ensure!(next.members.values().any(|m| m.owner), t!("至少要留一台指揮電腦", "at least one control computer has to stay"));
        (next.seq, next.head) = (r.seq, s.hash::<Rule>());
        *self = next;
        Ok(r.change)
    }

    pub fn write(&self, key: &SecretKey, change: Change) -> Result<Signed> {
        Signed::new(key, &Rule { seq: self.seq + 1, prev: self.head.clone(), at: now(), change })
    }

    pub fn owner(&self, id: &str) -> bool {
        self.members.get(id).is_some_and(|m| m.owner)
    }

    pub fn may_send(&self, id: &str) -> bool {
        self.members.get(id).is_some_and(|m| m.owner || m.submit)
    }

    /// An order from a machine that may send work, and not too old if `time` is given.
    pub fn check_order(&self, s: &Signed, time: Option<u64>) -> Result<Order> {
        let o: Order = s.open()?;
        ensure!(self.may_send(&s.by), t!("送出這個工作的電腦沒有送出工作的權限", "the machine that sent this work may not send any"));
        ensure!(o.group == self.group, "that order is for another group of machines");
        ensure!(!o.chain.is_empty() && o.chain.len() <= 20, "nothing to run");
        if let Some(time) = time {
            ensure!(
                o.at <= time + CLOCK_SLACK && time <= o.at + ORDER_LIFETIME,
                t!(
                    "這個工作送出超過 7 天了（或兩台電腦的時間差太多），請重新送一次",
                    "this work was sent more than 7 days ago, or the clocks of the two machines differ too much; send it again"
                )
            );
        }
        Ok(o)
    }

    /// One step of an order, if a control computer has approved exactly that.
    pub fn check_step<'a>(&self, o: &'a Order, index: usize) -> Result<&'a ChainItem> {
        let item = o.chain.get(index).context("no such step")?;
        ensure!(
            self.approved.contains_key(&approval_key(&o.project, &item.name, &item.task)),
            t!("沒有指揮電腦核准過這個任務，這台電腦不執行", "no control computer has approved this task, so this machine will not run it")
        );
        Ok(item)
    }

    /// Members that have not said yet that they know the latest rule.
    pub fn behind(&self, heard: &[Signed]) -> Vec<String> {
        let knows = |id: &str| heard.iter().filter(|s| s.by == id).any(|s| s.open::<Heard>().is_ok_and(|h| h.group == self.group && h.seq >= self.seq));
        self.members.values().filter(|m| m.work && !knows(&m.id)).map(|m| m.name.clone()).collect()
    }

    /// What a machine of this group says came out of one step of an order.
    pub fn check_result(&self, order: &Signed, o: &Order, index: usize, s: &Signed) -> Result<Outcome> {
        let r: Outcome = s.open()?;
        ensure!(
            self.members.get(&s.by).is_some_and(|m| m.work),
            t!("結果來自不能執行工作或已移除的電腦", "the result is from a machine that may not do work or was removed")
        );
        // That goes into the project itself.
        ensure!(
            !self.keeps_to_itself(&s.by) || o.chain.get(index).is_some_and(|c| c.task.kind != Kind::Develop),
            t!("主機不能核准，所以不採用它寫的程式碼", "the host may not approve, so code that it writes is not taken")
        );
        ensure!(r.order == order.hash::<Order>() && r.index == index, "that result belongs to other work");
        check_outcome(&r, &o.chain.get(index).context("no such step")?.task)?;
        Ok(r)
    }

    /// Members that have not said themselves that they know not to go on with what
    /// such a host made (see `keeps_to_itself`), which they do since 0.5.
    pub fn unaware(&self, heard: &[Signed]) -> Vec<String> {
        let knows = |id: &str| heard.iter().filter(|s| s.by == id).any(|s| s.open::<Heard>().is_ok_and(|h| h.group == self.group && aware(&h.version)));
        self.members.values().filter(|m| m.work && !knows(&m.id)).map(|m| m.name.clone()).collect()
    }

    /// A host that does work but may not approve. It also chooses who does what, so
    /// whoever has broken into it could give itself every build, and pass programs
    /// of their own on as the result. No other machine goes on with what it made.
    pub fn keeps_to_itself(&self, id: &str) -> bool {
        id == self.host && !self.owner(id)
    }

    /// The files for a step, worked out from the order and the results before it,
    /// for the machine `me` to go on with.
    pub fn files_for(&self, order: &Signed, o: &Order, index: usize, files: Vec<FileRef>, results: &[Signed], me: &str) -> Result<Vec<FileRef>> {
        ensure!(files_hash(&files)? == o.files, t!("檔案和送出時簽名的不一樣", "the files are not the ones that were signed when this was sent"));
        ensure!(results.len() == index, "results are missing");
        let mut files = files;
        for (i, s) in results.iter().enumerate() {
            let r = self.check_result(order, o, i, s)?;
            ensure!(
                s.by == me || !self.keeps_to_itself(&s.by),
                t!(
                    "前一步是主機做的，而主機不能核准，所以別台電腦不接著做",
                    "the step before was done by the host, which may not approve, so no other machine goes on with it"
                )
            );
            ensure!(r.ok, "an earlier step did not succeed");
            files = overlay(files, &r, &o.chain[i].task)?;
        }
        Ok(files)
    }
}

/// The rules as this machine knows them, kept between runs.
pub struct Trust {
    home: Home,
    rules: Mutex<Option<Rules>>,
}

const FILE: &str = "rules.json";

impl Trust {
    pub fn open(home: &Home) -> Result<Trust> {
        Ok(Trust { rules: Mutex::new(read_json(&home.path(FILE))?), home: home.clone() })
    }

    pub fn get(&self) -> Result<Rules> {
        self.rules.lock().unwrap().clone().context(t!("這台電腦要重新配對", "this machine has to be paired again"))
    }

    pub fn set(&self, new: Option<Rules>) -> Result<()> {
        let mut rules = self.rules.lock().unwrap();
        match &new {
            Some(r) => write_json(&self.home.path(FILE), r)?,
            None => drop(std::fs::remove_file(self.home.path(FILE))),
        }
        *rules = new;
        Ok(())
    }

    /// Fetches rules that are new and checks each. Never goes back.
    pub async fn catch_up(&self, link: &Link) -> Result<Rules> {
        loop {
            let after = self.get()?.seq;
            let Reply::Rules { rules: list, seq } = link.call(&Request::Rules { after }).await? else { bail!("unexpected reply") };
            ensure!(
                seq >= after,
                t!("主機的記錄比這台電腦知道的還舊，先不接工作", "the host's records are older than what this machine has seen; no work is taken")
            );
            ensure!(seq == after || !list.is_empty(), "the host holds rules back");
            let mut rules = self.rules.lock().unwrap();
            let mine = rules.as_mut().context("not paired")?;
            let before = mine.seq;
            for s in &list {
                // Another call may have brought some of them in meanwhile.
                if s.open::<Rule>()?.seq > mine.seq {
                    mine.add(s)?;
                }
            }
            ensure!(mine.seq != before || list.is_empty() || mine.seq >= seq, "the host sends old rules again");
            if mine.seq != before {
                write_json(&self.home.path(FILE), mine)?;
            }
            if mine.seq >= seq {
                return Ok(mine.clone());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dev(key: &SecretKey, name: &str, owner: bool, submit: bool) -> Change {
        Change::Device { device: Device { id: key.public().to_string(), name: name.into(), os: "windows".into(), owner, submit, work: true, paired: 1 } }
    }
    fn step(program: &str) -> ChainItem {
        let run = Step { name: "s".into(), run: vec![program.into()], ..Default::default() };
        let needs = Needs { memory_mb: 1, ..Default::default() };
        ChainItem {
            name: "build".into(),
            task: Task { kind: Kind::Build, needs, steps: vec![run], outputs: vec![], reuse: vec![], timeout_minutes: 0, vm: None, develop: None },
        }
    }
    fn file(path: &str, c: char) -> FileRef {
        FileRef { path: path.into(), hash: c.to_string().repeat(64), size: 1, exec: false }
    }

    struct Group {
        host: SecretKey,
        laptop: SecretKey,
        pc: SecretKey,
        list: Vec<Signed>,
        rules: Rules,
    }
    impl Group {
        fn new() -> Group {
            let k = SecretKey::generate;
            let (host, laptop, pc) = (k(), k(), k());
            let list = vec![Rules::found(&host, "host", "macos").unwrap()];
            let mut g = Group { rules: Rules::read(&list).unwrap(), list, host, laptop, pc };
            let (l, p) = (dev(&g.laptop, "laptop", true, true), dev(&g.pc, "pc", false, false));
            g.change(&g.host.clone(), l).unwrap();
            g.change(&g.laptop.clone(), p).unwrap();
            g
        }
        fn change(&mut self, by: &SecretKey, c: Change) -> Result<()> {
            let s = self.rules.write(by, c)?;
            self.rules.add(&s)?;
            self.list.push(s);
            Ok(())
        }
        fn approve(&self, item: &ChainItem) -> Change {
            Change::Approve { key: approval_key("erp", &item.name, &item.task), project: "erp".into(), name: item.name.clone() }
        }
        fn order(&self, by: &SecretKey, files: &[FileRef], chain: Vec<ChainItem>, at: u64) -> Signed {
            let o = Order {
                group: self.rules.group.clone(),
                at,
                nonce: "n".into(),
                project: "erp".into(),
                chain,
                files: files_hash(files).unwrap(),
                instruction: String::new(),
                full: true,
            };
            Signed::new(by, &o).unwrap()
        }
    }

    #[test]
    fn only_owner_devices_can_add_rules() {
        let mut g = Group::new();
        let (pc, laptop, host) = (g.pc.clone(), g.laptop.clone(), g.host.clone());
        let yes = g.approve(&step("make"));
        assert!(g.change(&pc, yes.clone()).is_err(), "a plain machine approves");
        assert!(g.change(&pc, dev(&pc, "pc", true, true)).is_err(), "a plain machine makes itself an owner");
        assert!(g.change(&SecretKey::generate(), yes.clone()).is_err(), "a stranger approves");
        g.change(&laptop, yes.clone()).unwrap();
        // The host steps back: from here on its key decides nothing.
        g.change(&laptop, dev(&host, "host", false, false)).unwrap();
        assert!(g.change(&host, yes).is_err());
        assert!(g.change(&host, dev(&host, "host", true, true)).is_err());
        // The last owner has to stay, and the host cannot be removed.
        assert!(g.change(&laptop, dev(&laptop, "laptop", false, true)).is_err());
        assert!(g.change(&laptop, Change::Remove { id: laptop.public().to_string() }).is_err());
        assert!(g.change(&laptop, Change::Remove { id: host.public().to_string() }).is_err());
        assert_eq!(Rules::read(&g.list).unwrap(), g.rules);
    }

    #[test]
    fn rules_cannot_be_dropped_swapped_changed_or_replayed() {
        let mut g = Group::new();
        let laptop = g.laptop.clone();
        g.change(&laptop, g.approve(&step("make"))).unwrap();
        g.change(&laptop, g.approve(&step("nmake"))).unwrap();
        g.change(&laptop, Change::Remove { id: g.pc.public().to_string() }).unwrap();
        for i in 0..g.list.len() - 1 {
            let mut l = g.list.clone();
            l.remove(i);
            assert!(Rules::read(&l).is_err(), "rule {i} left out");
            let mut l = g.list.clone();
            l.swap(i, i + 1);
            assert!(Rules::read(&l).is_err(), "rules {i} and {} swapped", i + 1);
        }
        let mut l = g.list.clone();
        l.push(g.list[1].clone());
        assert!(Rules::read(&l).is_err(), "an old rule again");
        let mut l = g.list.clone();
        l[2].body = l[2].body.replace("\"owner\":false", "\"owner\":true");
        assert!(l[2].body != g.list[2].body && Rules::read(&l).is_err(), "a rule changed");
        let mut l = g.list.clone();
        l[1].by = g.host.public().to_string().to_uppercase();
        assert!(Rules::read(&l).is_err(), "another spelling of the signer");
    }

    #[test]
    fn a_note_of_one_kind_is_not_taken_for_another() {
        let g = Group::new();
        let s = g.order(&g.laptop, &[], vec![step("make")], now());
        assert!(s.open::<Order>().is_ok() && s.open::<Rule>().is_err() && s.open::<Outcome>().is_err());
    }

    #[test]
    fn an_order_must_be_from_a_sender_recent_approved_and_unchanged() {
        let mut g = Group::new();
        let (laptop, item, files) = (g.laptop.clone(), step("make"), vec![file("a.cs", 'a')]);
        let s = g.order(&laptop, &files, vec![item.clone()], now());
        let o = g.rules.check_order(&s, Some(now())).unwrap();
        assert!(g.rules.check_step(&o, 0).is_err(), "nobody has approved it yet");
        g.change(&laptop, g.approve(&item)).unwrap();
        g.rules.check_step(&o, 0).unwrap();
        assert!(g.rules.check_step(&o, 1).is_err());

        // Other content under an approved name.
        let other = g.order(&laptop, &files, vec![step("evil")], now());
        assert!(g.rules.check_step(&g.rules.check_order(&other, None).unwrap(), 0).is_err());
        // Other files under a good order.
        assert!(g.rules.files_for(&s, &o, 0, files.clone(), &[], "me").is_ok());
        assert!(g.rules.files_for(&s, &o, 0, vec![file("a.cs", 'b')], &[], "me").is_err());
        assert!(g.rules.files_for(&s, &o, 0, vec![], &[], "me").is_err());
        // The host cannot write orders for others, and a machine that only works cannot send any.
        assert!(g.rules.check_order(&g.order(&g.pc, &files, vec![item.clone()], now()), None).is_err());
        let mut lie = g.order(&g.pc, &files, vec![item.clone()], now());
        lie.by = laptop.public().to_string();
        assert!(g.rules.check_order(&lie, None).is_err());
        // Old ones run out, and so do ones from another group.
        let old = g.order(&laptop, &files, vec![item.clone()], now() - ORDER_LIFETIME - 10);
        assert!(g.rules.check_order(&old, Some(now())).is_err() && g.rules.check_order(&old, None).is_ok());
        assert!(Group::new().rules.check_order(&s, None).is_err());

        // Taken back, and the sender removed.
        g.change(&laptop, Change::Unapprove { key: approval_key("erp", "build", &item.task) }).unwrap();
        assert!(g.rules.check_step(&o, 0).is_err());
        let host = g.host.clone();
        g.change(&host, Change::Remove { id: laptop.public().to_string() }).unwrap();
        assert!(g.rules.check_order(&s, None).is_err());
    }

    #[test]
    fn results_are_bound_to_their_order_and_step() {
        let g = Group::new();
        let files = vec![file("a.cs", 'a'), file("b.cs", 'b')];
        let mut develop = step("");
        (develop.task.kind, develop.task.steps) = (Kind::Develop, vec![]);
        let s = g.order(&g.laptop, &files, vec![develop, step("make")], now());
        let o: Order = s.open().unwrap();
        let result = |by: &SecretKey, index: usize, ok: bool, outputs: Vec<FileRef>, deleted: &[&str]| {
            let deleted = deleted.iter().map(|d| d.to_string()).collect();
            Signed::new(by, &Outcome { order: s.hash::<Order>(), index, ok, outputs, deleted }).unwrap()
        };
        let good = result(&g.pc, 0, true, vec![file("a.cs", 'c')], &["b.cs"]);
        assert_eq!(g.rules.files_for(&s, &o, 1, files.clone(), &[good], "me").unwrap(), [file("a.cs", 'c')]);
        for (why, r) in [
            ("a stranger's", result(&SecretKey::generate(), 0, true, vec![], &[])),
            ("another step's", result(&g.pc, 1, true, vec![], &[])),
            ("a failure", result(&g.pc, 0, false, vec![], &[])),
            ("outside the folder", result(&g.pc, 0, true, vec![file("../a", 'c')], &[])),
            ("git's own file", result(&g.pc, 0, true, vec![file(".git", 'c')], &[])),
            ("hooks", result(&g.pc, 0, true, vec![file(".husky/pre-commit", 'c')], &[])),
            ("the project's settings", result(&g.pc, 0, true, vec![], &["masterbrain.toml"])),
        ] {
            assert!(g.rules.files_for(&s, &o, 1, files.clone(), &[r], "me").is_err(), "{why}");
        }
        assert!(g.rules.files_for(&s, &o, 1, files.clone(), &[], "me").is_err(), "no result at all");
        // A host that was told to do no work cannot hand in results either.
        let mut g = g;
        let forged = result(&g.host, 0, true, vec![file("a.cs", 'c')], &[]);
        assert!(g.rules.files_for(&s, &o, 1, files.clone(), std::slice::from_ref(&forged), "me").is_ok());
        let mut host = g.rules.members[&g.rules.host].clone();
        (host.owner, host.submit, host.work) = (false, false, false);
        let laptop = g.laptop.clone();
        g.change(&laptop, Change::Device { device: host }).unwrap();
        assert!(g.rules.files_for(&s, &o, 1, files.clone(), &[forged], "me").is_err());
        // One that works but may not approve goes on with its own builds, and nobody
        // else does. Code that it writes is not taken at all.
        let s = g.order(&g.laptop, &files, vec![step("make"), step("check")], now());
        let o: Order = s.open().unwrap();
        let made = |by: &SecretKey| Signed::new(by, &Outcome { order: s.hash::<Order>(), index: 0, ok: true, outputs: vec![], deleted: vec![] }).unwrap();
        let mut host = g.rules.members[&g.rules.host].clone();
        host.work = true;
        g.change(&laptop, Change::Device { device: host }).unwrap();
        let (id, by_host) = (g.rules.host.clone(), made(&g.host));
        let go_on = |r: &Signed, me: &str| g.rules.files_for(&s, &o, 1, files.clone(), std::slice::from_ref(r), me).is_ok();
        assert!(go_on(&by_host, &id) && !go_on(&by_host, "me") && go_on(&made(&g.pc), &id));
        let mut develop = step("");
        (develop.task.kind, develop.task.steps) = (Kind::Develop, vec![]);
        let d = g.order(&g.laptop, &files, vec![develop], now());
        let wrote = |by: &SecretKey| Signed::new(by, &Outcome { order: d.hash::<Order>(), index: 0, ok: true, outputs: vec![], deleted: vec![] }).unwrap();
        assert!(g.rules.check_result(&d, &d.open().unwrap(), 0, &wrote(&g.host)).is_err());
        assert!(g.rules.check_result(&d, &d.open().unwrap(), 0, &wrote(&g.pc)).is_ok());
    }

    #[test]
    fn a_build_brings_back_only_what_was_approved() {
        let mut t = step("make").task;
        t.outputs = vec!["out/**".into()];
        let done = |p: &str| Outcome { order: String::new(), index: 0, ok: true, outputs: vec![file(p, 'a')], deleted: vec![] };
        assert!(check_outcome(&done("out/a.dll"), &t).is_ok());
        for bad in ["check.sh", "src/out/../x", "masterbrain.toml"] {
            assert!(check_outcome(&done(bad), &t).is_err(), "{bad}");
        }
        (t.kind, t.outputs) = (Kind::VmTest, vec![]);
        assert!(check_outcome(&done(crate::guest::SCREENSHOT), &t).is_ok() && check_outcome(&done("a"), &t).is_err());
    }

    #[test]
    fn who_has_not_heard_yet_is_known() {
        let mut g = Group::new();
        let say = |g: &Group, k: &SecretKey| {
            Signed::new(k, &Heard { group: g.rules.group.clone(), seq: g.rules.seq, set: String::new(), version: String::new() }).unwrap()
        };
        let old = [say(&g, &g.host), say(&g, &g.laptop), say(&g, &g.pc)];
        assert!(g.rules.behind(&old).is_empty());
        let laptop = g.laptop.clone();
        g.change(&laptop, g.approve(&step("make"))).unwrap();
        assert_eq!(g.rules.behind(&old).len(), 3);
        // The host cannot say it for them.
        let mut lie = say(&g, &g.host);
        lie.by = g.pc.public().to_string();
        assert_eq!(g.rules.behind(&[say(&g, &g.laptop), lie]).len(), 2);
        // The same for what each machine runs.
        let runs = |k: &SecretKey, v: &str| Signed::new(k, &Heard { group: g.rules.group.clone(), seq: 0, set: String::new(), version: v.into() }).unwrap();
        let mut all = vec![runs(&g.host, "0.5.0"), runs(&g.laptop, "0.10.1"), runs(&g.host, "9.0.0")];
        all[2].by = g.pc.public().to_string();
        assert_eq!(g.rules.unaware(&all), [g.rules.members[&g.pc.public().to_string()].name.clone()]);
        all.push(runs(&g.pc, ""));
        assert_eq!(g.rules.unaware(&all).len(), 1);
        all.push(runs(&g.pc, "0.5.0"));
        assert!(g.rules.unaware(&all).is_empty());
    }
}
