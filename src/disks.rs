//! The disks of this machine, which of them the work goes on, and looking through
//! folders for one to add.

use crate::config::{Config, Home};
use crate::proto::DiskInfo;
use crate::t;
use anyhow::{Context, Result, ensure};
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// The folder for work on a disk other than the one with masterbrain's own.
const FOLDER: &str = "masterbrain-work";
/// Says whose folder that is.
const MARK: &str = ".masterbrain";

/// A disk, with what only this machine's own page shows.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Disk {
    #[serde(flatten)]
    pub info: DiskInfo,
    pub label: String,
    pub removable: bool,
    /// masterbrain's own files are here.
    pub home: bool,
    /// Why work cannot go here. Empty if it can.
    pub no: String,
}

/// Which mounts are disks to a person, rather than parts of the system.
fn counts(path: &str, device: &str) -> bool {
    if cfg!(windows) {
        return true;
    }
    if cfg!(target_os = "macos") {
        // Parts of the system that a Mac loads as disks of their own.
        return path == "/" || (path.starts_with("/Volumes/") && !path.contains("Cryptex"));
    }
    path == "/" || (device.starts_with("/dev/") && !["/boot", "/efi", "/snap", "/var/", "/etc/", "/usr/"].iter().any(|p| path.starts_with(p)))
}

/// Without permissions of its own, other people on the computer could change the
/// files there while they are being built.
fn unprotected(fs: &str) -> bool {
    ["fat", "fat32", "exfat", "vfat", "msdos"].contains(&fs.to_lowercase().as_str())
}

/// Mac disks outside the computer are often told to take everyone for the owner.
#[cfg(target_os = "macos")]
fn open_to_all(path: &str) -> bool {
    const IGNORE_OWNERSHIP: u32 = 0x0020_0000;
    let Ok(path) = std::ffi::CString::new(path) else { return true };
    let mut s: libc::statfs = unsafe { std::mem::zeroed() };
    let failed = unsafe { libc::statfs(path.as_ptr(), &mut s) } != 0;
    failed || s.f_flags & IGNORE_OWNERSHIP != 0
}
#[cfg(not(target_os = "macos"))]
fn open_to_all(_: &str) -> bool {
    false
}

