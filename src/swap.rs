//! Which copy of the program runs, and changing it for another.
//!
//! The copy that a person installed by hand (in `bin`, or the app on a Mac) is
//! what everything points at, and updates never touch it. All it does is hand
//! over to the copy in `app`, which is the one that runs and is changed. So
//!
//! - whatever goes wrong with an update, there is still a program that starts and
//!   puts things right;
//! - the path that runs stays the same, which firewalls and settings go by;
//! - on a Mac, no other app is changed, which the system would stop.
//!
//! An older copy may read what a newer one wrote here: add fields to `state.json`,
//! but never change what is there.

use crate::config::{Home, read_json, write_json};
use crate::proto::{VERSION, now};
use crate::release::newer;
use crate::t;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    /// What the copy that runs is.
    pub version: String,
    /// The copy that a person installed, which others are pointed at.
    pub installed: PathBuf,
    /// Set while a new version has not shown yet that it works.
    pub trial: Option<Trial>,
    /// The last update that was undone, until the older version has read it.
    pub back: Option<Back>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Trial {
    /// The version before, which is kept next to it.
    pub from: String,
    pub at: u64,
    /// How often it was started with nobody watching, as after a power cut.
    pub starts: u32,
    /// Whether this machine was connected just before.
    pub connected: bool,
    /// At the host: whether other machines were.
    pub others: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Back {
    pub version: String,
    pub why: String,
    /// It ran, but did not get through. That may have been the network's fault.
    pub again: bool,
}

/// Unwatched starts that a new version gets before the old one is put back.
const STARTS: u32 = 3;

fn dir(home: &Home) -> PathBuf {
    home.path("app")
}
fn file(home: &Home, name: &str) -> PathBuf {
    dir(home).join(format!("{name}{}", std::env::consts::EXE_SUFFIX))
}
/// The copy that runs.
pub fn current(home: &Home) -> PathBuf {
    file(home, "masterbrain")
}
fn previous(home: &Home) -> PathBuf {
    file(home, "previous")
}
/// The new version, once it is all there.
pub fn next(home: &Home) -> PathBuf {
    file(home, "next")
}

pub fn read(home: &Home) -> State {
    // If this cannot be read, the copy that a person installed takes over again.
    read_json(&dir(home).join("state.json")).ok().flatten().unwrap_or_default()
}

fn write(home: &Home, s: &State) -> Result<()> {
    write_json(&dir(home).join("state.json"), s)
}

// ---- One at a time ----

/// Held for as long as the value lives, also if the program is killed.
pub struct Lock(#[allow(dead_code)] File);

fn open_lock(home: &Home, name: &str) -> Result<File> {
    std::fs::create_dir_all(dir(home))?;
    Ok(File::options().create(true).truncate(false).write(true).open(dir(home).join(name))?)
}

fn lock(home: &Home, name: &str, wait: Duration) -> Result<Option<Lock>> {
    let (f, start) = (open_lock(home, name)?, Instant::now());
    loop {
        match f.try_lock() {
            Ok(()) => return Ok(Some(Lock(f))),
            Err(std::fs::TryLockError::WouldBlock) if start.elapsed() < wait => std::thread::sleep(Duration::from_millis(100)),
            Err(std::fs::TryLockError::WouldBlock) => return Ok(None),
            Err(std::fs::TryLockError::Error(e)) => return Err(e.into()),
        }
    }
}

/// For changing what is in `app`.
fn files(home: &Home) -> Result<Lock> {
    lock(home, "files.lock", Duration::from_secs(30))?.context("another masterbrain is changing the program files")
}

/// Held by the one that runs in the background. The one before may still be going.
pub fn running(home: &Home) -> Result<Lock> {
    lock(home, "running.lock", Duration::from_secs(15))?.with_context(|| t!("masterbrain 已經在執行", "masterbrain is already running"))
}

/// Held by an old version for as long as it watches the new one.
pub fn watching(home: &Home) -> Result<Lock> {
    lock(home, "watch.lock", Duration::from_secs(5))?.context("another masterbrain is watching an update")
}

/// Whether an update is under way, so that only the version on trial may start.
pub fn watched(home: &Home) -> bool {
    held(home, "watch.lock")
}

fn held(home: &Home, name: &str) -> bool {
    matches!(lock(home, name, Duration::ZERO), Ok(None))
}

// ---- Files ----

/// Virus scanners hold new files open for a moment.
fn rename(from: &Path, to: &Path) -> Result<()> {
    for n in 0.. {
        match std::fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(e) if n >= 30 || e.kind() == std::io::ErrorKind::NotFound => return Err(e).with_context(|| format!("{} -> {}", from.display(), to.display())),
            Err(_) => std::thread::sleep(Duration::from_millis(100)),
        }
    }
    Ok(())
}

/// Out of the way, also if it is running, which Windows does not let one delete.
fn away(home: &Home, path: &Path) -> Result<()> {
    if path.exists() && std::fs::remove_file(path).is_err() {
        rename(path, &dir(home).join(format!("old-{:x}", rand::random::<u32>())))?;
    }
    Ok(())
}

fn sweep(home: &Home) {
    for e in std::fs::read_dir(dir(home)).into_iter().flatten().flatten() {
        if e.file_name().to_string_lossy().starts_with("old-") {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

pub fn may_run(path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))?;
    }
    let _ = path;
    Ok(())
}

/// Copies the content only. A Mac marks downloaded files, and a copy with that
/// mark would be stopped although the person has allowed the original.
fn copy(from: &Path, to: &Path) -> Result<()> {
    let tmp = to.with_extension(format!("tmp{:x}", rand::random::<u32>()));
    let write = || -> Result<()> {
        let mut f = File::create(&tmp)?;
        std::io::copy(&mut File::open(from)?, &mut f)?;
        f.sync_all()?;
        may_run(&tmp)
    };
    write().inspect_err(|_| drop(std::fs::remove_file(&tmp)))?;
    if to.exists() && std::fs::remove_file(to).is_err() {
        let aside = to.with_extension(format!("old{:x}", rand::random::<u32>()));
        rename(to, &aside)?;
    }
    rename(&tmp, to)
}

fn same_file(a: &Path, b: &Path) -> bool {
    a == b || std::fs::canonicalize(a).ok().is_some_and(|a| std::fs::canonicalize(b).ok() == Some(a))
}

fn same_content(a: &Path, b: &Path) -> bool {
    let size = |p: &Path| p.metadata().map(|m| m.len()).ok();
    size(a).is_some() && size(a) == size(b) && std::fs::read(a).ok() == std::fs::read(b).ok()
}

// ---- Putting right ----

/// Brings the files and what is noted about them together again after a stop at
/// any moment. `starting` is said by one that is about to start the program with
/// nobody watching.
fn repair(home: &Home, starting: bool) -> Result<State> {
    let mut s = read(home);
    let (cur, prev, next) = (current(home), previous(home), next(home));
    let before = s.clone();
    if !cur.exists() && prev.exists() {
        // Stopped between the two renames.
        rename(&prev, &cur)?;
        if let Some(t) = s.trial.take() {
            s.version = t.from;
        }
        let _ = std::fs::remove_file(&next);
    } else if s.trial.is_some() && next.exists() {
        // Noted, but stopped before anything was moved.
        s.version = s.trial.take().map(|t| t.from).unwrap_or_default();
        let _ = std::fs::remove_file(&next);
    } else if s.trial.is_some() && cur.exists() && !prev.exists() {
        // Put back already, but stopped before that was noted.
        s.version = s.trial.take().map(|t| t.from).unwrap_or_default();
    } else if starting
        && let Some(t) = &mut s.trial
        && !held(home, "watch.lock")
        && !held(home, "running.lock")
    {
        t.starts += 1;
        if t.starts > STARTS {
            files_back(home, &mut s, t!("啟動幾次都沒有成功", "it was started several times and never came up"), false)?;
        }
    }
    // On a full disk this is worked out again the next time.
    if s != before
        && let Err(e) = write(home, &s)
    {
        eprintln!("state.json: {e:#}");
    }
    Ok(s)
}

/// For one that has the machine to itself and is about to run: makes sure that it
/// is the version that should.
pub fn check_place(home: &Home) -> Result<()> {
    let _lock = files(home)?;
    let s = repair(home, false)?;
    ensure!(s.version == VERSION, t!("masterbrain 已經換成 {}，請再打開一次", "masterbrain is {} now; open it again", s.version));
    Ok(())
}

/// The old version again. The caller writes the state.
fn files_back(home: &Home, s: &mut State, why: String, again: bool) -> Result<()> {
    let (cur, prev) = (current(home), previous(home));
    let t = s.trial.clone().context("no update to undo")?;
    ensure!(prev.exists(), "the version before is not there any more");
    away(home, &cur)?;
    rename(&prev, &cur)?;
    s.back = Some(Back { version: std::mem::replace(&mut s.version, t.from), why, again });
    s.trial = None;
    Ok(())
}

// ---- Updating ----

/// Puts the checked file in `next` in place of what runs now. Nothing may be
/// running from here but the caller, who then starts it.
pub fn forward(home: &Home, version: &str, connected: bool, others: bool) -> Result<()> {
    let _lock = files(home)?;
    let mut s = read(home);
    ensure!(s.trial.is_none(), "the last update is not settled yet");
    let (cur, prev, next) = (current(home), previous(home), next(home));
    ensure!(next.exists() && cur.exists(), "files are missing");
    away(home, &prev)?;
    let old = s.clone();
    let from = std::mem::replace(&mut s.version, version.into());
    s.trial = Some(Trial { from, at: now(), starts: 0, connected, others });
    s.back = None;
    // Every stop from here on is put right by `repair`.
    write(home, &s)?;
    let moved = rename(&cur, &prev).and_then(|()| {
        rename(&next, &cur).inspect_err(|_| {
            let _ = rename(&prev, &cur);
        })
    });
    if moved.is_err() {
        let _ = std::fs::remove_file(&next);
        write(home, &old)?;
    }
    moved
}

/// The new version works: it stays.
pub fn settle(home: &Home) -> Result<()> {
    let _lock = files(home)?;
    let mut s = read(home);
    if s.trial.take().is_some() {
        write(home, &s)?;
    }
    Ok(())
}

/// The new version does not work: the old one again.
pub fn back(home: &Home, why: String, again: bool) -> Result<()> {
    let _lock = files(home)?;
    let mut s = read(home);
    files_back(home, &mut s, why, again)?;
    write(home, &s)
}

/// What came of the last update, told once.
pub fn take_back(home: &Home) -> Option<Back> {
    let _lock = files(home).ok()?;
    let mut s = read(home);
    let b = s.back.take()?;
    write(home, &s).ok()?;
    Some(b)
}

/// Follows the new version until it is settled, and undoes it if it fails.
/// Returns whether the caller should start the old one again. The caller holds
/// `watching` from before it let go of `running`.
pub fn watch(home: &Home, mut child: std::process::Child, limit: Duration) -> Result<bool> {
    let start = Instant::now();
    let (why, again) = loop {
        if read(home).trial.is_none() {
            // Settled, or undone by the new version itself, which then has seen to the rest.
            return Ok(false);
        }
        match child.try_wait()? {
            // Closed by the person.
            Some(code) if code.success() => return Ok(false),
            Some(code) => break (t!("新版打不開（{}）", "the new version does not run ({})", code), false),
            None if start.elapsed() > limit => break (no_connection(), true),
            None => std::thread::sleep(Duration::from_millis(200)),
        }
    };
    let _ = child.kill();
    let _ = child.wait();
    let _ = std::fs::copy(home.path("masterbrain.log"), home.path("masterbrain.failed.log"));
    back(home, why, again)?;
    Ok(true)
}

pub fn no_connection() -> String {
    t!("新版連不上其他電腦", "the new version could not connect to the other computers")
}

/// Starts the copy that runs, on its own, so it outlives whatever called it.
pub fn start(home: &Home) -> Result<std::process::Child> {
    start_with(home, &["up"])
}

/// The same for a new version that is being watched.
pub fn start_on_trial(home: &Home) -> Result<std::process::Child> {
    start_with(home, &["up", "--on-trial"])
}

fn start_with(home: &Home, words: &[&str]) -> Result<std::process::Child> {
    let log = File::create(home.path("masterbrain.log"))?;
    #[cfg(windows)]
    keep_own_output();
    let mut c = crate::sys::quiet(current(home));
    c.args(words).stdin(std::process::Stdio::null()).stdout(log.try_clone()?).stderr(log);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        c.process_group(0);
    }
    Ok(c.spawn()?)
}

