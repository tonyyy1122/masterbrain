//! Settings that a control computer makes on this machine from afar.
//!
//! What a machine may be used for is up to the person who sits at it. They can
//! hand that over, by a tick on this machine's own page. From then on a control
//! computer may sign a note (`Settings`) that says what to change, and the host
//! passes it on. This machine checks for itself that a control computer signed
//! it, that it is meant for this machine, and that it is newer than the last one.
//! The host can hold a note back, but not write one or bring an old one again.
//!
//! The tick itself, and anything with a password in it, can only be changed here.

use crate::config::{Config, Home, read_json, write_json};
use crate::proto::*;
use crate::t;
use crate::trust::{CLOCK_SLACK, ORDER_LIFETIME, Rules};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

const FILE: &str = "remote.json";
/// Far more than a note is ever long.
const MAX: usize = 8 * 1024;

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Kept {
    group: String,
    /// The highest number from each control computer. Those of one that has been
    /// taken off the list no longer count, so that it cannot hold anything up.
    seqs: BTreeMap<String, u64>,
    /// The last note that was looked at, and the last one that was gone by.
    seen: String,
    pub done: String,
    /// Who made the last change, and when it was made, for showing.
    pub by: String,
    pub at: u64,
    pub error: String,
    /// No note from before this counts any more, also not one from a control
    /// computer whose numbers were forgotten because another one was removed.
    floor: u64,
}

/// At a control computer: the last note that it has sent to each machine. What the
/// host says was sent last could be an old one.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct Sent {
    note: String,
    seq: u64,
}

const SENT: &str = "sent.json";

pub fn kept(home: &Home) -> Kept {
    read_json(&home.path(FILE)).ok().flatten().unwrap_or_default()
}

pub fn view(home: &Home, config: &Config) -> RemoteView {
    let k = kept(home);
    RemoteView { on: config.remote, seen: k.seen, error: k.error }
}

/// Reads a note and checks all that the host and the machine it is for both can.
pub fn read(note: &Signed, rules: &Rules) -> Result<Settings> {
    ensure!(note.body.len() <= MAX, "too much at once");
    ensure!(rules.owner(&note.by), t!("只有指揮電腦能設定別的電腦", "only a control computer may set up another"));
    let s: Settings = note.open()?;
    ensure!(s.group == rules.group, "those settings are for another group of machines");
    // One from before it was paired is about a time that is over.
    let paired = rules.members.get(&s.to).context("no such device")?.paired;
    ensure!(s.at >= paired, t!("這個設定是配對之前的", "these settings are from before this machine was paired"));
    ensure!(
        s.at <= now() + CLOCK_SLACK && now() <= s.at + ORDER_LIFETIME,
        t!(
            "這個設定是 7 天前改的（或兩台電腦的時間差太多），請再改一次",
            "these settings were made more than 7 days ago, or the clocks of the two machines differ too much; make them again"
        )
    );
    s.set.check()?;
    Ok(s)
}

/// Goes by a note that the host has passed on. Says whether anything was new.
pub fn take(home: &Home, note: &Signed, rules: &Rules, me: &str) -> Result<bool> {
    let mut k = kept(home);
    let name = note.hash::<Settings>();
    if k.seen == name {
        return Ok(false);
    }
    if k.group != rules.group {
        k = Kept { group: rules.group.clone(), ..Default::default() };
    }
    let allowed = || -> Result<Settings> {
        let s = read(note, rules)?;
        ensure!(s.to == me, "those settings are for another machine");
        let last = k.seqs.iter().filter(|(by, _)| rules.owner(by)).map(|(_, n)| *n).max().unwrap_or(0);
        ensure!(s.seq > last && s.at >= k.floor, "those settings are older than the last ones");
        ensure!(home.load()?.remote, t!("這台電腦沒有允許從別台設定", "this machine does not let others set it up"));
        Ok(s)
    };
    let s = match allowed() {
        Ok(s) => s,
        Err(e) => {
            // Noted, so that it is not sent here again and again.
            (k.seen, k.error) = (name, format!("{e:#}"));
            write_json(&home.path(FILE), &k)?;
            return Ok(true);
        }
    };
    // Its number is used up before anything is changed, so it counts once at most.
    k.seqs.insert(note.by.clone(), s.seq);
    k.floor = k.floor.max(s.at.min(now()));
    write_json(&home.path(FILE), &k)?;
    let done = apply(home, &s.set, me);
    k.seen = name.clone();
    k.error = done.as_ref().err().map(|e| format!("{e:#}")).unwrap_or_default();
    k.by = rules.members.get(&note.by).map(|m| m.name.clone()).unwrap_or_default();
    k.at = s.at;
    if done.is_ok() {
        k.done = name;
    }
    write_json(&home.path(FILE), &k)?;
    Ok(true)
}

