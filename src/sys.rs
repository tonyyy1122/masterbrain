//! Looks at this machine: memory, processor, disk and build tools.

use crate::config::Config;
use crate::proto::{Resources, VERSION};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use sysinfo::{Disks, System};

/// Build tools that are looked for on every machine.
pub const TOOLS: &[&str] = &["dotnet", "msbuild", "node", "npm", "java", "mvn", "gradle", "go", "cargo", "cmake", "make", "gcc", "python", "python3", "claude"];

pub struct Sampler {
    sys: System,
    busy: Option<f32>,
    last: Instant,
    tools: BTreeMap<String, String>,
    tools_at: Option<Instant>,
}

impl Sampler {
    pub fn new() -> Sampler {
        let mut sys = System::new();
        sys.refresh_cpu_usage();
        Sampler { sys, busy: None, last: Instant::now(), tools: BTreeMap::new(), tools_at: None }
    }

    pub fn read(&mut self, config: &Config, work_dir: &Path) -> Resources {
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
        if self.tools_at.is_none_or(|t| t.elapsed() > Duration::from_secs(300)) {
            self.tools = find_tools(config);
            self.tools_at = Some(Instant::now());
        }
        Resources {
            os: std::env::consts::OS.into(),
            os_version: System::long_os_version().unwrap_or_default(),
            arch: std::env::consts::ARCH.into(),
            total_mb: self.sys.total_memory() / 1024 / 1024,
            free_mb: self.sys.available_memory() / 1024 / 1024,
            cpus: self.sys.cpus().len() as u32,
            cpu_busy: busy,
            disk_free_mb: disk_free(work_dir),
            tools: self.tools.clone(),
            vmware: None,
            vms: vec![],
            grants: config.grants.clone(),
            version: VERSION.into(),
            update: Default::default(),
        }
    }

    pub fn recheck_tools(&mut self) {
        self.tools_at = None;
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
        v.extend([".local/bin", ".dotnet", ".cargo/bin"].map(|d| h.join(d)));
    }
    v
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

fn find_tools(config: &Config) -> BTreeMap<String, String> {
    let mut out: BTreeMap<String, String> = TOOLS.iter().filter_map(|t| Some((t.to_string(), which(t)?.to_string_lossy().into_owned()))).collect();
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
    #[cfg(target_os = "macos")]
    child: Option<std::process::Child>,
}

impl Awake {
    pub fn hold() -> Awake {
        #[cfg(windows)]
        // The request belongs to the calling thread, so keep one alive for it.
        std::thread::spawn(|| {
            use windows_sys::Win32::System::Power::{ES_CONTINUOUS, ES_SYSTEM_REQUIRED, SetThreadExecutionState};
            unsafe { SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED) };
            loop {
                std::thread::park();
            }
        });
        Awake {
            #[cfg(target_os = "macos")]
            child: std::process::Command::new("caffeinate").args(["-i", "-w", &std::process::id().to_string()]).spawn().ok(),
        }
    }
}

#[cfg(target_os = "macos")]
impl Drop for Awake {
    fn drop(&mut self) {
        if let Some(c) = &mut self.child {
            let _ = c.kill();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn this_machine_can_be_read() {
        let r = Sampler::new().read(&Config::default(), &std::env::temp_dir());
        assert!(r.total_mb > 0 && r.free_mb > 0 && r.free_mb <= r.total_mb, "{r:?}");
        assert!(r.cpus > 0 && (0.0..=1.0).contains(&r.cpu_busy), "{r:?}");
        assert!(r.disk_free_mb > 0, "{r:?}");
        assert!(!r.grants.any());
    }

    #[test]
    fn a_tool_that_is_not_there_is_not_claimed() {
        let mut c = Config::default();
        c.tools.insert("dotnet".into(), "/nowhere/dotnet".into());
        assert!(!find_tools(&c).contains_key("dotnet"));
    }
}
