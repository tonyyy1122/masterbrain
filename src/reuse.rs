//! Folders that stay after a job, so that the next one builds only what has changed.
//!
//! What a build left behind can also hide a mistake: it passes because of a file that
//! is no longer in the code. So only the folders that the task names are used again,
//! everything else is put back to exactly what was sent, and when a build tool might
//! not notice a change, or the last job did not go well, it starts from scratch.

use crate::blobs::{self, Store, safe_join};
use crate::project::patterns;
use crate::proto::{FileRef, now};
use crate::t;
use anyhow::{Context, Result, bail};
use globset::GlobSet;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

/// Next to the folders of single jobs, and as short, because paths on Windows may not be long.
const FOLDER: &str = "kept";
/// For one task, so that two jobs at the same time both gain from it.
const EACH: usize = 2;
const ALL: usize = 6;
const DAY: u64 = 24 * 3600;
const UNUSED: Duration = Duration::from_secs(7 * DAY);
/// They make way when the disk has less than this left.
const ROOM_MB: u64 = 20 * 1024;

/// Files that say how to build. Tools do not always notice what a change in them means
/// for what is there already.
const SETTINGS: &[&str] = &[
    "*.*proj",
    "*.props",
    "*.targets",
    "*.projitems",
    "*.sln",
    "*.slnx",
    "*.slnf",
    "*.rsp",
    "*.ruleset",
    "*.runsettings",
    ".editorconfig",
    ".globalconfig",
    "global.json",
    "nuget.config",
    "packages.config",
    "packages.lock.json",
    "package.json",
    "package-lock.json",
    "yarn.lock",
    "pnpm-lock.yaml",
    "Cargo.toml",
    "Cargo.lock",
    "CMakeLists.txt",
    "*.cmake",
    "Makefile",
];

/// Files that can take the place of another one just by being there. Tools remember
/// only what they read the last time.
const HEADERS: &[&str] = &["*.h", "*.hh", "*.hpp", "*.hxx", "*.inc", "*.inl"];

/// Written once a job went well, and gone while one is running. A folder without it
/// is never used again.
#[derive(Serialize, Deserialize)]
struct Note {
    /// The whole key. The name of the folder has only its beginning.
    key: String,
    /// What was sent, with the hash of each.
    files: BTreeMap<String, String>,
    /// When it was last built from scratch.
    scratch: u64,
    used: u64,
}

fn note_of(dir: &Path) -> PathBuf {
    dir.with_extension("json")
}

fn read(dir: &Path) -> Option<Note> {
    serde_json::from_slice(&std::fs::read(note_of(dir)).ok()?).ok()
}

fn forget(dir: &Path) -> Result<()> {
    match std::fs::remove_file(note_of(dir)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
        _ => Ok(()),
    }
}