/// The disk that a path is on, by its place in the list.
fn disk_of<'a>(path: &Path, disks: impl Iterator<Item = &'a str>) -> Option<usize> {
    let path = path.ancestors().find_map(|a| std::fs::canonicalize(a).ok()).unwrap_or_else(|| path.to_path_buf());
    // Windows gives such paths a \\?\ prefix that disk names do not have.
    let text = path.to_string_lossy().replace(r"\\?\", "");
    disks.enumerate().filter(|(_, d)| Path::new(&text).starts_with(d)).max_by_key(|(_, d)| d.len()).map(|(i, _)| i)
}

/// All of them, and how much is free where the work goes.
pub fn survey(home: &Home, config: &Config) -> (Vec<Disk>, u64) {
    let work = home.work_dir(config);
    let list = sysinfo::Disks::new_with_refreshed_list();
    let mut seen = std::collections::HashSet::new();
    let mut disks: Vec<Disk> = list
        .iter()
        .filter(|d| d.total_space() > 0)
        .map(|d| {
            let fs = d.file_system().to_string_lossy();
            let no = if d.is_read_only() {
                t!("只能讀，不能寫", "read-only")
            } else if unprotected(&fs) {
                t!("格式是 {}，保護不了裡面的檔案", "formatted as {}, which cannot protect the files on it", fs)
            } else if open_to_all(&d.mount_point().to_string_lossy()) {
                t!(
                    "它設成忽略擁有權，保護不了裡面的檔案。在 Finder 選它，按「取得資訊」，取消最下面的「忽略此卷宗的擁有權」就可以",
                    "it ignores ownership, so it cannot protect the files on it. Select it in Finder, choose Get Info, and untick “Ignore ownership on this volume” at the bottom"
                )
            } else {
                String::new()
            };
            let mb = |b: u64| b / 1024 / 1024;
            // On Linux this is the name of the device and says little.
            let label = if cfg!(target_os = "linux") { String::new() } else { d.name().to_string_lossy().into_owned() };
            let info = DiskInfo { path: d.mount_point().to_string_lossy().into_owned(), total_mb: mb(d.total_space()), free_mb: mb(d.available_space()), ..Default::default() };
            (d.name().to_string_lossy().into_owned(), Disk { info, label, removable: d.is_removable(), home: false, no })
        })
        // One disk can be in several places. The first is the plainest.
        .filter(|(device, d)| counts(&d.info.path, device) && (cfg!(windows) || d.info.path == "/" || seen.insert(device.clone())))
        .map(|(_, d)| d)
        .collect();
    disks.sort_by(|a, b| a.info.path.cmp(&b.info.path));
    disks.dedup_by(|a, b| a.info.path == b.info.path);
    let at = |p: &Path| disk_of(p, disks.iter().map(|d| d.info.path.as_str()));
    let (home_at, work_at) = (at(&home.0), if ready(config, &work) { at(&work) } else { None });
    if let Some(d) = home_at.and_then(|i| disks.get_mut(i)) {
        d.home = true;
        // The usual folder works wherever it is. A Mac calls its first disk read-only,
        // because the system on it is.
        d.no.clear();
    }
    let free = match work_at.and_then(|i| disks.get_mut(i)) {
        Some(d) => {
            d.info.work = true;
            d.info.free_mb
        }
        // A disk that is not on the list still counts.
        None if ready(config, &work) => crate::sys::disk_free(&work),
        None => 0,
    };
    (disks, free)
}

/// Whether the chosen folder is there. A disk that was unplugged leaves nothing, and
/// making the folder again would put it on another disk.
pub fn ready(config: &Config, work: &Path) -> bool {
    config.work_dir.is_empty() || work.is_dir()
}

/// Puts new work on that disk from now on. What is running stays where it is, and
/// cleans up after itself there.
pub fn choose(home: &Home, path: &str, me: &str) -> Result<()> {
    let config = home.load()?;
    let (disks, _) = survey(home, &config);
    let d = disks.iter().find(|d| d.info.path == path).with_context(|| t!("現在找不到這顆硬碟：{}", "that disk is not there now: {}", path))?;
    let to = if d.home {
        // Here the usual folder will do, which only this user can read anyway.
        String::new()
    } else {
        ensure!(d.no.is_empty(), t!("這顆不能放工作：{}", "work cannot go on that disk: {}", d.no));
        folder_on(Path::new(path), me, &config)?.to_string_lossy().into_owned()
    };
    home.update(|c| {
        if c.work_dir != to {
            let before = std::mem::replace(&mut c.work_dir, to);
            if !before.is_empty() && !c.old_work_dirs.contains(&before) {
                c.old_work_dirs.push(before);
            }
            let now = c.work_dir.clone();
            c.old_work_dirs.retain(|d| *d != now);
        }
        Ok(())
    })
}

/// A folder on that disk which only this user can get into.
fn folder_on(disk: &Path, me: &str, config: &Config) -> Result<PathBuf> {
    // What is there counts as ours only if this machine remembers making it. Anyone
    // could have put a folder of that name on a disk that others use too.
    let ours = |d: &Path| std::iter::once(&config.work_dir).chain(&config.old_work_dirs).any(|o| Path::new(o) == d);
    for n in 1..10 {
        let dir = disk.join(if n == 1 { FOLDER.into() } else { format!("{FOLDER}-{n}") });
        if let Ok(m) = std::fs::symlink_metadata(&dir) {
            if m.is_dir() && ours(&dir) {
                protect(&dir)?;
                return Ok(dir);
            }
            continue;
        }
        std::fs::create_dir(&dir).with_context(|| t!("不能在 {} 建立資料夾", "cannot make a folder on {}", disk.display()))?;
        protect(&dir)?;
        // Nobody else was quicker.
        ensure!(std::fs::read_dir(&dir)?.next().is_none(), "{} is in use", dir.display());
        std::fs::write(dir.join(MARK), format!("{me}\n"))?;
        return Ok(dir);
    }
    anyhow::bail!(t!("{} 上已經有太多 masterbrain 的資料夾", "there are too many masterbrain folders on {}", disk.display()))
}

#[cfg(unix)]
fn protect(dir: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    Ok(std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?)
}

/// Other users of a computer may usually write to any disk but the first.
#[cfg(windows)]
fn protect(dir: &Path) -> Result<()> {
    let out = crate::sys::quiet("whoami").args(["/user", "/fo", "csv", "/nh"]).output()?;
    let text = crate::runner::decode(&out.stdout);
    let me = text.trim().rsplit(',').next().unwrap_or("").trim_matches('"').to_string();
    ensure!(me.starts_with("S-1-"), "whoami: {text}");
    // This user, the system and administrators, as in the user's own folder.
    let all = [me.as_str(), "S-1-5-18", "S-1-5-32-544"].map(|s| format!("*{s}:(OI)(CI)F"));
    let out = crate::sys::quiet("icacls").arg(dir).args(["/inheritance:r", "/grant:r"]).args(all).output()?;
    ensure!(out.status.success(), "icacls: {}{}", crate::runner::decode(&out.stdout), crate::runner::decode(&out.stderr));
    Ok(())
}

/// What jobs of an earlier run left behind, also on disks that were used before.
pub fn clean(home: &Home) {
    let Ok(config) = home.load() else { return };
    let mut all: Vec<PathBuf> = vec![home.path("work")];
    all.extend(std::iter::once(&config.work_dir).chain(&config.old_work_dirs).filter(|d| !d.is_empty()).map(PathBuf::from));
    let now = home.work_dir(&config);
    for d in all {
        let _ = std::fs::remove_dir_all(d.join("jobs"));
        // What is kept for later jobs is of no use where those will not be.
        if d == now {
            crate::reuse::distrust(&d);
        } else {
            crate::reuse::clear(&d);
        }
    }
    if config.old_work_dirs.is_empty() {
        return;
    }
    let left = |d: &str| {
        let d = Path::new(d);
        // Goes only if nothing else is in it.
        let only_mark = std::fs::read_dir(d).is_ok_and(|l| l.flatten().all(|e| e.file_name() == MARK));
        if only_mark {
            let _ = std::fs::remove_file(d.join(MARK));
            let _ = std::fs::remove_dir(d);
        }
        // One that is still there, or on a disk that is unplugged, is looked at again next time.
        d.exists() || !d.parent().is_some_and(Path::is_dir)
    };
    let left: Vec<String> = config.old_work_dirs.iter().filter(|d| left(d)).cloned().collect();
    let _ = home.update(|c| {
        c.old_work_dirs = left;
        Ok(())
    });
}

// ---- Looking through folders ----

#[derive(Debug, Serialize)]
pub struct Folder {
    pub name: String,
    pub path: String,
    /// Looks like something to add.
    pub project: bool,
}

#[derive(Debug, Serialize)]
pub struct Folders {
    /// Empty: the start, with the disks.
    pub path: String,
    pub up: Option<String>,
    pub project: bool,
    pub folders: Vec<Folder>,
    /// There are more than are shown.
    pub more: bool,
}

fn is_project(dir: &Path) -> bool {
    let Ok(list) = std::fs::read_dir(dir) else { return false };
    list.flatten().take(500).any(|e| {
        let n = e.file_name().to_string_lossy().to_lowercase();
        n == ".git" || n == crate::project::FILE || [".sln", ".slnx", ".csproj", ".vbproj", ".fsproj"].iter().any(|x| n.ends_with(x))
    })
}

fn hidden(e: &std::fs::DirEntry) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // Hidden, or part of the system.
        if e.metadata().is_ok_and(|m| m.file_attributes() & 6 != 0) {
            return true;
        }
    }
    let n = e.file_name();
    let n = n.to_string_lossy();
    n.starts_with(['.', '$']) || (cfg!(target_os = "macos") && n == "Library")
}