/// Makes these changes here, for the person at this machine or for a note.
pub fn apply(home: &Home, set: &Set, me: &str) -> Result<()> {
    set.check()?;
    // First what is wrong with the request itself, so that all of it is done or nothing.
    if let Some(name) = &set.install {
        crate::install::check(name)?;
    }
    if let Some(d) = &set.work_disk {
        // Only one of the disks that this machine lists itself.
        crate::disks::choose(home, d, me)?;
    }
    home.update(|c| {
        set.put_on(&mut c.grants);
        Ok(())
    })?;
    // Last, because another one may be going in just now. That is no reason to lose the rest.
    match &set.install {
        Some(name) => crate::install::start(home, name),
        None => Ok(()),
    }
}

/// Forgets who set what, when this machine leaves its group.
pub fn forget(home: &Home) {
    for f in [FILE, SENT] {
        let _ = std::fs::remove_file(home.path(f));
    }
}

/// What was sent to other machines and has not come into force there, for the
/// page of a control computer. Each machine signs what it goes by, so the host
/// cannot say that a change has arrived when it has not.
pub fn waiting(o: &Overview, rules: &Rules) -> BTreeMap<String, Waiting> {
    let mut out = BTreeMap::new();
    for note in &o.settings {
        let Ok(s) = note.open::<Settings>() else { continue };
        let name = note.hash::<Settings>();
        let arrived = |h: &Signed| h.by == s.to && h.open::<Heard>().is_ok_and(|h| h.group == rules.group && h.set == name);
        if s.group != rules.group || o.heard.iter().any(arrived) {
            continue;
        }
        let said = o.machines.iter().find(|m| m.id == s.to).map(|m| &m.resources.remote).filter(|r| r.seen == name);
        let error = match (read(note, rules), said) {
            (Err(e), _) => format!("{e:#}"),
            (_, Some(r)) => r.error.clone(),
            _ => String::new(),
        };
        out.insert(s.to.clone(), Waiting { name, by: note.by.clone(), set: s.set, over: said.is_some() || !error.is_empty(), error });
    }
    out
}

#[derive(Debug, Clone, Serialize)]
pub struct Waiting {
    #[serde(skip)]
    name: String,
    pub by: String,
    pub set: Set,
    /// The machine has turned it down, or cannot take it any more.
    pub over: bool,
    pub error: String,
}