fn wipe(dir: &Path) -> Result<()> {
    // Windows may hold on to files for a moment after a program ends.
    for _ in 0..5 {
        if std::fs::remove_dir_all(dir).is_ok() || !dir.exists() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    bail!(t!("清不掉 {}", "{} cannot be removed", dir.display()))
}

/// Why everything has to be built again, if so.
fn why(note: Option<&Note>, key: &str, files: &[FileRef], time: u64) -> Result<Option<String>> {
    let Some(n) = note.filter(|n| n.key == key) else {
        return Ok(Some(t!("沒有上次成功的結果可以沿用", "there is no earlier result that went well")));
    };
    // Tools go by the time of a file. With a clock that was set back, a changed one would look old.
    if n.used > time || n.scratch > time {
        return Ok(Some(t!("這台電腦的時間往回調過", "this computer's clock was set back")));
    }
    if time - n.scratch > DAY {
        return Ok(Some(t!("超過一天沒有從頭編譯", "the last build from scratch was more than a day ago")));
    }
    let sent: HashSet<&str> = files.iter().map(|f| f.path.as_str()).collect();
    if let Some(p) = n.files.keys().find(|p| !sent.contains(p.as_str())) {
        return Ok(Some(t!("{} 刪除或改名了", "{} was removed or renamed", p)));
    }
    let settings = patterns(SETTINGS)?;
    let headers = patterns(HEADERS)?;
    let matters = |f: &&FileRef| match n.files.get(&f.path) {
        Some(h) => *h != f.hash && settings.is_match(&f.path),
        None => settings.is_match(&f.path) || headers.is_match(&f.path),
    };
    Ok(files.iter().find(matters).map(|f| t!("{} 有改", "{} has changed", f.path)))
}

/// The folders that jobs are using at the moment.
#[derive(Clone, Default)]
pub struct Shelf(Arc<Mutex<HashSet<PathBuf>>>);

/// A folder for one job, with the files in place.
pub struct Place {
    pub dir: PathBuf,
    /// Why nothing from before is used. None if it is.
    pub scratch: Option<String>,
    /// How many files are not as the last job had them.
    pub changed: usize,
    key: String,
    files: Vec<FileRef>,
    reuse: GlobSet,
    since: u64,
    good: bool,
    shelf: Shelf,
}

impl Drop for Place {
    fn drop(&mut self) {
        let mut busy = self.shelf.0.lock().unwrap();
        if !self.good {
            // After a job that did not go well the next one starts from scratch, so it
            // must not find the results of one before that in the other folder either.
            for dir in folders(self.dir.parent().unwrap_or(&self.dir), &self.key).filter(|d| !busy.contains(d)) {
                let _ = forget(&dir);
            }
        }
        busy.remove(&self.dir);
    }
}

/// The folders for the task with this key.
fn folders(kept: &Path, key: &str) -> impl Iterator<Item = PathBuf> + use<> {
    let (kept, short) = (kept.to_path_buf(), key.chars().take(6).collect::<String>());
    (1..=EACH).map(move |n| kept.join(format!("{short}{n}")))
}

impl Shelf {
    /// Gets a folder ready for the task with this key. None if other jobs are using them all.
    pub fn take(&self, work: &Path, key: &str, files: Vec<FileRef>, reuse: &[String], store: &Store) -> Result<Option<Place>> {
        let reuse = patterns(reuse)?;
        let time = now();
        let mut place = {
            let mut busy = self.0.lock().unwrap();
            let mut best: Option<((u8, u64), PathBuf, Option<String>, u64)> = None;
            let mut reason: Option<(u64, String)> = None;
            for dir in folders(&work.join(FOLDER), key).filter(|d| !busy.contains(d)) {
                let note = read(&dir);
                let scratch = why(note.as_ref(), key, &files, time)?;
                // Best the one with the least to do, then one that is new, then the one that was used least lately.
                let rank = match (&note, &scratch) {
                    (Some(n), None) => (0, files.iter().filter(|f| n.files.get(&f.path) != Some(&f.hash)).count() as u64),
                    (None, _) => (1, 0),
                    (Some(n), _) => (2, n.used),
                };
                // An empty folder may be taken instead, but this is what the person wants to know.
                if let (Some(n), Some(s)) = (&note, &scratch)
                    && reason.as_ref().is_none_or(|r| n.used > r.0)
                {
                    reason = Some((n.used, s.clone()));
                }
                if best.as_ref().is_none_or(|b| rank < b.0) {
                    best = Some((rank, dir, scratch, note.map_or(time, |n| n.scratch)));
                }
            }
            let Some((_, dir, scratch, since)) = best else { return Ok(None) };
            busy.insert(dir.clone());
            let scratch = scratch.map(|s| reason.map_or(s, |r| r.1));
            Place { dir, scratch, changed: 0, key: key.into(), files, reuse, since, good: false, shelf: self.clone() }
        };
        forget(&place.dir)?;
        if place.scratch.is_none() {
            match place.refresh(store) {
                Ok(n) => {
                    place.changed = n;
                    return Ok(Some(place));
                }
                Err(e) => place.scratch = Some(format!("{e:#}")),
            }
        }
        place.start_over(store)?;
        Ok(Some(place))
    }

    /// Removes folders that are of no use any more, or that the disk has no room for.
    pub fn tidy(&self, work: &Path, free_mb: impl Fn() -> u64) {
        let Ok(list) = std::fs::read_dir(work.join(FOLDER)) else { return };
        let mut all: Vec<(Option<SystemTime>, PathBuf)> = vec![];
        for p in list.flatten().map(|e| e.path()) {
            if p.is_dir() {
                all.push((note_of(&p).metadata().and_then(|m| m.modified()).ok(), p));
            } else if !p.with_extension("").is_dir() {
                let _ = std::fs::remove_file(p);
            }
        }
        all.sort();
        let mut left = all.len();
        // The oldest first. Those without a note come before all others.
        for (used, dir) in all {
            let fresh = used.is_some_and(|u| u.elapsed().map_or(true, |e| e < UNUSED));
            if fresh && left <= ALL && free_mb() >= ROOM_MB {
                continue;
            }
            // Nobody can take it while it goes, and others do not have to wait for that.
            if !self.0.lock().unwrap().insert(dir.clone()) {
                continue;
            }
            // One that was handed back meanwhile has a new note.
            let now = note_of(&dir).metadata().and_then(|m| m.modified()).ok();
            if now == used {
                let _ = forget(&dir);
                let _ = wipe(&dir);
                left -= 1;
            }
            self.0.lock().unwrap().remove(&dir);
        }
    }
}

/// Lets no job go on from what is there now, such as after a restart: the power may have
/// gone before everything was on the disk. The folders themselves go with `tidy`.
pub fn distrust(work: &Path) {
    for p in std::fs::read_dir(work.join(FOLDER)).into_iter().flatten().flatten().map(|e| e.path()) {
        if p.extension().is_some_and(|e| e == "json") {
            let _ = std::fs::remove_file(p);
        }
    }
}

/// Everything that is kept in a folder for work that is not used any more.
pub fn clear(work: &Path) {
    let _ = std::fs::remove_dir_all(work.join(FOLDER));
}

impl Place {
    /// Puts the files in place for a build from scratch.
    pub fn start_over(&mut self, store: &Store) -> Result<()> {
        wipe(&self.dir)?;
        std::fs::create_dir_all(&self.dir)?;
        self.since = now();
        store.lay_out(&self.files, &self.dir)
    }

    /// Makes everything but the folders to use again just as it was sent.
    fn refresh(&self, store: &Store) -> Result<usize> {
        let sent: HashSet<&str> = self.files.iter().map(|f| f.path.as_str()).collect();
        sweep(&self.dir, "", &sent, &self.reuse)?;
        // By what is in them, because the job before could have changed them too.
        let part = self.files.len().div_ceil(8).max(1);
        let changed: Vec<FileRef> = std::thread::scope(|s| {
            let dir = &self.dir;
            let parts: Vec<_> = self.files.chunks(part).map(|c| s.spawn(move || c.iter().filter(|f| !same(dir, f)).cloned().collect::<Vec<_>>())).collect();
            parts.into_iter().flat_map(|p| p.join().expect("comparing files")).collect()
        });
        for f in &changed {
            // Not into the old one, which may be read-only or have a second name elsewhere.
            let _ = std::fs::remove_file(safe_join(&self.dir, &f.path)?);
        }
        store.lay_out(&changed, &self.dir)?;
        for f in &changed {
            // Windows copies the time along. An older version that comes back would then look
            // as if it had been built already, and the build would pass without it.
            let to = std::fs::File::options().write(true).open(safe_join(&self.dir, &f.path)?)?;
            to.set_modified(SystemTime::now()).with_context(|| f.path.clone())?;
        }
        Ok(changed.len())
    }

    /// The job went well: the next one may go on from here.
    pub fn done(&mut self) -> Result<()> {
        let files = self.files.iter().map(|f| (f.path.clone(), f.hash.clone())).collect();
        let note = Note { key: self.key.clone(), files, scratch: self.since, used: now() };
        std::fs::write(note_of(&self.dir), serde_json::to_vec(&note)?)?;
        self.good = true;
        Ok(())
    }
}

fn same(dir: &Path, f: &FileRef) -> bool {
    let Ok(p) = safe_join(dir, &f.path) else { return false };
    let Ok(meta) = std::fs::symlink_metadata(&p) else { return false };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if (meta.permissions().mode() & 0o111 != 0) != f.exec {
            return false;
        }
    }
    meta.is_file() && meta.len() == f.size && blobs::hash_file(&p).is_ok_and(|h| h == f.hash)
}