/// The copy that runs, to answer an AI client in place of an older one.
pub fn start_to_talk(home: &Home) -> Result<tokio::process::Child> {
    // Otherwise it would hold on to the client's own pipes.
    #[cfg(windows)]
    keep_own_output();
    let mut c = tokio::process::Command::from(crate::sys::quiet(current(home)));
    c.arg("mcp").stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped());
    Ok(c.spawn()?)
}

/// Windows gives a new program every handle that may be passed on, also the output
/// of this one. Whoever reads that would then wait for as long as the new one runs.
#[cfg(windows)]
fn keep_own_output() {
    use windows_sys::Win32::Foundation::{HANDLE_FLAG_INHERIT, SetHandleInformation};
    use windows_sys::Win32::System::Console::{GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE};
    for which in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
        // SAFETY: only changes a flag of a handle that this program owns, if it has one.
        unsafe { SetHandleInformation(GetStdHandle(which), HANDLE_FLAG_INHERIT, 0) };
    }
}

// ---- Handing over ----

/// Where the copy that a person installed is, for others to point at.
pub fn installed(home: &Home) -> Result<PathBuf> {
    let at = read(home).installed;
    if at.is_file() {
        return Ok(at);
    }
    let bin = bin(home);
    if !bin.exists() {
        std::fs::create_dir_all(bin.parent().context("no parent")?)?;
        copy(&std::env::current_exe()?, &bin)?;
    }
    Ok(bin)
}