/// Signs the next note for a machine. What the last one from here asked for and has
/// not arrived yet is asked for again, because each takes the place of the one before.
pub fn next(home: &Home, key: &iroh::SecretKey, o: &Overview, rules: &Rules, to: &str, set: Set) -> Result<Signed> {
    let machine = |id: &str| o.machines.iter().find(|m| m.id == id).context("no such device");
    let m = machine(to)?;
    ensure!(
        crate::trust::aware(&machine(&rules.host)?.resources.version),
        t!("主機要先更新到 0.5 版，才能從這裡設定別台", "the host needs version 0.5 before others can be set up from here")
    );
    ensure!(
        m.resources.remote.on,
        t!("{} 還沒有允許從這裡設定，要先在它自己的頁面打開", "{} does not let you set it up from here yet; turn that on on its own page first", m.name)
    );
    let mut sent: BTreeMap<String, Sent> = read_json(&home.path(SENT)).ok().flatten().unwrap_or_default();
    let last = sent.get(to).cloned().unwrap_or_default();
    let mut all = set;
    if let Some(w) = waiting(o, rules).remove(to).filter(|w| !w.over) {
        if w.name == last.note {
            // Only one at a time can be asked for, and the first is not to be lost.
            if let (Some(a), Some(b)) = (&w.set.install, &all.install) {
                ensure!(a == b, t!("上一個工具還沒開始裝，等一下再裝這個", "the last tool has not begun to install yet; wait for that first"));
            }
            all = all.over(w.set);
        } else {
            let by = rules.members.get(&w.by).map_or("?", |m| &m.name);
            ensure!(
                w.by == key.public().to_string(),
                t!("{} 剛改的設定還沒送到 {}，等它收到再改", "what {} has set has not reached {} yet; wait for that first", by, m.name)
            );
        }
    }
    let before = o.settings.iter().filter(|n| rules.owner(&n.by)).filter_map(|n| n.open::<Settings>().ok());
    let before = before.filter(|s| s.to == to && s.group == rules.group && s.at <= now() + CLOCK_SLACK).max_by_key(|s| s.seq);
    let (seq, at) = before.map_or((0, 0), |s| (s.seq, s.at));
    // Not before the pairing by a slow clock either.
    let paired = rules.members.get(to).map_or(0, |d| d.paired);
    // Also above the clock, in case the host has lost the last one.
    let s =
        Settings { group: rules.group.clone(), to: to.into(), seq: seq.max(last.seq).saturating_add(1).max(now()), at: now().max(at).max(paired), set: all };
    let note = Signed::new(key, &s)?;
    sent.insert(to.into(), Sent { note: note.hash::<Settings>(), seq: s.seq });
    write_json(&home.path(SENT), &sent)?;
    Ok(note)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::temp;
    use iroh::SecretKey;

    struct Two {
        rules: Rules,
        owner: SecretKey,
        me: String,
        home: Home,
        _dir: crate::testutil::Temp,
    }

    fn two() -> Two {
        let (owner, me) = (SecretKey::generate(), SecretKey::generate().public().to_string());
        let mut rules = Rules::read(&[Rules::found(&owner, "host", "linux").unwrap()]).unwrap();
        let device = Device { id: me.clone(), name: "pc".into(), os: "linux".into(), owner: false, submit: false, work: true, paired: 1 };
        let rule = rules.write(&owner, Change::Device { device }).unwrap();
        rules.add(&rule).unwrap();
        let dir = temp();
        let home = Home::at(dir.path().into()).unwrap();
        Two { rules, owner, me, home, _dir: dir }
    }

    impl Two {
        fn rule(&mut self, change: Change) {
            let rule = self.rules.write(&self.owner, change).unwrap();
            self.rules.add(&rule).unwrap();
        }
        fn on(&self, yes: bool) {
            self.home
                .update(|c| {
                    c.remote = yes;
                    Ok(())
                })
                .unwrap();
        }
        fn note(&self, seq: u64, set: Set) -> Settings {
            Settings { group: self.rules.group.clone(), to: self.me.clone(), seq, at: now(), set }
        }
        fn send(&self, by: &SecretKey, s: &Settings) -> String {
            take(&self.home, &Signed::new(by, s).unwrap(), &self.rules, &self.me).unwrap();
            kept(&self.home).error
        }
        fn builds(&self) -> bool {
            self.home.load().unwrap().grants.build
        }
    }

    fn build(yes: bool) -> Set {
        Set { build: Some(yes), ..Default::default() }
    }

    #[test]
    fn only_what_a_control_computer_signed_for_this_machine_counts() {
        let t = two();
        let early = t.note(1, build(true));
        assert_ne!(t.send(&t.owner, &early), "");
        assert!(!t.builds(), "nobody has allowed it here");
        t.on(true);
        t.send(&t.owner, &early);
        assert!(!t.builds(), "what was turned down is not looked at again");
        let bad = |s: Settings, by: &SecretKey, why: &str| {
            assert_ne!(t.send(by, &s), "", "{why}");
            assert!(!t.builds(), "{why}");
        };
        bad(t.note(10, build(true)), &SecretKey::generate(), "a stranger");
        bad(Settings { to: t.owner.public().to_string(), ..t.note(11, build(true)) }, &t.owner, "for another machine");
        bad(Settings { group: "x".into(), ..t.note(12, build(true)) }, &t.owner, "for another group");
        bad(Settings { at: now() - ORDER_LIFETIME - 60, ..t.note(13, build(true)) }, &t.owner, "too old");
        bad(Settings { at: now() + CLOCK_SLACK + 60, ..t.note(14, build(true)) }, &t.owner, "from the future");
        bad(t.note(15, Set { memory_percent: Some(100), ..build(true) }), &t.owner, "a limit that is none");
        assert_eq!(t.send(&t.owner, &t.note(20, Set { memory_percent: Some(50), ..build(true) })), "");
        assert!(t.builds() && kept(&t.home).by == "host");
        let g = t.home.load().unwrap().grants;
        assert_eq!(g, Grants { build: true, memory_percent: 50, ..Default::default() }, "only what was named has changed");
        // An older one that comes late, or again, changes nothing.
        let late = t.note(19, build(false));
        assert_ne!(t.send(&t.owner, &late), "");
        assert!(t.builds());
        t.on(false);
        assert_ne!(t.send(&t.owner, &t.note(30, build(false))), "");
        assert!(t.builds());
    }

    #[test]
    fn a_disk_has_to_be_one_that_is_listed() {
        let t = two();
        t.on(true);
        let elsewhere = t.home.path("elsewhere").to_string_lossy().into_owned();
        assert_ne!(t.send(&t.owner, &t.note(1, Set { work_disk: Some(elsewhere), ..build(true) })), "");
        let k = kept(&t.home);
        assert!(t.home.load().unwrap().work_dir.is_empty() && k.done.is_empty() && !k.seen.is_empty());
        assert!(!t.builds(), "all of it or nothing");
        let config = t.home.load().unwrap();
        let disk = crate::disks::survey(&t.home, &config).0.into_iter().find(|d| d.home).unwrap().info.path;
        assert_eq!(t.send(&t.owner, &t.note(2, Set { work_disk: Some(disk), ..Default::default() })), "");
        assert!(!kept(&t.home).done.is_empty());
    }

    #[test]
    fn a_removed_control_computer_cannot_block_the_others() {
        let mut t = two();
        t.on(true);
        let gone = SecretKey::generate();
        let device = Device { id: gone.public().to_string(), name: "old".into(), os: "linux".into(), owner: true, submit: true, work: true, paired: 1 };
        let rule = t.rules.write(&t.owner, Change::Device { device }).unwrap();
        t.rules.add(&rule).unwrap();
        assert_eq!(t.send(&gone, &t.note(u64::MAX, build(true))), "");
        assert_ne!(t.send(&t.owner, &t.note(5, build(false))), "");
        let rule = t.rules.write(&t.owner, Change::Remove { id: gone.public().to_string() }).unwrap();
        t.rules.add(&rule).unwrap();
        assert_eq!(t.send(&t.owner, &t.note(6, build(false))), "");
        assert!(!t.builds());
    }

    #[test]
    fn an_old_note_does_not_come_back_with_a_new_pairing_or_a_removal() {
        let mut t = two();
        t.on(true);
        // Held back by the host, while a later one from someone else arrives.
        let late = Settings { at: now() - 100, ..t.note(5, build(true)) };
        let gone = SecretKey::generate();
        let device = Device { id: gone.public().to_string(), name: "old".into(), os: "linux".into(), owner: true, submit: true, work: true, paired: 1 };
        t.rule(Change::Device { device });
        assert_eq!(t.send(&gone, &t.note(6, build(false))), "");
        t.rule(Change::Remove { id: gone.public().to_string() });
        assert_ne!(t.send(&t.owner, &late), "");
        assert!(!t.builds());
        // The machine leaves, forgets everything and is paired again.
        let old = t.note(7, build(true));
        forget(&t.home);
        let again = Device { paired: now() + 1, ..t.rules.members[&t.me].clone() };
        t.rule(Change::Device { device: again });
        assert_ne!(t.send(&t.owner, &old), "");
        assert!(!t.builds());
    }

    #[test]
    fn what_has_not_arrived_is_asked_for_again() {
        let t = two();
        let mut o = Overview::default();
        let mut m = MachineView {
            id: t.me.clone(),
            name: "pc".into(),
            online: true,
            last_seen: 0,
            resources: Resources::default(),
            limit_mb: 0,
            available_mb: 0,
            vms_mb: 0,
            jobs_mb: 0,
            free_cpus: 0.0,
        };
        let mut host = MachineView { id: t.rules.host.clone(), name: "host".into(), ..m.clone() };
        let next = |o: &Overview, set: Set| next(&t.home, &t.owner, o, &t.rules, &t.me, set);
        let open = |n: &Signed| n.open::<Settings>().unwrap();
        let tests = || Set { test: Some(true), ..Default::default() };
        m.resources.remote.on = true;
        o.machines = vec![host.clone(), m.clone()];
        assert!(next(&o, build(true)).unwrap_err().to_string().contains("0.5"), "the host does not know of this");
        host.resources.version = VERSION.into();
        m.resources.remote.on = false;
        o.machines = vec![host.clone(), m.clone()];
        assert!(next(&o, build(true)).is_err(), "not allowed there");
        m.resources.remote.on = true;
        o.machines = vec![host.clone(), m.clone()];
        let one = next(&o, build(true)).unwrap();
        o.settings = vec![one.clone()];
        assert!(waiting(&o, &t.rules)[&t.me].error.is_empty());
        let two = next(&o, tests()).unwrap();
        assert_eq!(open(&two).set, Set { test: Some(true), ..build(true) });
        assert!(open(&two).seq > open(&one).seq);
        // The host shows the first one as if it were the last. It is not signed again.
        let three = next(&o, tests()).unwrap();
        assert!(open(&three).set == tests() && open(&three).seq > open(&two).seq);
        // Arrived, by the machine's own word and not that of the host.
        let heard = Heard { group: t.rules.group.clone(), seq: 1, set: one.hash::<Settings>(), version: String::new() };
        o.heard = vec![Signed::new(&SecretKey::generate(), &heard).unwrap()];
        assert_eq!(waiting(&o, &t.rules).len(), 1);
        // Turned down there: it is shown, and not sent again with the next change.
        o.settings = vec![three.clone()];
        m.resources.remote = RemoteView { on: true, seen: three.hash::<Settings>(), error: "no".into() };
        o.machines = vec![host, m];
        assert_eq!(waiting(&o, &t.rules)[&t.me].error, "no");
        assert_eq!(open(&next(&o, build(true)).unwrap()).set, build(true));
        // One tool is not pushed out by the next.
        let tool = |n: &str| Set { install: Some(n.into()), ..Default::default() };
        let mut host = o.machines[0].clone();
        host.resources.version = VERSION.into();
        o.machines[0] = host;
        o.settings = vec![next(&o, tool("dotnet")).unwrap()];
        assert!(next(&o, tool("node")).is_err());
        assert_eq!(open(&next(&o, tests()).unwrap()).set, Set { test: Some(true), ..tool("dotnet") });
    }

    #[test]
    fn a_tool_that_is_there_is_not_put_in_again() {
        let t = two();
        t.on(true);
        crate::testutil::write(&t.home.0, "node", "");
        let path = t.home.path("node").to_string_lossy().into_owned();
        t.home
            .update(|c| {
                c.tools.insert("node".into(), path);
                Ok(())
            })
            .unwrap();
        assert_eq!(t.send(&t.owner, &t.note(1, Set { install: Some("node".into()), ..build(true) })), "");
        assert!(t.builds() && !crate::install::busy());
        assert_ne!(t.send(&t.owner, &t.note(2, Set { install: Some("rm".into()), ..build(false) })), "");
        assert!(t.builds(), "nothing of a request that makes no sense");
    }
}
