//! Looks at this machine: memory, processor, disk and build tools.

use crate::config::{Config, Home};
use crate::disks::Disk;
use crate::proto::{Resources, VERSION};
use serde::Serialize;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use sysinfo::{Disks, System};

/// Build tools that are looked for on every machine.
pub const TOOLS: &[&str] = &["dotnet", "msbuild", "node", "npm", "java", "mvn", "gradle", "go", "cargo", "cmake", "make", "gcc", "python", "python3", "blender", "claude"];

/// Something was installed, so that the tools are looked for again.
pub fn tools_changed() {
    CHANGED.store(true, std::sync::atomic::Ordering::Relaxed);
}
static CHANGED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Where masterbrain keeps the tools that it has fetched itself.
pub static FETCHED: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

pub struct Sampler {
    sys: System,
    busy: Option<f32>,
    last: Instant,
    tools: BTreeMap<String, String>,
    tools_at: Option<Instant>,
    /// As last seen, with their names.
    pub disks: Vec<Disk>,
    cards: crate::gpu::Cards,
    /// Filled in a little later, because asking it takes a moment.
    pub claude: std::sync::Arc<std::sync::Mutex<Option<ClaudeCode>>>,
}

impl Sampler {
    pub fn new() -> Sampler {
        let mut sys = System::new();
        sys.refresh_cpu_usage();
        Sampler { sys, busy: None, last: Instant::now(), tools: BTreeMap::new(), tools_at: None, disks: vec![], cards: Default::default(), claude: Default::default() }
    }

    pub fn read(&mut self, config: &Config, home: &Home) -> Resources {
        self.sys.refresh_memory();
        self.sys.refresh_cpu_usage();
        let now = (self.sys.global_cpu_usage() / 100.0).clamp(0.0, 1.0);
        // Averaged over about half a minute, so a short burst does not send work away.
        let dt = self.last.elapsed().as_secs_f32();
        self.last = Instant::now();
        let busy = match self.busy {
            None => now,
            Some(b) => b + (now - b) * (1.0 - (-dt / 30.0).exp()),
        };
        self.busy = Some(busy);
        // Tools can be installed or removed while running.
        if CHANGED.swap(false, std::sync::atomic::Ordering::Relaxed) || self.tools_at.is_none_or(|t| t.elapsed() > Duration::from_secs(300)) {
            self.tools = find_tools(config);
            match self.tools.get("claude").cloned() {
                None => *self.claude.lock().unwrap() = None,
                Some(p) => {
                    let to = self.claude.clone();
                    std::thread::spawn(move || {
                        let found = look_at_claude(&p);
                        *to.lock().unwrap() = Some(found);
                    });
                }
            }
            self.tools_at = Some(Instant::now());
        }
        let (disks, disk_free_mb) = crate::disks::survey(home, config);
        self.disks = disks;
        Resources {
            os: std::env::consts::OS.into(),
            os_version: System::long_os_version().unwrap_or_default(),
            arch: std::env::consts::ARCH.into(),
            total_mb: self.sys.total_memory() / 1024 / 1024,
            free_mb: self.sys.available_memory() / 1024 / 1024,
            cpus: self.sys.cpus().len() as u32,
            cpu_busy: busy,
            disk_free_mb,
            disks: self.disks.iter().map(|d| crate::proto::DiskInfo { no: !d.no.is_empty(), ..d.info.clone() }).collect(),
            gpus: self.cards.read(config),
            tools: self.tools.clone(),
            vmware: None,
            hyperv: None,
            vms: vec![],
            grants: config.grants.clone(),
            version: VERSION.into(),
            update: Default::default(),
            remote: Default::default(),
            kits: vec![],
            install: Default::default(),
            files: Default::default(),
            desktop: Default::default(),
        }
    }

    pub fn recheck_tools(&mut self) {
        self.tools_at = None;
        self.cards.recheck();
    }
}