fn bin(home: &Home) -> PathBuf {
    home.path("bin").join(format!("masterbrain{}", std::env::consts::EXE_SUFFIX))
}

fn is_mac_app(me: &Path) -> bool {
    cfg!(target_os = "macos") && me.to_string_lossy().contains(".app/Contents/MacOS/")
}

/// What a copy that was opened somewhere has to do before anything else.
#[derive(Debug, PartialEq)]
pub enum Turn {
    /// This is the copy that runs.
    Mine,
    /// Another copy does the work.
    Other(PathBuf),
}

/// Whether opening this copy means that its version is to be used from now on.
fn takes_over(s: &State, me: &Path, cur: &Path, by_person: bool) -> bool {
    !cur.exists() || newer(VERSION, &s.version) || crate::release::parse(&s.version).is_none() || (by_person && s.version == VERSION && !same_content(me, cur))
}

/// Finds out who does the work. A copy that is newer than the one in place takes
/// its place, because a person has just installed it. An older one never does: it
/// may be the file that was downloaded long ago, or the copy inside Claude.
///
/// `by_person` when the program was opened, and not only asked for something.
/// `stop` ends the one that is running, and is called before its files change.
pub async fn turn(home: &Home, by_person: bool, stop: impl AsyncFnOnce()) -> Result<Turn> {
    let me = std::env::current_exe()?;
    if same_file(&me, &current(home)) {
        return Ok(Turn::Mine);
    }
    ensure!(
        !me.to_string_lossy().contains("/AppTranslocation/"),
        t!("請先把 masterbrain 拖進「應用程式」資料夾，再從那裡打開", "move masterbrain to the Applications folder first, then open it from there")
    );
    if by_person && takes_over(&read(home), &me, &current(home), true) {
        stop().await;
    }
    let _lock = files(home)?;
    turn_from(home, &me, by_person)
}

