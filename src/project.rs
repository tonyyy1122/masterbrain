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
    "*.jks",
    "*.keystore",
    "*.pubxml.user",
    "secrets.json",
    ".netrc",
    ".pypirc",
    ".git-credentials",
    ".aws/",
    ".ssh/",
];
const NOT_SECRETS: &[&str] = &[".env.example", ".env.sample", ".env.template"];
/// Those of the above that are database backups, if what is in them says so too.
const BACKUPS: &[&str] = &["*.bak", "*.bacpac", "*.dump"];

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

/// Characters that make a text look different from what it is, such as ones that
/// turn the direction of writing around. The person approves what they see.
fn plain(s: &str) -> bool {
    !s.chars().any(|c| {
        (c.is_control() && c != '\n' && c != '\t')
            || matches!(c, '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{ad}' | '\u{e0000}'..='\u{e007f}')
    })
}

fn check_text(name: &str, t: &Task) -> Result<()> {
    let steps = t.steps.iter().flat_map(|s| [&s.name, &s.dir].into_iter().chain(&s.run).chain(s.env.keys()).chain(s.env.values()));
    let copies = t.vm.iter().flat_map(|v| v.copy_in.iter().chain(&v.copy_out).flat_map(|c| [&c.from, &c.to]).chain([&v.name]));
    let model = t.develop.iter().map(|d| &d.model);
    for s in steps.chain(copies).chain(model).chain(&t.outputs).chain(&t.reuse).chain(&t.needs.tools).chain([&t.needs.machine]) {
        ensure!(plain(s), t!("{}：裡面有看不見的字元：{:?}", "{}: there are invisible characters in {:?}", name, s));
    }
    for s in &t.steps {
        for k in s.env.keys() {
            let ok = !k.is_empty() && k.chars().all(|c| c.is_ascii_alphanumeric() || "_().-".contains(c));
            ensure!(ok, t!("{}：環境變數的名稱不對：{:?}", "{}: bad name for an environment variable: {:?}", name, k));
        }
        if t.kind == Kind::VmTest {
            // These become lines of a command file, where such characters would start another command.
            let line = |s: &String| !s.contains(['\n', '\t']);
            let ok = s.run.iter().all(line)
                && s.env.values().all(|v| line(v) && !v.contains('"'))
                && !s.dir.contains(['"', '%', '&', '|', '<', '>', '^', '\n', '\t']);
            ensure!(ok, t!("{}：步驟「{}」裡有虛擬機測試不能用的字元", "{}: step \"{}\" has characters that a VM test cannot use", name, s.name));
        }
    }
    Ok(())
}

/// A project's name is shown next to what the person approves.
pub fn check_name(project: &str) -> Result<()> {
    let ok = !project.trim().is_empty() && project.chars().count() <= 100 && plain(project) && !project.contains(['\n', '\t']);
    ensure!(ok, t!("專案名稱不對：{:?}", "bad project name: {:?}", project));
    Ok(())
}