pub fn disk_free(dir: &Path) -> u64 {
    let dir = dir.ancestors().find_map(|a| std::fs::canonicalize(a).ok()).unwrap_or_else(|| dir.to_path_buf());
    // Windows gives such paths a \\?\ prefix that disk names do not have.
    let text = dir.to_string_lossy().replace(r"\\?\", "");
    let disks = Disks::new_with_refreshed_list();
    disks
        .iter()
        .filter(|d| Path::new(&text).starts_with(d.mount_point()))
        .max_by_key(|d| d.mount_point().as_os_str().len())
        .map_or(0, |d| d.available_space() / 1024 / 1024)
}

/// Folders where tools live that a program started from the desktop is not told about.
fn extra_dirs() -> Vec<PathBuf> {
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).map(PathBuf::from);
    let mut v: Vec<PathBuf> = vec![];
    if cfg!(target_os = "macos") {
        v.extend(["/opt/homebrew/bin", "/usr/local/bin", "/usr/local/share/dotnet"].map(PathBuf::from));
    }
    if let Some(h) = home {
        v.extend([".local/bin", ".dotnet", ".cargo/bin", ".claude/local"].map(|d| h.join(d)));
    }
    if cfg!(windows) {
        let at = |k: &str, d: &str| std::env::var_os(k).map(|p| PathBuf::from(p).join(d));
        v.extend(at("APPDATA", "npm"));
        v.extend(at("LOCALAPPDATA", r"Microsoft\dotnet"));
        v.extend(at("LOCALAPPDATA", r"Microsoft\WinGet\Links"));
        v.extend(changed_path());
    }
    // Last, so that the person's own come first.
    if let Some(t) = FETCHED.get() {
        v.extend([t.join("node"), t.join("node/bin")]);
    }
    v
}

/// The PATH as Windows has it now. This program was told about it when it started,
/// which can be before something was installed.
fn changed_path() -> Vec<PathBuf> {
    static LAST: std::sync::Mutex<Option<(Instant, Vec<PathBuf>)>> = std::sync::Mutex::new(None);
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, v)) = last.as_ref().filter(|(at, _)| at.elapsed() < Duration::from_secs(20)) {
        return v.clone();
    }
    let read = |key: &str| {
        let out = quiet("reg").args(["query", key, "/v", "Path"]).output().ok().filter(|o| o.status.success());
        out.map(|o| path_value(&crate::runner::decode(&o.stdout), |k| std::env::var(k).ok())).unwrap_or_default()
    };
    let mut all = read(r"HKLM\SYSTEM\CurrentControlSet\Control\Session Manager\Environment");
    all.extend(read(r"HKCU\Environment"));
    *last = Some((Instant::now(), all.clone()));
    all
}

/// The folders in what `reg query` prints about a PATH.
fn path_value(said: &str, var: impl Fn(&str) -> Option<String>) -> Vec<PathBuf> {
    let Some(value) = said.lines().find_map(|l| l.split_once("REG_EXPAND_SZ").or_else(|| l.split_once("REG_SZ"))) else { return vec![] };
    let filled = |d: &str| {
        // Every other piece between percent signs is the name of a variable.
        let parts: Vec<&str> = d.split('%').collect();
        if parts.len() % 2 == 0 {
            return None;
        }
        parts.iter().enumerate().map(|(i, p)| if i % 2 == 0 { Some(p.to_string()) } else { var(p) }).collect::<Option<String>>()
    };
    value.1.trim().split(';').map(|d| d.trim().trim_matches('"')).filter(|d| !d.is_empty()).filter_map(filled).map(PathBuf::from).collect()
}

// ---- Claude Code ----

/// Claude Code as found on this machine, for its own page.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct ClaudeCode {
    pub path: String,
    /// It is the copy inside the Claude desktop app.
    pub desktop: bool,
    pub version: String,
    /// What is wrong with the version, if something is.
    pub problem: String,
    /// Unknown if it did not say.
    pub signed_in: Option<bool>,
    /// It knows masterbrain's tools.
    pub connected: bool,
}