fn turn_from(home: &Home, me: &Path, by_person: bool) -> Result<Turn> {
    let mut s = repair(home, by_person)?;
    let cur = current(home);
    sweep(home);
    if takes_over(&s, me, &cur, by_person) {
        // Noted first: if this stops half-way, the same is done again next time.
        s = State { installed: s.installed, ..State::default() };
        write(home, &s)?;
        copy(me, &cur)?;
        let _ = std::fs::remove_file(next(home));
        s.version = VERSION.into();
        write(home, &s)?;
    }
    if by_person && !same_file(me, &s.installed) {
        let at = if is_mac_app(me) { me.to_path_buf() } else { bin(home) };
        // A copy of 0.3 or earlier inside Claude puts itself there, and would stay.
        if !is_mac_app(me) && !same_content(me, &at) && (s.version == VERSION || version_of(&at).is_none_or(|v| newer(VERSION, &v))) {
            std::fs::create_dir_all(at.parent().context("no parent")?)?;
            copy(me, &at)?;
        }
        if at.is_file() && s.installed != at {
            s.installed = at;
            write(home, &s)?;
        }
    }
    Ok(Turn::Other(cur))
}

fn version_of(program: &Path) -> Option<String> {
    let out = crate::sys::quiet(program).arg("--version").output().ok()?;
    Some(String::from_utf8_lossy(&out.stdout).trim().strip_prefix("masterbrain ")?.to_string())
}

