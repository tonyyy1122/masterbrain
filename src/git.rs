//! Each task gets its own branch in its own folder, and comes back to the main
//! branch only when the person says so.

use crate::blobs::{Store, safe_join, tree_hash};
use crate::project::{self, Project};
use crate::proto::{FileRef, Signed};
use crate::{sys, t};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// What this machine remembers about a task that it started.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Place {
    /// The folder that the person works in.
    pub repo: PathBuf,
    /// The task's own folder.
    pub folder: PathBuf,
    pub branch: String,
    pub main: String,
    pub title: String,
    /// The code that was last sent out to be worked on.
    #[serde(default)]
    pub sent: String,
    /// The order that went with it.
    #[serde(default)]
    pub order: Option<Signed>,
    /// The develop job whose changes are already in the folder.
    #[serde(default)]
    pub applied: String,
}

fn git(dir: &Path, args: &[&str]) -> Result<String> {
    let out = sys::quiet("git")
        .current_dir(dir)
        // Programs that git would start by itself: a task's branch may have changed them.
        .args(["-c", "core.quotepath=off", "-c", "core.hooksPath=/dev/null", "-c", "core.fsmonitor=false"])
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .context(t!("找不到 git", "git was not found"))?;
    if !out.status.success() {
        let text = format!("{}{}", String::from_utf8_lossy(&out.stderr), String::from_utf8_lossy(&out.stdout));
        bail!("git {}: {}", args[0], text.trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim_end().to_string())
}

/// A short, safe branch name from a title in any language.
fn slug(title: &str) -> String {
    let s: String = title.to_lowercase().chars().map(|c| if c.is_alphanumeric() { c } else { '-' }).collect();
    let s: Vec<&str> = s.split('-').filter(|p| !p.is_empty()).collect();
    s.join("-").chars().take(30).collect::<String>().trim_matches('-').to_string()
}

/// Files that are in git although .gitignore names them. git goes on with those,
/// while `project::scan` leaves them out. Empty where there is no git.
pub fn tracked_but_ignored(dir: &Path) -> Vec<String> {
    let list = git(dir, &["ls-files", "--cached", "--ignored", "--exclude-standard", "-z"]).unwrap_or_default();
    list.split('\0').filter(|f| !f.is_empty()).map(str::to_string).collect()
}

pub fn is_repo(dir: &Path) -> bool {
    git(dir, &["rev-parse", "--is-inside-work-tree"]).is_ok()
}

fn main_branch(repo: &Path) -> Result<String> {
    for b in ["main", "master"] {
        if git(repo, &["rev-parse", "--verify", "--quiet", &format!("refs/heads/{b}")]).is_ok() {
            return Ok(b.into());
        }
    }
    git(repo, &["symbolic-ref", "--short", "HEAD"]).context(t!("找不到主分支", "no main branch was found"))
}

/// Makes the branch and its folder, next to the project's own folder.
pub fn start(repo: &Path, title: &str) -> Result<Place> {
    let top = PathBuf::from(
        git(repo, &["rev-parse", "--show-toplevel"])
            .context(t!("這個資料夾不是 git 專案，不能開分支", "this folder is not a git project, so it cannot have branches"))?,
    );
    let main = main_branch(&top)?;
    let tail = format!("{:04x}", rand::random::<u16>());
    let name = match slug(title) {
        s if s.is_empty() => format!("task-{tail}"),
        s => format!("{s}-{tail}"),
    };
    let base = top.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let folder = top.parent().context("no parent folder")?.join(format!("{base}-tasks")).join(&name);
    let branch = format!("masterbrain/{name}");
    git(&top, &["worktree", "add", "-b", &branch, &folder.to_string_lossy(), &main])?;
    Ok(Place { repo: top, folder, branch, main, title: title.into(), sent: String::new(), order: None, applied: String::new() })
}

/// Puts a develop session's changes into the task's folder.
pub fn apply(place: &Place, files: &[FileRef], deleted: &[String], store: &Store) -> Result<()> {
    for d in deleted {
        let p = safe_join(&place.folder, d)?;
        match std::fs::remove_file(&p) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
            _ => {}
        }
    }
    store.lay_out(files, &place.folder)
}