/// The person's own Claude Code, or else the one that the desktop app brings.
pub fn claude() -> Option<PathBuf> {
    which("claude").or_else(|| desktop_claude(&desktop_dirs()))
}

/// Where the desktop app keeps it. The app from the Microsoft Store has a private
/// place for what it believes to be the usual one.
fn desktop_dirs() -> Vec<PathBuf> {
    let var = |k: &str| std::env::var_os(k).map(PathBuf::from);
    if cfg!(windows) {
        let mut v: Vec<PathBuf> = var("APPDATA").map(|p| p.join(r"Claude\claude-code")).into_iter().collect();
        let store = var("LOCALAPPDATA").and_then(|p| std::fs::read_dir(p.join("Packages")).ok());
        let ours = store.into_iter().flatten().flatten().filter(|e| e.file_name().to_string_lossy().starts_with("Claude_"));
        v.extend(ours.map(|e| e.path().join(r"LocalCache\Roaming\Claude\claude-code")));
        v
    } else if cfg!(target_os = "macos") {
        var("HOME").map(|h| h.join("Library/Application Support/Claude/claude-code")).into_iter().collect()
    } else {
        vec![]
    }
}

/// The newest version there. On a Mac it is an app, one folder further down.
fn desktop_claude(dirs: &[PathBuf]) -> Option<PathBuf> {
    let number = |p: &Path| -> Option<Vec<u32>> { p.file_name()?.to_str()?.split('.').map(|n| n.parse().ok()).collect() };
    let inside = |v: &Path| {
        let direct = [v.join("claude.exe"), v.join("claude.app/Contents/MacOS/claude")];
        let below = std::fs::read_dir(v).into_iter().flatten().flatten().map(|e| e.path().join("claude.app/Contents/MacOS/claude"));
        direct.into_iter().chain(below).find(|p| p.is_file())
    };
    let versions = dirs.iter().filter_map(|d| std::fs::read_dir(d).ok()).flatten().flatten().map(|e| e.path());
    versions.filter_map(|v| Some((number(&v)?, inside(&v)?))).max().map(|(_, p)| p)
}

fn look_at_claude(path: &str) -> ClaudeCode {
    let run = |args: &[&str]| {
        let mut c = quiet(path);
        c.args(args);
        for (k, _) in std::env::vars().filter(|(k, _)| k == "CLAUDECODE" || k.starts_with("CLAUDE_CODE_")) {
            c.env_remove(k);
        }
        within(c, Duration::from_secs(15)).unwrap_or_default()
    };
    let version = run(&["--version"]).trim().to_string();
    let status: serde_json::Value = serde_json::from_str(&run(&["auth", "status"])).unwrap_or_default();
    let home = std::env::var_os("USERPROFILE").filter(|_| cfg!(windows)).or_else(|| std::env::var_os("HOME")).map(PathBuf::from);
    let settings = home.and_then(|h| std::fs::read(h.join(".claude.json")).ok()).and_then(|r| serde_json::from_slice::<serde_json::Value>(&r).ok());
    ClaudeCode {
        path: path.into(),
        desktop: desktop_dirs().iter().any(|d| Path::new(path).starts_with(d)),
        problem: crate::develop::check_version(&version).err().map(|e| e.to_string()).unwrap_or_default(),
        version,
        signed_in: status["loggedIn"].as_bool(),
        connected: settings.is_some_and(|s| s["mcpServers"]["masterbrain"].is_object()),
    }
}

/// What a program prints, unless it takes too long.
pub fn within(mut c: std::process::Command, limit: Duration) -> Option<String> {
    use std::process::Stdio;
    let mut child = c.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok()?;
    let mut out = child.stdout.take()?;
    let (tell, told) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut raw = vec![];
        let _ = std::io::Read::read_to_end(&mut out, &mut raw);
        let _ = tell.send(raw);
    });
    let raw = told.recv_timeout(limit).ok();
    if raw.is_none() {
        let _ = child.kill();
    }
    let _ = child.wait();
    raw.map(|r| crate::runner::decode(&r))
}