/// Removes what was neither sent nor is to be used again. Says whether nothing is left.
fn sweep(root: &Path, rel: &str, sent: &HashSet<&str>, reuse: &GlobSet) -> Result<bool> {
    let mut empty = true;
    for e in std::fs::read_dir(root.join(rel))? {
        let e = e?;
        let name = e.file_name();
        let name = name.to_str().context("a file has an odd name")?;
        let path = if rel.is_empty() { name.to_string() } else { format!("{rel}/{name}") };
        if reuse.is_match(&path) || sent.contains(path.as_str()) {
            empty = false;
        } else if e.file_type()?.is_dir() {
            if sweep(root, &path, sent, reuse)? {
                std::fs::remove_dir(e.path())?;
            } else {
                empty = false;
            }
        } else if std::fs::remove_file(e.path()).is_err() {
            // A link to a folder, on Windows.
            std::fs::remove_dir(e.path())?;
        }
    }
    Ok(empty)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{Temp, temp, write};

    const KEY: &str = "0123456789abcdef";

    struct Pc {
        d: Temp,
        store: Store,
        shelf: Shelf,
    }

    impl Pc {
        fn new() -> Pc {
            let d = temp();
            Pc { store: Store::at(d.path().join("cache")).unwrap(), d, shelf: Shelf::default() }
        }
        fn files(&self, list: &[(&str, &str)]) -> Vec<FileRef> {
            let put = |(path, text): &(&str, &str)| {
                write(self.d.path(), "new", text);
                let (hash, size) = self.store.add(&self.d.path().join("new")).unwrap();
                // As if it had come long ago.
                let blob = self.d.path().join("cache").join(&hash[..2]).join(&hash);
                std::fs::File::options().write(true).open(blob).unwrap().set_modified(SystemTime::now() - Duration::from_secs(1800)).unwrap();
                FileRef { path: path.to_string(), hash, size, exec: false }
            };
            list.iter().map(put).collect()
        }
        fn take(&self, list: &[(&str, &str)]) -> Option<Place> {
            self.shelf.take(self.d.path(), KEY, self.files(list), &["obj".into()], &self.store).unwrap()
        }
    }

    fn time(p: &Place, f: &str) -> SystemTime {
        p.dir.join(f).metadata().unwrap().modified().unwrap()
    }

    #[test]
    fn only_what_changed_is_touched() {
        let pc = Pc::new();
        let mut p = pc.take(&[("a/one.cs", "1"), ("a/two.cs", "2"), ("a/three.cs", "3")]).unwrap();
        assert!(p.scratch.is_some());
        for (f, t) in [("a/obj/out.dll", "built"), ("a/made.cs", "left by a test"), ("made/x.cs", "same"), ("a/three.cs", "changed by a test")] {
            write(&p.dir, f, t);
        }
        let (dir, one) = (p.dir.clone(), time(&p, "a/one.cs"));
        p.done().unwrap();
        drop(p);

        let start = SystemTime::now() - Duration::from_secs(5);
        let mut p = pc.take(&[("a/one.cs", "1"), ("a/two.cs", "22"), ("a/three.cs", "3"), ("a/new.cs", "4")]).unwrap();
        assert_eq!((&p.dir, &p.scratch, p.changed), (&dir, &None, 3));
        assert!(p.dir.join("a/obj/out.dll").exists() && !p.dir.join("a/made.cs").exists() && !p.dir.join("made").exists());
        assert_eq!(std::fs::read_to_string(p.dir.join("a/three.cs")).unwrap(), "3");
        assert_eq!(time(&p, "a/one.cs"), one, "a build tool must see that nothing happened to it");
        assert!(time(&p, "a/two.cs") > start && time(&p, "a/new.cs") > start);
        p.done().unwrap();
        drop(p);

        // The older version comes back. It must not look old, or the build would leave it out.
        let p = pc.take(&[("a/one.cs", "1"), ("a/two.cs", "2"), ("a/three.cs", "3"), ("a/new.cs", "4")]).unwrap();
        assert!(p.scratch.is_none() && time(&p, "a/two.cs") > start);
        assert_eq!(std::fs::read_to_string(p.dir.join("a/two.cs")).unwrap(), "2");
    }

    #[test]
    fn when_in_doubt_it_starts_from_scratch() {
        let pc = Pc::new();
        let all = [("a.cs", "1"), ("b.cs", "2"), ("x/A.csproj", "p")];
        let time = now();
        let note = |scratch: u64, used: u64| Note {
            key: KEY.into(),
            files: pc.files(&all).into_iter().map(|f| (f.path, f.hash)).collect(),
            scratch,
            used,
        };
        let good = note(time - 100, time - 10);
        let ask = |n: Option<&Note>, list: &[(&str, &str)]| why(n, KEY, &pc.files(list), time).unwrap();
        assert_eq!(ask(Some(&good), &all), None);
        assert_eq!(ask(Some(&good), &[("a.cs", "11"), all[1], all[2], ("new.cs", "4")]), None, "code may change");
        assert!(ask(None, &all).is_some(), "the last job did not end well");
        assert!(ask(Some(&good), &all[1..]).unwrap().contains("a.cs"), "a file was removed");
        assert!(ask(Some(&good), &[all[0], all[1], ("x/A.csproj", "q")]).unwrap().contains("A.csproj"), "a project file changed");
        assert!(ask(Some(&good), &[all[0], all[1], all[2], ("Directory.Build.props", "p")]).is_some(), "there are new settings");
        assert!(ask(Some(&good), &[all[0], all[1], all[2], ("inc/a.h", "h")]).is_some(), "a new header can hide another one");
        assert!(ask(Some(&note(time - DAY - 10, time - 10)), &all).is_some(), "a day has passed");
        assert!(ask(Some(&note(time - 100, time + 3600)), &all).is_some(), "the clock went back");
        assert!(why(Some(&good), "0123456789abcdee", &pc.files(&all), time).unwrap().is_some(), "another task with a key that begins the same");

        // Both folders have something that cannot be used: it is gone, not mixed in.
        let mut two = [pc.take(&all).unwrap(), pc.take(&all).unwrap()];
        for p in &mut two {
            write(&p.dir, "obj/out.dll", "built");
            p.done().unwrap();
        }
        drop(two);
        let p = pc.take(&all[1..]).unwrap();
        assert!(p.scratch.as_ref().is_some_and(|s| s.contains("a.cs")) && !p.dir.join("obj").exists() && !p.dir.join("a.cs").exists());
        let dir = p.dir.clone();
        // That one is not handed back as good, so the next job goes on from neither folder.
        write(&dir, "obj/half.dll", "half built");
        drop(p);
        assert!(pc.take(&all).unwrap().scratch.is_some());
        pc.shelf.tidy(pc.d.path(), || ROOM_MB);
        assert!(!dir.exists());
    }

    #[test]
    fn jobs_at_the_same_time_do_not_share_a_folder() {
        let pc = Pc::new();
        let all = [("a.cs", "1")];
        let (one, mut two) = (pc.take(&all).unwrap(), pc.take(&all).unwrap());
        assert!(one.dir != two.dir && pc.take(&all).is_none());
        // Nothing is taken away from a job that is running.
        pc.shelf.tidy(pc.d.path(), || 0);
        assert!(one.dir.join("a.cs").exists() && two.dir.join("a.cs").exists());
        two.done().unwrap();
        let dir = two.dir.clone();
        drop((one, two));
        let p = pc.take(&all).unwrap();
        assert!(p.dir == dir && p.scratch.is_none(), "the one that can be used again comes first");
    }

    #[test]
    fn folders_that_are_of_no_use_go() {
        let pc = Pc::new();
        let work = pc.d.path().to_path_buf();
        let kept = || std::fs::read_dir(work.join(FOLDER)).unwrap().count();
        let good = |key: &str| {
            let mut p = pc.shelf.take(&work, key, pc.files(&[("a.cs", "1")]), &["obj".into()], &pc.store).unwrap().unwrap();
            p.done().unwrap();
            p.dir.clone()
        };
        let dir = good(KEY);
        drop(pc.shelf.take(&work, "another", pc.files(&[("a.cs", "1")]), &[], &pc.store).unwrap());
        write(&work, "kept/gone1.json", "{}");
        pc.shelf.tidy(&work, || ROOM_MB);
        assert!(dir.exists() && kept() == 2, "only the one that went well stays, with its note");
        pc.shelf.tidy(&work, || ROOM_MB - 1);
        assert_eq!(kept(), 0, "the disk is full");

        let old = std::fs::File::options().write(true).open(note_of(&good(KEY))).unwrap();
        old.set_modified(SystemTime::now() - UNUSED - Duration::from_secs(60)).unwrap();
        drop(old);
        pc.shelf.tidy(&work, || ROOM_MB);
        assert_eq!(kept(), 0, "nobody has used it for a week");

        for n in 0..ALL + 2 {
            good(&format!("{n}{KEY}"));
        }
        pc.shelf.tidy(&work, || ROOM_MB);
        assert_eq!(kept(), 2 * ALL);
        distrust(&work);
        assert_eq!(kept(), ALL, "no notes are left");
        pc.shelf.tidy(&work, || ROOM_MB);
        assert_eq!(kept(), 0);
        good(KEY);
        clear(&work);
        assert!(!work.join(FOLDER).exists());
    }
}
