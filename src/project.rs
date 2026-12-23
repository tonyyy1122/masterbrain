//! A project's `masterbrain.toml`, and collecting the files to send.

use crate::blobs::{Store, safe_join};
use crate::proto::*;
use crate::t;
use anyhow::{Context, Result, ensure};
use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub const FILE: &str = "masterbrain.toml";

/// Never sent unless named in `send_anyway`: keys, passwords and database copies.
const SECRETS: &[&str] = &[
    ".env",
    ".env.*",
    "*.pfx",
    "*.p12",
    "*.pem",
    "*.key",
    "*.kdbx",
    "id_rsa*",
    "id_ed25519*",
    "*.ppk",
    "*.publishsettings",
    "*.bak",
    "*.mdf",
    "*.ldf",
    "*.ndf",
    "*.bacpac",
    "*.dacpac",
    "*.dump",
];
const NOT_SECRETS: &[&str] = &[".env.example", ".env.sample", ".env.template"];

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Project {
    pub project: String,
    /// Tasks to pass, in order, before a merge.
    #[serde(default)]
    pub flow: Vec<String>,
    #[serde(default)]
    pub exclude: Vec<String>,
    /// Files to send although git ignores them.
    #[serde(default)]
    pub include: Vec<String>,
    /// Files to send although they look like secrets.
    #[serde(default)]
    pub send_anyway: Vec<String>,
    /// Limits for Claude Code sessions on other machines. Absent: no sessions.
    #[serde(default)]
    pub develop: Option<Develop>,
    #[serde(default)]
    pub tasks: BTreeMap<String, Task>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Develop {
    #[serde(default)]
    pub max_turns: u32,
    #[serde(default)]
    pub max_budget_usd: Option<f64>,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub memory_mb: u64,
    #[serde(default)]
    pub machine: String,
}

pub fn patterns(list: &[impl AsRef<str>]) -> Result<GlobSet> {
    let mut b = GlobSetBuilder::new();
    for p in list {
        let p = p.as_ref().replace('\\', "/");
        let p = p.trim_start_matches("./");
        let mut add = |p: &str| -> Result<()> {
            b.add(GlobBuilder::new(p).case_insensitive(true).literal_separator(true).build()?);
            Ok(())
        };
        // As in .gitignore: a bare name matches anywhere, a folder means what is in it.
        let anywhere = if p.trim_end_matches('/').contains('/') { p.to_string() } else { format!("**/{p}") };
        add(anywhere.trim_end_matches('/'))?;
        add(&format!("{}/**", anywhere.trim_end_matches('/')))?;
    }
    Ok(b.build()?)
}

pub fn check_task(name: &str, t: &Task) -> Result<()> {
    let ok = !name.is_empty() && name.len() <= 60 && name.chars().all(|c| c.is_alphanumeric() || "-_".contains(c));
    ensure!(ok, t!("任务名称只能用文字、数字、- 和 _：{:?}", "task names may only have letters, digits, - and _: {:?}", name));
    ensure!(
        ["", "windows", "macos", "linux"].contains(&t.needs.os.as_str()),
        t!("{}：os 要写 windows、macos 或 linux", "{}: os must be windows, macos or linux", name)
    );
    if t.kind != Kind::Develop {
        ensure!(!t.steps.is_empty(), t!("{}：至少要有一个步骤", "{}: needs at least one step", name));
    }
    for s in &t.steps {
        ensure!(s.run.first().is_some_and(|p| !p.is_empty()), t!("{}：步骤“{}”没有写 run", "{}: step \"{}\" has no run", name, s.name));
        if !s.dir.is_empty() {
            safe_join(Path::new("/x"), &s.dir)?;
        }
    }
    if matches!(t.kind, Kind::Build | Kind::Test) {
        ensure!(t.needs.memory_mb > 0, t!("{}：要填 needs.memory_mb，才能按内存派工", "{}: set needs.memory_mb, so it can be placed by memory", name));
        ensure!(t.vm.is_none(), t!("{}：只有 vmtest 能写 vm", "{}: only a vmtest may have vm", name));
    }
    patterns(&t.outputs)?;
    Ok(())
}

impl Project {
    /// The settings in a task's own folder, or the ones next to it in the main
    /// folder if they were never committed.
    pub fn load_near(dir: &Path, main: &Path) -> Result<Project> {
        Project::load(if dir.join(FILE).is_file() { dir } else { main })
    }

    pub fn load(dir: &Path) -> Result<Project> {
        let path = dir.join(FILE);
        let raw = std::fs::read_to_string(&path).with_context(|| {
            t!("{} 里没有 {}，请先在进度页加入这个项目", "there is no {1} in {0}; add the project on the masterbrain page first", dir.display(), FILE)
        })?;
        let mut p: Project = toml::from_str(&raw).with_context(|| format!("{}", path.display()))?;
        ensure!(!p.project.trim().is_empty(), t!("{} 要有 project 名称", "{} needs a project name", FILE));
        for f in &p.flow {
            ensure!(p.tasks.contains_key(f), t!("flow 里的“{}”不在 tasks 里", "\"{}\" in flow is not in tasks", f));
        }
        // .NET Framework and Windows desktop projects only build on Windows. Say
        // so here rather than let a Mac try and fail.
        let windows_only = crate::dotnet::windows_only(dir);
        for (name, task) in &mut p.tasks {
            let builds = task.steps.iter().any(|s| s.run.first().is_some_and(|r| r == "dotnet" || r == "msbuild"));
            let msbuild = task.steps.iter().any(|s| s.run.first().is_some_and(|r| r == "msbuild"));
            if matches!(task.kind, Kind::Build | Kind::Test) && (msbuild || (builds && windows_only.is_some())) {
                ensure!(
                    task.needs.os.is_empty() || task.needs.os == "windows",
                    t!(
                        "{}：这个项目只能在 Windows 上编译（{}）",
                        "{}: this project only builds on Windows ({})",
                        name,
                        windows_only.as_deref().unwrap_or("MSBuild")
                    )
                );
                task.needs.os = "windows".into();
            }
            for s in &task.steps {
                if let Some(tool) = s.run.first().filter(|r| crate::sys::TOOLS.contains(&r.as_str()) && task.kind != Kind::VmTest)
                    && !task.needs.tools.contains(tool)
                {
                    task.needs.tools.push(tool.clone());
                }
            }
            check_task(name, task)?;
        }
        Ok(p)
    }

    /// The jobs to run for these task names, or for the whole flow.
    pub fn chain(&self, names: &[String], develop: bool) -> Result<Vec<ChainItem>> {
        let mut out = vec![];
        if develop {
            let d = self.develop.as_ref().context(t!(
                "这个项目还没有允许在别的电脑上开发：先在 masterbrain.toml 加 [develop]",
                "this project does not allow development on other machines yet: add [develop] to masterbrain.toml"
            ))?;
            out.push(ChainItem {
                name: "develop".into(),
                task: Task {
                    kind: Kind::Develop,
                    needs: Needs { memory_mb: d.memory_mb.max(1024), cpus: 1, tools: vec!["claude".into()], machine: d.machine.clone(), ..Default::default() },
                    steps: vec![],
                    outputs: vec![],
                    timeout_minutes: 60,
                    vm: None,
                    develop: Some(DevelopOptions {
                        max_turns: if d.max_turns == 0 { 50 } else { d.max_turns },
                        max_budget_usd: d.max_budget_usd,
                        model: d.model.clone(),
                    }),
                },
            });
        }
        let names = if names.is_empty() { &self.flow } else { names };
        for n in names {
            let task = self.tasks.get(n).with_context(|| {
                t!("没有叫“{}”的任务，有的是：{}", "there is no task \"{}\"; there are: {}", n, self.tasks.keys().cloned().collect::<Vec<_>>().join(", "))
            })?;
            out.push(ChainItem { name: n.clone(), task: task.clone() });
        }
        ensure!(!out.is_empty(), t!("masterbrain.toml 的 flow 是空的", "flow in masterbrain.toml is empty"));
        Ok(out)
    }
}

#[derive(Debug, Default)]
pub struct Scan {
    pub files: Vec<FileRef>,
    /// Left out because they look like secrets or database copies.
    pub held_back: Vec<String>,
}

/// Lists a project's files and stores their content, leaving out what git
/// ignores, links, and anything that looks like a secret.
pub fn scan(dir: &Path, p: &Project, store: &Store) -> Result<Scan> {
    let (secret, fine) = (patterns(SECRETS)?, patterns(NOT_SECRETS)?);
    let (exclude, anyway, include) = (patterns(&p.exclude)?, patterns(&p.send_anyway)?, patterns(&p.include)?);
    let mut paths: Vec<PathBuf> = vec![];
    let mut walk = |ignored: bool| -> Result<()> {
        let mut w = ignore::WalkBuilder::new(dir);
        w.hidden(false).require_git(false).follow_links(false).ignore(false).git_global(!ignored).git_ignore(!ignored).git_exclude(!ignored).parents(!ignored);
        w.filter_entry(|e| !matches!(e.file_name().to_str(), Some(".git" | ".vs" | "masterbrain-out")));
        for e in w.build() {
            let e = e?;
            // Links are left out: they could lead to files outside the project.
            if e.file_type().is_some_and(|t| t.is_file()) {
                let rel = e.path().strip_prefix(dir)?.to_path_buf();
                if !ignored || include.is_match(&rel) {
                    paths.push(rel);
                }
            }
        }
        Ok(())
    };
    walk(false)?;
    if !p.include.is_empty() {
        walk(true)?;
    }
    paths.sort();
    paths.dedup();

    let mut out = Scan::default();
    for rel in paths {
        if exclude.is_match(&rel) {
            continue;
        }
        let name = rel.to_str().with_context(|| t!("档名不是 UTF-8：{:?}", "file name is not UTF-8: {:?}", rel))?.replace('\\', "/");
        if secret.is_match(&rel) && !fine.is_match(&rel) && !anyway.is_match(&rel) {
            out.held_back.push(name);
            continue;
        }
        let full = dir.join(&rel);
        #[cfg(unix)]
        let exec = {
            use std::os::unix::fs::PermissionsExt;
            full.metadata()?.permissions().mode() & 0o111 != 0
        };
        #[cfg(not(unix))]
        let exec = false;
        let (hash, size) = store.add(&full).with_context(|| name.clone())?;
        out.files.push(FileRef { path: name, hash, size, exec });
    }
    Ok(out)
}

/// Collects the files in a job's folder that match the patterns.
pub fn collect(dir: &Path, globs: &[String], store: &Store) -> Result<Vec<FileRef>> {
    let set = patterns(globs)?;
    let mut out = vec![];
    if globs.is_empty() {
        return Ok(out);
    }
    for e in ignore::WalkBuilder::new(dir).standard_filters(false).follow_links(false).build() {
        let e = e?;
        let rel = e.path().strip_prefix(dir)?;
        if e.file_type().is_some_and(|t| t.is_file()) && set.is_match(rel) {
            let path = rel.to_string_lossy().replace('\\', "/");
            let (hash, size) = store.add(e.path())?;
            out.push(FileRef { path, hash, size, exec: false });
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{temp, write};

    fn names(s: &Scan) -> Vec<&str> {
        s.files.iter().map(|f| f.path.as_str()).collect()
    }

    #[test]
    fn secrets_and_ignored_files_stay_home() {
        let (d, s) = (temp(), temp());
        for (n, t) in [
            (".gitignore", "bin/\nlib/\n"),
            ("src/Main.cs", "x"),
            ("bin/out.dll", "x"),
            ("lib/vendor.dll", "x"),
            (".env", "PASSWORD=1"),
            (".env.example", "PASSWORD="),
            ("cert/site.PFX", "x"),
            ("cert/dev.pfx", "x"),
            ("db/erp.bak", "x"),
            ("docs/big.psd", "x"),
            (".git/config", "x"),
            ("sql/create.sql", "x"),
        ] {
            write(d.path(), n, t);
        }
        let p = Project { exclude: vec!["*.psd".into()], include: vec!["lib/".into()], send_anyway: vec!["cert/dev.pfx".into()], ..Default::default() };
        let scan = scan(d.path(), &p, &Store::at(s.path().into()).unwrap()).unwrap();
        assert_eq!(names(&scan), [".env.example", ".gitignore", "cert/dev.pfx", "lib/vendor.dll", "sql/create.sql", "src/Main.cs"]);
        assert_eq!(scan.held_back, [".env", "cert/site.PFX", "db/erp.bak"]);
    }

    #[cfg(unix)]
    #[test]
    fn links_are_not_followed_out_of_the_project() {
        let (d, s, other) = (temp(), temp(), temp());
        write(other.path(), "private.txt", "x");
        write(d.path(), "a.txt", "x");
        std::os::unix::fs::symlink(other.path(), d.path().join("link")).unwrap();
        std::os::unix::fs::symlink(other.path().join("private.txt"), d.path().join("b.txt")).unwrap();
        let scan = scan(d.path(), &Project::default(), &Store::at(s.path().into()).unwrap()).unwrap();
        assert_eq!(names(&scan), ["a.txt"]);
    }

    #[test]
    fn typos_in_the_file_are_reported() {
        let d = temp();
        write(d.path(), FILE, "project = 'x'\n[tasks.build]\nkind = 'build'\nneeds = { memory_mb = 1000 }\nstep = []\n");
        assert!(Project::load(d.path()).is_err());
        write(d.path(), FILE, "project = 'x'\n[tasks.build]\nkind = 'build'\nsteps = [{ name = 'a', run = ['make'] }]\n");
        assert!(format!("{:#}", Project::load(d.path()).unwrap_err()).contains("memory_mb"));
    }

    #[test]
    fn framework_projects_are_tied_to_windows() {
        let d = temp();
        write(d.path(), "App/App.csproj", crate::dotnet::tests::OLD);
        let toml = |os: &str| {
            format!(
                "project = 'x'\nflow = ['build']\n[tasks.build]\nkind = 'build'\nneeds = {{ memory_mb = 1000{os} }}\nsteps = [{{ name = 'a', run = ['msbuild', 'App.sln'] }}]\n"
            )
        };
        write(d.path(), FILE, &toml(""));
        let p = Project::load(d.path()).unwrap();
        assert_eq!(p.tasks["build"].needs.os, "windows");
        assert_eq!(p.tasks["build"].needs.tools, ["msbuild"]);
        write(d.path(), FILE, &toml(", os = 'macos'"));
        assert!(Project::load(d.path()).is_err());
    }
}