/// The PATH for looking up and running tools.
pub fn search_path() -> std::ffi::OsString {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let mut dirs: Vec<PathBuf> = std::env::split_paths(&path).collect();
    for d in extra_dirs() {
        if !dirs.contains(&d) && d.is_dir() {
            dirs.push(d);
        }
    }
    std::env::join_paths(dirs).unwrap_or(path)
}

pub fn which(name: &str) -> Option<PathBuf> {
    let exts: &[&str] = if cfg!(windows) { &[".exe", ".cmd", ".bat"] } else { &[""] };
    std::env::split_paths(&search_path()).filter(|d| d.is_absolute()).find_map(|d| exts.iter().map(|e| d.join(format!("{name}{e}"))).find(|p| p.is_file()))
}

pub fn find_tools(config: &Config) -> BTreeMap<String, String> {
    let mut out: BTreeMap<String, String> = TOOLS.iter().filter_map(|t| Some((t.to_string(), which(t)?.to_string_lossy().into_owned()))).collect();
    if !out.contains_key("claude")
        && let Some(p) = claude()
    {
        out.insert("claude".into(), p.to_string_lossy().into_owned());
    }
    match dotnet() {
        Some(p) => out.insert("dotnet".into(), p.to_string_lossy().into_owned()),
        None => out.remove("dotnet"),
    };
    if !out.contains_key("blender")
        && let Some(p) = blender()
    {
        out.insert("blender".into(), p.to_string_lossy().into_owned());
    }
    // The msbuild that Mono installs elsewhere cannot build what this is for.
    if cfg!(windows) {
        if let Some(p) = visual_studio_msbuild() {
            out.insert("msbuild".into(), p);
        }
    } else {
        out.remove("msbuild");
    }
    for (name, path) in &config.tools {
        if Path::new(path).is_file() {
            out.insert(name.clone(), path.clone());
        } else {
            out.remove(name);
        }
    }
    out
}

/// The newest Blender where its installer puts it, which is not in the PATH.
fn blender() -> Option<PathBuf> {
    if cfg!(target_os = "macos") {
        return Some(PathBuf::from("/Applications/Blender.app/Contents/MacOS/Blender")).filter(|p| p.is_file());
    }
    newest_blender(&PathBuf::from(std::env::var_os("ProgramFiles").filter(|_| cfg!(windows))?).join("Blender Foundation"))
}

fn newest_blender(dir: &Path) -> Option<PathBuf> {
    let version = |p: &Path| -> Vec<u32> {
        let name = p.parent().and_then(Path::file_name).unwrap_or_default().to_string_lossy().into_owned();
        name.split(|c: char| !c.is_ascii_digit()).filter_map(|n| n.parse().ok()).collect()
    };
    let all = std::fs::read_dir(dir).ok()?.flatten().map(|e| e.path().join("blender.exe"));
    all.filter(|p| p.is_file()).max_by_key(|p| version(p))
}

/// The first .NET that can build. Many programs bring one that only runs things.
fn dotnet() -> Option<PathBuf> {
    let name = if cfg!(windows) { "dotnet.exe" } else { "dotnet" };
    std::env::split_paths(&search_path()).filter(|d| d.is_absolute()).map(|d| d.join(name)).find(|p| p.is_file() && !only_runs(p))
}

fn only_runs(dotnet: &Path) -> bool {
    let real = dotnet.canonicalize().unwrap_or_else(|_| dotnet.into());
    let Some(dir) = real.parent() else { return false };
    let sdks = std::fs::read_dir(dir.join("sdk")).into_iter().flatten().flatten().any(|e| e.path().is_dir());
    dir.join("shared").is_dir() && !sdks
}