/// The folders in one folder, by name only. With an empty path, where to start.
pub fn folders(home: &Home, path: &str) -> Result<Folders> {
    if path.is_empty() {
        let user = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).map(PathBuf::from).filter(|p| p.is_dir());
        let mut list: Vec<Folder> =
            user.iter().map(|u| Folder { name: t!("我的資料夾", "My folder"), path: u.to_string_lossy().into_owned(), project: false }).collect();
        for d in survey(home, &home.load()?).0 {
            let name = if d.label.is_empty() { d.info.path.clone() } else { format!("{}  {}", d.info.path, d.label) };
            list.push(Folder { name, path: d.info.path, project: false });
        }
        return Ok(Folders { path: String::new(), up: None, project: false, folders: list, more: false });
    }
    let dir = Path::new(path);
    ensure!(dir.is_absolute(), t!("請寫完整路徑", "give a full path"));
    let read = std::fs::read_dir(dir).with_context(|| t!("打不開這個資料夾：{}", "that folder cannot be opened: {}", path))?;
    // Follows links to folders, as Explorer and Finder do.
    let mut names: Vec<String> = read.flatten().filter(|e| !hidden(e) && e.path().is_dir()).map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    names.sort_by_key(|n| n.to_lowercase());
    let more = names.len() > 500;
    names.truncate(500);
    // A slow disk must not make the person wait for the hints.
    let start = Instant::now();
    let folders = names
        .into_iter()
        .map(|name| {
            let p = dir.join(&name);
            Folder { project: start.elapsed() < Duration::from_secs(1) && is_project(&p), path: p.to_string_lossy().into_owned(), name }
        })
        .collect();
    let up = dir.parent().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
    Ok(Folders { path: path.into(), up: Some(up), project: is_project(dir), folders, more })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{temp, write};

    #[test]
    fn the_disks_of_this_machine_are_listed_with_the_one_in_use() {
        let d = temp();
        let home = Home::at(d.path().into()).unwrap();
        let (disks, free) = survey(&home, &Config::default());
        assert!(!disks.is_empty() && free > 0, "{disks:?}");
        assert_eq!(disks.iter().filter(|d| d.home).count(), 1, "{disks:?}");
        assert!(disks.iter().any(|d| d.home && d.info.work && d.info.free_mb == free), "{disks:?}");
        assert!(disks.iter().all(|d| d.info.total_mb >= d.info.free_mb && !d.info.path.is_empty()), "{disks:?}");
        if cfg!(windows) {
            assert!(disks.iter().any(|d| d.info.path == r"C:\"), "{disks:?}");
        }
        // Choosing the disk that masterbrain is on keeps the usual folder.
        let own = disks.iter().find(|d| d.home).unwrap().info.path.clone();
        choose(&home, &own, "me").unwrap();
        assert_eq!(home.load().unwrap().work_dir, "");
        assert!(choose(&home, "/no/such/disk", "me").is_err());
    }

    #[test]
    fn work_goes_into_a_folder_of_its_own_that_is_left_clean() {
        let (d, disk) = (temp(), temp());
        let home = Home::at(d.path().into()).unwrap();
        // Another user's folder is not touched, nor is a file in the way.
        write(disk.path(), "masterbrain-work/.masterbrain", "me");
        write(disk.path(), "masterbrain-work-2", "a file");
        let dir = folder_on(disk.path(), "me", &Config::default()).unwrap();
        assert!(dir.ends_with("masterbrain-work-3"));
        let known = Config { work_dir: dir.to_string_lossy().into_owned(), ..Default::default() };
        assert_eq!(folder_on(disk.path(), "me", &known).unwrap(), dir);
        write(&dir, "jobs/x/out.txt", "still writable");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(dir.metadata().unwrap().permissions().mode() & 0o777, 0o700);
        }
        #[cfg(windows)]
        {
            let out = crate::sys::quiet("icacls").arg(&dir).output().unwrap();
            let text = crate::runner::decode(&out.stdout);
            assert_eq!(text.matches("(F)").count(), 3, "{text}");
            assert!(!text.contains("(I)"), "{text}");
        }

        // It is on another disk now, and what is left on this one goes at the next start.
        let gone = disk.path().join("unplugged/masterbrain-work").to_string_lossy().into_owned();
        home.update(|c| {
            c.old_work_dirs = vec![dir.to_string_lossy().into_owned(), gone.clone()];
            Ok(())
        })
        .unwrap();
        // Something of the person's own keeps it there.
        write(&dir, "notes.txt", "mine");
        write(&dir, "kept/0123451/bin/a.dll", "built");
        clean(&home);
        assert!(dir.join("notes.txt").exists() && dir.join(MARK).exists() && !dir.join("jobs").exists() && !dir.join("kept").exists());
        assert_eq!(home.load().unwrap().old_work_dirs.len(), 2);
        std::fs::remove_file(dir.join("notes.txt")).unwrap();
        clean(&home);
        assert!(!dir.exists() && disk.path().join("masterbrain-work").exists());
        assert_eq!(home.load().unwrap().old_work_dirs, [gone]);
    }

    #[test]
    fn a_disk_that_was_unplugged_has_no_room() {
        let d = temp();
        let home = Home::at(d.path().join("home")).unwrap();
        let config = Config { work_dir: d.path().join("gone").to_string_lossy().into_owned(), ..Default::default() };
        let (disks, free) = survey(&home, &config);
        assert!(free == 0 && !disks.iter().any(|d| d.info.work));
    }

    #[test]
    fn folders_are_shown_by_name_and_projects_stand_out() {
        let d = temp();
        let home = Home::at(d.path().join("home")).unwrap();
        for f in ["code/erp/Erp.sln", "code/Notes/a.txt", "code/.secret/x", "code/file.txt"] {
            write(d.path(), f, "");
        }
        let at = d.path().join("code").to_string_lossy().into_owned();
        let v = folders(&home, &at).unwrap();
        assert_eq!(v.folders.iter().map(|f| (f.name.as_str(), f.project)).collect::<Vec<_>>(), [("erp", true), ("Notes", false)]);
        assert_eq!(v.up.as_deref(), Some(&*d.path().to_string_lossy()));
        assert!(!v.project && folders(&home, &v.folders[0].path).unwrap().project);
        let start = folders(&home, "").unwrap();
        assert!(!start.folders.is_empty() && start.up.is_none());
        assert!(folders(&home, "code").is_err() && folders(&home, &d.path().join("none").to_string_lossy()).is_err());
    }
}