pub fn check_task(name: &str, t: &Task) -> Result<()> {
    let ok = !name.is_empty() && name.len() <= 60 && name.chars().all(|c| c.is_alphanumeric() || "-_".contains(c));
    ensure!(ok, t!("任務名稱只能用文字、數字、- 和 _：{:?}", "task names may only have letters, digits, - and _: {:?}", name));
    ensure!(
        ["", "windows", "macos", "linux"].contains(&t.needs.os.as_str()),
        t!("{}：os 要寫 windows、macos 或 linux", "{}: os must be windows, macos or linux", name)
    );
    if t.kind != Kind::Develop {
        ensure!(!t.steps.is_empty(), t!("{}：至少要有一個步驟", "{}: needs at least one step", name));
    }
    for s in &t.steps {
        ensure!(s.run.first().is_some_and(|p| !p.is_empty()), t!("{}：步驟「{}」沒有寫 run", "{}: step \"{}\" has no run", name, s.name));
        if !s.dir.is_empty() {
            safe_join(Path::new("/x"), &s.dir)?;
        }
    }
    if matches!(t.kind, Kind::Build | Kind::Test) {
        ensure!(t.needs.memory_mb > 0, t!("{}：要填 needs.memory_mb，才能按記憶體派工", "{}: set needs.memory_mb, so it can be placed by memory", name));
        ensure!(t.vm.is_none(), t!("{}：只有 vmtest 能寫 vm", "{}: only a vmtest may have vm", name));
    }
    ensure!(
        t.needs.gpu_mb == 0 || matches!(t.kind, Kind::Build | Kind::Test),
        t!("{}：只有 build 和 test 能用顯示卡（needs.gpu_mb）", "{}: only a build or a test may use a graphics card (needs.gpu_mb)", name)
    );
    ensure!(
        t.reuse.is_empty() || matches!(t.kind, Kind::Build | Kind::Test),
        t!("{}：只有 build 和 test 能沿用上次的結果（reuse）", "{}: only a build or a test may use earlier results again (reuse)", name)
    );
    ensure!(
        t.reuse.iter().all(|r| r.chars().any(char::is_alphanumeric)),
        t!("{}：reuse 要寫資料夾的名稱，例如 bin 和 obj", "{}: reuse takes the names of folders, such as bin and obj", name)
    );
    patterns(&t.reuse)?;
    patterns(&t.outputs)?;
    check_text(name, t)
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
            t!("{} 裡沒有 {}，請先在進度頁加入這個專案", "there is no {1} in {0}; add the project on the masterbrain page first", dir.display(), FILE)
        })?;
        let mut p: Project = toml::from_str(&raw).with_context(|| format!("{}", path.display()))?;
        ensure!(!p.project.trim().is_empty(), t!("{} 要有 project 名稱", "{} needs a project name", FILE));
        check_name(&p.project)?;
        for f in &p.flow {
            ensure!(p.tasks.contains_key(f), t!("flow 裡的「{}」不在 tasks 裡", "\"{}\" in flow is not in tasks", f));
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
                        "{}：這個專案只能在 Windows 上編譯（{}）",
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
                "這個專案還沒有允許在別的電腦上開發：先在 masterbrain.toml 加 [develop]",
                "this project does not allow development on other machines yet: add [develop] to masterbrain.toml"
            ))?;
            out.push(ChainItem {
                name: "develop".into(),
                task: Task {
                    kind: Kind::Develop,
                    needs: Needs { memory_mb: d.memory_mb.max(1024), cpus: 1, tools: vec!["claude".into()], machine: d.machine.clone(), ..Default::default() },
                    steps: vec![],
                    outputs: vec![],
                    reuse: vec![],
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
                t!("沒有叫「{}」的任務，有的是：{}", "there is no task \"{}\"; there are: {}", n, self.tasks.keys().cloned().collect::<Vec<_>>().join(", "))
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

/// What looks like a secret, and what only does so by its name.
pub fn secrets() -> Result<(GlobSet, GlobSet)> {
    Ok((patterns(SECRETS)?, patterns(NOT_SECRETS)?))
}

/// What looks like a secret by more than the name of a backup, such as anything in .ssh.
pub fn never_backups() -> Result<GlobSet> {
    let rest: Vec<&str> = SECRETS.iter().copied().filter(|s| !BACKUPS.contains(s)).collect();
    patterns(&rest)
}

/// Whether a file is a database backup by its name and by how it begins. The name alone
/// would let others pass, such as an old copy of a file with passwords.
pub fn is_backup(path: &Path) -> bool {
    use std::io::Read;
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_lowercase();
    let starts: &[&[u8]] = match ext.as_str() {
        // SQL Server, without and with compression.
        "bak" => &[b"TAPE", b"MSSQLBAK"],
        "bacpac" => &[b"PK\x03\x04"],
        // PostgreSQL.
        "dump" => &[b"PGDMP"],
        _ => return false,
    };
    let mut head = vec![];
    let read = std::fs::File::open(path).and_then(|f| f.take(8).read_to_end(&mut head));
    read.is_ok() && starts.iter().any(|s| head.starts_with(s))
}

/// Lists a project's files and stores their content, leaving out what git
/// ignores, links, and anything that looks like a secret.
pub fn scan(dir: &Path, p: &Project, store: &Store) -> Result<Scan> {
    let (secret, fine) = secrets()?;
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
        let name = rel.to_str().with_context(|| t!("檔名不是 UTF-8：{:?}", "file name is not UTF-8: {:?}", rel))?.replace('\\', "/");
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

/// Files that are in git but do not go, only because .gitignore names them. A build
/// that needs one fails without saying why, so the person is told. Nothing is said
/// about what the project leaves out on purpose or what was held back.
pub fn left_out(dir: &Path, p: &Project, scan: &Scan) -> Result<Vec<String>> {
    let exclude = patterns(&p.exclude)?;
    let known: std::collections::HashSet<&str> = scan.files.iter().map(|f| f.path.as_str()).chain(scan.held_back.iter().map(String::as_str)).collect();
    let mut out = crate::git::tracked_but_ignored(dir);
    out.retain(|f| !known.contains(f.as_str()) && !exclude.is_match(f) && dir.join(f).is_file());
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
    fn a_task_cannot_look_different_from_what_it_does() {
        let task = |kind: Kind, s: Step| Task {
            kind,
            needs: Needs { memory_mb: 1, ..Default::default() },
            steps: vec![s],
            outputs: vec![],
            reuse: vec![],
            timeout_minutes: 0,
            vm: None,
            develop: None,
        };
        let step = |arg: &str, dir: &str, k: &str, v: &str| Step {
            name: "s".into(),
            run: vec!["tool".into(), arg.into()],
            dir: dir.into(),
            env: [(k.to_string(), v.to_string())].into(),
        };
        let ok = |kind, s| check_task("t", &task(kind, s)).is_ok();
        let again = |kind, folder: &str| check_task("t", &Task { reuse: vec![folder.into()], ..task(kind, step("a", "", "A", "")) }).is_ok();
        // Tasks approved before there was such a thing stay approved.
        assert!(!serde_json::to_string(&task(Kind::Build, step("a", "", "A", ""))).unwrap().contains("reuse"));
        assert!(again(Kind::Build, "bin") && again(Kind::Test, "src/x/obj"));
        assert!(!again(Kind::VmTest, "bin") && !again(Kind::Build, "**") && !again(Kind::Build, "") && !again(Kind::Build, "bi\u{200b}n"));
        assert!(ok(Kind::Build, step("編譯 a\nb", "src", "A_B", "x y")));
        for s in
            [step("a\u{202e}b", "", "A", ""), step("a\u{200b}", "", "A", ""), step("a\u{1b}[2K", "", "A", ""), step("a", "", "A=B", ""), step("a", "", "", "x")]
        {
            assert!(!ok(Kind::Build, s.clone()), "{s:?}");
        }
        assert!(ok(Kind::VmTest, step("a & b", "src/x", "A", "50% & more")));
        for s in [
            step("a\nb", "", "A", ""),
            step("a", "x\" & calc", "A", ""),
            step("a", "%TEMP%", "A", ""),
            step("a", "", "A", "x\" & calc"),
            step("a", "", "A", "x\ny"),
        ] {
            assert!(!ok(Kind::VmTest, s.clone()), "{s:?}");
        }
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