/// Asks Visual Studio's own locator, which also knows about the Build Tools edition.
fn visual_studio_msbuild() -> Option<String> {
    let base = std::env::var_os("ProgramFiles(x86)").or_else(|| std::env::var_os("ProgramFiles"))?;
    let vswhere = PathBuf::from(base).join(r"Microsoft Visual Studio\Installer\vswhere.exe");
    let out = quiet(&vswhere)
        .args(["-latest", "-products", "*", "-requires", "Microsoft.Component.MSBuild", "-find", r"MSBuild\**\Bin\MSBuild.exe", "-utf8"])
        .output()
        .ok()?;
    String::from_utf8_lossy(&out.stdout).lines().map(str::trim).find(|l| !l.is_empty()).map(str::to_string)
}

/// A command that does not flash a console window on Windows.
pub fn quiet(program: impl AsRef<std::ffi::OsStr>) -> std::process::Command {
    #[allow(unused_mut)]
    let mut c = std::process::Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    }
    c
}

/// Keeps the machine from falling asleep for as long as the value lives.
pub struct Awake {
    /// On battery it may sleep.
    pub only_on_power: bool,
    /// Goes with the value, which ends the thread.
    #[cfg(windows)]
    _end: std::sync::mpsc::Sender<()>,
    #[cfg(target_os = "macos")]
    child: Option<std::process::Child>,
}

impl Awake {
    pub fn hold(only_on_power: bool) -> Awake {
        #[cfg(windows)]
        let (_end, ended) = std::sync::mpsc::channel::<()>();
        #[cfg(windows)]
        // The request belongs to the calling thread, so keep one alive for it.
        std::thread::spawn(move || {
            use std::sync::mpsc::RecvTimeoutError;
            use windows_sys::Win32::System::Power::{ES_CONTINUOUS, ES_SYSTEM_REQUIRED, SetThreadExecutionState};
            loop {
                let hold = !only_on_power || on_power();
                unsafe { SetThreadExecutionState(if hold { ES_CONTINUOUS | ES_SYSTEM_REQUIRED } else { ES_CONTINUOUS }) };
                if !matches!(ended.recv_timeout(Duration::from_secs(30)), Err(RecvTimeoutError::Timeout)) {
                    break;
                }
            }
            unsafe { SetThreadExecutionState(ES_CONTINUOUS) };
        });
        Awake {
            only_on_power,
            #[cfg(windows)]
            _end,
            // -s counts only while the Mac is on power, and -i always.
            #[cfg(target_os = "macos")]
            child: std::process::Command::new("caffeinate")
                .args([if only_on_power { "-s" } else { "-i" }, "-w", &std::process::id().to_string()])
                .spawn()
                .ok(),
        }
    }
}

/// Where Windows cannot tell, it counts as on power, as a desktop computer is.
#[cfg(windows)]
fn on_power() -> bool {
    use windows_sys::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
    let mut s: SYSTEM_POWER_STATUS = unsafe { std::mem::zeroed() };
    unsafe { GetSystemPowerStatus(&mut s) == 0 || s.ACLineStatus != 0 }
}