/// Identifies the code in the task's folder as it is now.
pub fn tree(place: &Place, store: &Store) -> Result<String> {
    let p = Project::load_near(&place.folder, &place.repo)?;
    Ok(tree_hash(&project::scan(&place.folder, &p, store)?.files))
}

/// Changed files that were held back as secrets. They were never tested and must
/// not slip into the project's history.
pub fn secrets_changed(place: &Place, store: &Store) -> Result<Vec<String>> {
    let p = Project::load_near(&place.folder, &place.repo)?;
    let held = project::scan(&place.folder, &p, store)?.held_back;
    let status = git(&place.folder, &["status", "--porcelain", "-z", "--untracked-files=all"])?;
    let changed: std::collections::HashSet<&str> = status.split('\0').filter_map(|l| l.get(3..)).collect();
    Ok(held.into_iter().filter(|h| changed.contains(h.as_str())).collect())
}

pub fn commit(place: &Place) -> Result<()> {
    git(&place.folder, &["add", "-A"])?;
    if !git(&place.folder, &["status", "--porcelain"])?.is_empty() {
        git(&place.folder, &["commit", "-m", &place.title])?;
    }
    Ok(())
}

#[derive(Debug, Default, Serialize)]
pub struct Preview {
    pub files: Vec<String>,
    /// Commits on the main branch that the task has not seen. The merged result
    /// has then not been tested as a whole.
    pub behind: usize,
    pub into: String,
}

pub fn preview(place: &Place) -> Result<Preview> {
    let list = |s: String| s.lines().map(str::to_string).collect::<Vec<_>>();
    let mut files = list(git(&place.folder, &["diff", "--stat=100", &format!("{}...HEAD", place.main)])?);
    files.extend(list(git(&place.folder, &["status", "--short"])?));
    let behind = git(&place.folder, &["rev-list", "--count", &format!("HEAD..{}", place.main)])?.parse().unwrap_or(0);
    Ok(Preview { files, behind, into: place.main.clone() })
}

#[derive(Debug, PartialEq)]
pub enum Merge {
    Done(String),
    /// Nothing was changed. These files need a person.
    Conflict(Vec<String>),
}

/// Merges the task's branch into the main one, or leaves everything as it was.
pub fn merge(place: &Place) -> Result<Merge> {
    ensure!(git(&place.folder, &["status", "--porcelain"])?.is_empty(), t!("任務資料夾裡還有沒提交的改動", "the task's folder still has uncommitted changes"));
    // Merge where the main branch is open, or in a passing folder if it is not open anywhere.
    let open = checked_out(&place.repo, &place.main)?;
    let (dir, passing) = match open {
        Some(d) => {
            ensure!(
                git(&d, &["status", "--porcelain", "--untracked-files=no"])?.is_empty(),
                t!(
                    "主分支的資料夾裡有還沒提交的改動（{}），先提交或收起來再合併",
                    "the main branch's folder has uncommitted changes ({}); commit or stash them first",
                    d.display()
                )
            );
            (d, false)
        }
        None => {
            let d = place.folder.with_extension("merge");
            git(&place.repo, &["worktree", "add", &d.to_string_lossy(), &place.main])?;
            (d, true)
        }
    };
    let message = format!("Merge: {}", place.title);
    let result = match git(&dir, &["merge", "--no-ff", "-m", &message, &place.branch]) {
        Ok(_) => git(&dir, &["rev-parse", "HEAD"]).map(Merge::Done),
        Err(e) => {
            let files: Vec<String> = git(&dir, &["diff", "--name-only", "--diff-filter=U"]).unwrap_or_default().lines().map(str::to_string).collect();
            let _ = git(&dir, &["merge", "--abort"]);
            if files.is_empty() { Err(e) } else { Ok(Merge::Conflict(files)) }
        }
    };
    if passing {
        let _ = git(&place.repo, &["worktree", "remove", "--force", &dir.to_string_lossy()]);
    }
    result
}