/// Goes on as that other copy, with the same words on the command line.
pub fn hand_over(to: &Path) -> Result<std::convert::Infallible> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    // The other copy gets its own way to this output, and nothing more than that.
    #[cfg(windows)]
    keep_own_output();
    let mut c = std::process::Command::new(to);
    c.args(args);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        Err(anyhow::anyhow!("{}: {}", to.display(), c.exec()))
    }
    #[cfg(not(unix))]
    std::process::exit(c.status().with_context(|| to.display().to_string())?.code().unwrap_or(1))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{Temp, temp};

    struct Place {
        _dir: Temp,
        home: Home,
    }
    impl Place {
        /// A machine that runs 0.1.0, with 0.2.0 lying ready.
        fn new() -> Place {
            let d = temp();
            let p = Place { home: Home::at(d.path().join("home")).unwrap(), _dir: d };
            std::fs::create_dir_all(dir(&p.home)).unwrap();
            p.put(&current(&p.home), "old");
            p.put(&previous(&p.home), "older");
            p.put(&next(&p.home), "new");
            write(&p.home, &State { version: "0.1.0".into(), ..Default::default() }).unwrap();
            p
        }
        fn put(&self, at: &Path, text: &str) {
            std::fs::write(at, text).unwrap();
        }
        fn runs(&self) -> String {
            std::fs::read_to_string(current(&self.home)).unwrap()
        }
        fn forward(&self) {
            forward(&self.home, "0.2.0", true, false).unwrap();
        }
    }

    #[test]
    fn an_update_goes_forward_and_stays() {
        let p = Place::new();
        p.forward();
        let s = read(&p.home);
        assert_eq!((p.runs().as_str(), s.version.as_str(), s.trial.unwrap().from.as_str()), ("new", "0.2.0", "0.1.0"));
        // Not another one on top of it before it has shown that it works.
        p.put(&next(&p.home), "newer");
        assert!(forward(&p.home, "0.3.0", true, false).is_err());
        std::fs::remove_file(next(&p.home)).unwrap();
        settle(&p.home).unwrap();
        assert!(read(&p.home).trial.is_none() && back(&p.home, "x".into(), false).is_err());
        assert_eq!(repair(&p.home, true).unwrap().version, "0.2.0");
        assert_eq!(p.runs(), "new");
    }

    #[test]
    fn an_update_that_fails_is_undone_and_told_once() {
        let p = Place::new();
        p.forward();
        back(&p.home, "no".into(), true).unwrap();
        assert_eq!((p.runs().as_str(), read(&p.home).version.as_str()), ("old", "0.1.0"));
        assert_eq!(take_back(&p.home), Some(Back { version: "0.2.0".into(), why: "no".into(), again: true }));
        assert_eq!(take_back(&p.home), None);
    }

    /// The power goes at every single moment of the change.
    #[test]
    fn a_stop_at_any_moment_leaves_a_program_that_runs() {
        // 1. Noted, nothing moved.
        let p = Place::new();
        let trial = || State { version: "0.2.0".into(), trial: Some(Trial { from: "0.1.0".into(), ..Default::default() }), ..Default::default() };
        write(&p.home, &trial()).unwrap();
        let s = repair(&p.home, true).unwrap();
        assert_eq!((p.runs().as_str(), s.version.as_str(), s.trial), ("old", "0.1.0", None));
        // The same without the one before that, which has been cleared away by then.
        let p = Place::new();
        std::fs::remove_file(previous(&p.home)).unwrap();
        write(&p.home, &trial()).unwrap();
        assert_eq!(repair(&p.home, true).unwrap().version, "0.1.0");
        // 2. The old one moved away, the new one not in place.
        let p = Place::new();
        write(&p.home, &trial()).unwrap();
        std::fs::rename(current(&p.home), previous(&p.home)).unwrap();
        let s = repair(&p.home, false).unwrap();
        assert_eq!((p.runs().as_str(), s.version.as_str(), s.trial), ("old", "0.1.0", None));
        // 3. All in place, and it has not shown yet that it works. It gets a few
        // tries, as nobody is watching it any more.
        let p = Place::new();
        p.forward();
        for n in 1..=STARTS {
            let s = repair(&p.home, true).unwrap();
            assert_eq!((p.runs().as_str(), s.trial.unwrap().starts), ("new", n));
        }
        repair(&p.home, false).unwrap();
        assert_eq!(p.runs(), "new", "only looking does not count");
        let s = repair(&p.home, true).unwrap();
        assert_eq!((p.runs().as_str(), s.version.as_str()), ("old", "0.1.0"));
        assert!(!s.back.unwrap().again);
        // 4. While going back.
        let p = Place::new();
        p.forward();
        std::fs::remove_file(current(&p.home)).unwrap();
        let s = repair(&p.home, true).unwrap();
        assert_eq!((p.runs().as_str(), s.version.as_str()), ("old", "0.1.0"));
        // The same, but the old one was in place already.
        let p = Place::new();
        p.forward();
        std::fs::rename(previous(&p.home), current(&p.home)).unwrap();
        for _ in 0..STARTS + 3 {
            let s = repair(&p.home, true).unwrap();
            assert_eq!((p.runs().as_str(), s.version.as_str(), s.trial), ("old", "0.1.0", None));
        }
        // 5. The note itself is damaged: whoever is opened next takes over.
        let p = Place::new();
        std::fs::write(dir(&p.home).join("state.json"), "{").unwrap();
        p.put(&p.home.path("mine"), "installed by hand");
        assert_eq!(turn_from(&p.home, &p.home.path("mine"), true).unwrap(), Turn::Other(current(&p.home)));
        assert_eq!((p.runs().as_str(), read(&p.home).version.as_str()), ("installed by hand", VERSION));
    }

    #[test]
    fn while_it_is_watched_or_running_a_start_does_not_count() {
        let p = Place::new();
        p.forward();
        for l in [watching(&p.home), running(&p.home)] {
            for _ in 0..10 {
                assert_eq!(repair(&p.home, true).unwrap().trial.unwrap().starts, 0);
            }
            drop(l.unwrap());
        }
        assert_eq!(repair(&p.home, true).unwrap().trial.unwrap().starts, 1);
    }

    #[test]
    fn an_older_copy_does_not_take_the_place_of_a_newer_one() {
        let p = Place::new();
        let mine = p.home.path("downloaded");
        p.put(&mine, "this version");
        // Newer than what runs.
        assert_eq!(turn_from(&p.home, &mine, true).unwrap(), Turn::Other(current(&p.home)));
        let s = read(&p.home);
        assert_eq!((p.runs().as_str(), s.version.as_str()), ("this version", VERSION));
        assert!(!cfg!(not(target_os = "macos")) || std::fs::read_to_string(&s.installed).unwrap() == "this version");
        // The machine has gone on since. Opening the old download changes nothing.
        write(&p.home, &State { version: "99.0.0".into(), ..s }).unwrap();
        p.put(&current(&p.home), "much newer");
        for by_person in [true, false] {
            assert_eq!(turn_from(&p.home, &mine, by_person).unwrap(), Turn::Other(current(&p.home)));
            assert_eq!((p.runs().as_str(), read(&p.home).version.as_str()), ("much newer", "99.0.0"));
        }
        // Another build of the same version counts when a person opens it.
        write(&p.home, &State { version: VERSION.into(), ..read(&p.home) }).unwrap();
        turn_from(&p.home, &mine, false).unwrap();
        assert_eq!(p.runs(), "much newer");
        turn_from(&p.home, &mine, true).unwrap();
        assert_eq!(p.runs(), "this version");
    }

    #[test]
    fn a_full_or_broken_place_leaves_the_old_one() {
        let p = Place::new();
        // The new file cannot be moved in: there is a folder with things in its way.
        std::fs::remove_file(next(&p.home)).unwrap();
        assert!(forward(&p.home, "0.2.0", true, false).is_err());
        assert_eq!((p.runs().as_str(), read(&p.home).version.as_str()), ("old", "0.1.0"));
        assert!(read(&p.home).trial.is_none());
    }
}