#[cfg(target_os = "macos")]
impl Drop for Awake {
    fn drop(&mut self) {
        if let Some(c) = &mut self.child {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{temp, write};

    #[test]
    fn the_desktop_apps_own_claude_code_is_found() {
        let (roaming, store, mac) = (temp(), temp(), temp());
        write(roaming.path(), "2.1.9/claude.exe", "");
        write(roaming.path(), "2.1.99/claude.exe", "");
        // Still being downloaded.
        write(roaming.path(), "2.1.300/claude.exe.part", "");
        write(roaming.path(), "logs/claude.exe", "");
        write(store.path(), "2.1.100/claude.exe", "");
        write(mac.path(), "2.1.200/0f3a/claude.app/Contents/MacOS/claude", "");
        let at = |d: &[&crate::testutil::Temp]| desktop_claude(&d.iter().map(|d| d.path().to_path_buf()).collect::<Vec<_>>());
        assert!(at(&[&roaming]).unwrap().starts_with(roaming.path().join("2.1.99")));
        assert!(at(&[&roaming, &store]).unwrap().starts_with(store.path().join("2.1.100")));
        assert!(at(&[&mac]).unwrap().ends_with("0f3a/claude.app/Contents/MacOS/claude"));
        assert!(at(&[]).is_none());
    }

    #[test]
    fn a_path_that_was_changed_after_the_start_is_read() {
        let said = "\r\nHKEY_CURRENT_USER\\Environment\r\n    Path    REG_EXPAND_SZ    %USERPROFILE%\\bin;C:\\Tools (x86)\\a;;%NOPE%\\x;\"D:\\b\"\r\n\r\n";
        let var = |k: &str| (k == "USERPROFILE").then(|| "C:\\Users\\me".to_string());
        assert_eq!(path_value(said, var), ["C:\\Users\\me\\bin", "C:\\Tools (x86)\\a", "D:\\b"].map(PathBuf::from));
        assert!(path_value("ERROR", |_| None).is_empty());
        if cfg!(windows) {
            assert!(changed_path().iter().any(|p| p.is_dir()));
        }
    }

    #[test]
    fn a_dotnet_that_cannot_build_does_not_count() {
        let d = temp();
        write(d.path(), "dotnet", "");
        let p = d.path().join("dotnet");
        assert!(!only_runs(&p), "one that is put in some other way");
        write(d.path(), "shared/x/y", "");
        assert!(only_runs(&p));
        write(d.path(), "sdk/10.0.1/y", "");
        assert!(!only_runs(&p));
    }

    #[cfg(unix)]
    #[test]
    fn claude_code_is_asked_whether_it_is_signed_in() {
        use std::os::unix::fs::PermissionsExt;
        let d = temp();
        let file = d.path().join("claude");
        let look = |status: &str, version: &str| {
            write(d.path(), "claude", &format!("#!/bin/sh\nif [ \"$1\" = auth ]; then echo '{status}'; else echo '{version} (Claude Code)'; fi\n"));
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
            look_at_claude(&file.to_string_lossy())
        };
        let c = look(r#"{"loggedIn": true}"#, "2.1.357");
        assert!(c.signed_in == Some(true) && c.problem.is_empty() && !c.desktop, "{c:?}");
        let c = look(r#"{"loggedIn": false}"#, "2.1.3");
        assert!(c.signed_in == Some(false) && !c.problem.is_empty(), "{c:?}");
        // One that does not know the question is not called signed out.
        assert_eq!(look("unknown command", "2.1.357").signed_in, None);
        write(d.path(), "slow", "#!/bin/sh\nsleep 20\n");
        std::fs::set_permissions(d.path().join("slow"), std::fs::Permissions::from_mode(0o755)).unwrap();
        let start = Instant::now();
        assert!(within(quiet(d.path().join("slow")), Duration::from_millis(300)).is_none() && start.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn this_machine_can_be_read() {
        let r = Sampler::new().read(&Config::default(), &Home(std::env::temp_dir()));
        assert!(r.total_mb > 0 && r.free_mb > 0 && r.free_mb <= r.total_mb, "{r:?}");
        assert!(r.cpus > 0 && (0.0..=1.0).contains(&r.cpu_busy), "{r:?}");
        assert!(r.disk_free_mb > 0 && r.disks.iter().any(|d| d.work && d.total_mb >= d.free_mb), "{r:?}");
        assert!(!r.grants.any());
    }

    #[test]
    fn the_newest_blender_is_taken() {
        let d = temp();
        for v in ["Blender 4.5", "Blender 4.10", "Blender 3.6"] {
            write(&d.path().join(v), "blender.exe", "");
        }
        std::fs::create_dir(d.path().join("Blender 9.9")).unwrap();
        assert_eq!(newest_blender(d.path()), Some(d.path().join("Blender 4.10").join("blender.exe")));
        assert_eq!(newest_blender(&d.path().join("nowhere")), None);
    }

    #[test]
    fn a_tool_that_is_not_there_is_not_claimed() {
        let mut c = Config::default();
        c.tools.insert("dotnet".into(), "/nowhere/dotnet".into());
        assert!(!find_tools(&c).contains_key("dotnet"));
    }
}