fn checked_out(repo: &Path, branch: &str) -> Result<Option<PathBuf>> {
    let mut at = None;
    for l in git(repo, &["worktree", "list", "--porcelain"])?.lines() {
        if let Some(p) = l.strip_prefix("worktree ") {
            at = Some(PathBuf::from(p));
        } else if l == format!("branch refs/heads/{branch}") {
            return Ok(at);
        }
    }
    Ok(None)
}

/// Tidies up after a merge. Both commands refuse if anything would be lost.
pub fn finish(place: &Place) -> Result<()> {
    git(&place.repo, &["worktree", "remove", &place.folder.to_string_lossy()])?;
    git(&place.repo, &["branch", "-d", &place.branch])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{Temp, temp, write};

    fn repo() -> (Temp, PathBuf) {
        let d = temp();
        let r = d.path().join("erp");
        std::fs::create_dir_all(&r).unwrap();
        git(&r, &["init", "-b", "master"]).unwrap();
        git(&r, &["config", "user.name", "t"]).unwrap();
        git(&r, &["config", "user.email", "t@example.com"]).unwrap();
        // Windows runners turn line ends into CRLF, which is not what is tested here.
        git(&r, &["config", "core.autocrlf", "false"]).unwrap();
        write(&r, "a.txt", "one\n");
        write(&r, "b.txt", "one\n");
        git(&r, &["add", "-A"]).unwrap();
        git(&r, &["commit", "-m", "first"]).unwrap();
        (d, r)
    }

    #[test]
    fn files_in_git_that_do_not_go_are_named() {
        let (d, r) = repo();
        for n in ["Log/a.cs", "Log/tmp.cs", "docs/log/b.md", "app.log"] {
            write(&r, n, "x");
        }
        git(&r, &["add", "-A"]).unwrap();
        // Named only now, so git goes on with them.
        write(&r, ".gitignore", "[Ll]og/\n*.log\n");
        write(&r, "Log/new.cs", "never in git");
        std::fs::remove_file(r.join("Log/tmp.cs")).unwrap();
        let store = Store::at(d.path().join("store")).unwrap();
        let left = |p: Project| project::left_out(&r, &p, &project::scan(&r, &p, &store).unwrap()).unwrap();
        assert_eq!(left(Project { exclude: vec!["docs/".into()], ..Default::default() }), ["Log/a.cs", "app.log"]);
        assert!(left(Project { exclude: vec!["docs/".into()], include: vec!["Log/".into(), "*.log".into()], ..Default::default() }).is_empty());
        assert!(project::left_out(d.path(), &Project::default(), &project::Scan::default()).unwrap().is_empty(), "no git there");
    }

    #[test]
    fn two_tasks_do_not_disturb_each_other_and_both_come_back() {
        let (_d, r) = repo();
        let (x, y) = (start(&r, "修復 登入!").unwrap(), start(&r, "修復 登入!").unwrap());
        assert_ne!(x.folder, y.folder);
        assert!(x.branch.starts_with("masterbrain/修復-登入-"), "{}", x.branch);
        write(&x.folder, "a.txt", "two\n");
        write(&y.folder, "b.txt", "two\n");
        for p in [&x, &y] {
            commit(p).unwrap();
            assert!(matches!(merge(p).unwrap(), Merge::Done(_)));
            finish(p).unwrap();
            assert!(!p.folder.exists());
        }
        assert_eq!(std::fs::read_to_string(r.join("a.txt")).unwrap(), "two\n");
        assert_eq!(std::fs::read_to_string(r.join("b.txt")).unwrap(), "two\n");
    }

    #[test]
    fn a_conflict_stops_and_leaves_main_as_it_was() {
        let (_d, r) = repo();
        let x = start(&r, "x").unwrap();
        write(&x.folder, "a.txt", "theirs\n");
        commit(&x).unwrap();
        write(&r, "a.txt", "mine\n");
        git(&r, &["commit", "-am", "mine"]).unwrap();
        let before = git(&r, &["rev-parse", "HEAD"]).unwrap();
        assert_eq!(preview(&x).unwrap().behind, 1);
        assert_eq!(merge(&x).unwrap(), Merge::Conflict(vec!["a.txt".into()]));
        assert_eq!(git(&r, &["rev-parse", "HEAD"]).unwrap(), before);
        assert_eq!(git(&r, &["status", "--porcelain"]).unwrap(), "");
        assert!(x.folder.exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_branch_cannot_bring_programs_that_git_starts() {
        use std::os::unix::fs::PermissionsExt;
        let (_d, r) = repo();
        // As husky and others do: the hooks are ordinary files in the project.
        git(&r, &["config", "core.hooksPath", "scripts/hooks"]).unwrap();
        let x = start(&r, "x").unwrap();
        let mark = r.join("ran");
        for h in ["pre-commit", "commit-msg", "post-commit", "pre-merge-commit", "post-merge", "post-checkout"] {
            for at in [&x.folder, &r] {
                write(at, &format!("scripts/hooks/{h}"), &format!("#!/bin/sh\ntouch {}\n", mark.display()));
                std::fs::set_permissions(at.join("scripts/hooks").join(h), std::fs::Permissions::from_mode(0o755)).unwrap();
            }
        }
        std::fs::remove_dir_all(r.join("scripts")).unwrap();
        write(&x.folder, "a.txt", "two\n");
        commit(&x).unwrap();
        assert!(matches!(merge(&x).unwrap(), Merge::Done(_)));
        finish(&x).unwrap();
        assert!(!mark.exists(), "a hook from the branch was run");
    }

    #[test]
    fn secrets_that_git_does_not_ignore_are_noticed() {
        let (d, r) = repo();
        write(&r, crate::project::FILE, "project = 'x'\n");
        write(&r, "old.pem", "x");
        git(&r, &["add", "-A"]).unwrap();
        git(&r, &["commit", "-m", "second"]).unwrap();
        let x = start(&r, "x").unwrap();
        let store = Store::at(d.path().join("store")).unwrap();
        assert!(secrets_changed(&x, &store).unwrap().is_empty(), "already in the history");
        write(&x.folder, "conf/.env", "PASSWORD=1");
        write(&x.folder, "b.txt", "two\n");
        assert_eq!(secrets_changed(&x, &store).unwrap(), ["conf/.env"]);
    }

    #[test]
    fn unsaved_work_on_main_blocks_the_merge() {
        let (_d, r) = repo();
        let x = start(&r, "x").unwrap();
        write(&x.folder, "a.txt", "two\n");
        commit(&x).unwrap();
        write(&r, "b.txt", "not committed\n");
        assert!(merge(&x).is_err());
        assert_eq!(std::fs::read_to_string(r.join("b.txt")).unwrap(), "not committed\n");
    }

    #[test]
    fn works_while_another_branch_is_open() {
        let (_d, r) = repo();
        git(&r, &["checkout", "-b", "other"]).unwrap();
        let x = start(&r, "x").unwrap();
        write(&x.folder, "a.txt", "two\n");
        commit(&x).unwrap();
        assert!(matches!(merge(&x).unwrap(), Merge::Done(_)));
        assert_eq!(git(&r, &["show", "master:a.txt"]).unwrap(), "two");
        assert_eq!(git(&r, &["symbolic-ref", "--short", "HEAD"]).unwrap(), "other");
    }
}
