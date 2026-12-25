//! VMware Workstation and Fusion, through the `vmrun` program that comes with them.

use crate::config::{Config, TestVm};
use crate::proto::{Task, Vm, VmwareInfo};
use crate::{secret, sys, t};
use anyhow::{Context, Result, bail, ensure};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::sync::watch;

/// The picture that a VM test can bring back.
pub const SCREENSHOT: &str = "masterbrain-screen.png";

/// Where everything of ours goes inside a VM.
const GUEST_DIR: &str = r"C:\masterbrain";

#[derive(Debug, Clone)]
pub struct Vmware {
    pub vmrun: PathBuf,
}

fn guess() -> Vec<PathBuf> {
    if cfg!(windows) {
        ["ProgramFiles(x86)", "ProgramFiles"]
            .iter()
            .filter_map(std::env::var_os)
            .map(|p| PathBuf::from(p).join(r"VMware\VMware Workstation\vmrun.exe"))
            .collect()
    } else if cfg!(target_os = "macos") {
        ["Contents/Public/vmrun", "Contents/Library/vmrun"].map(|p| Path::new("/Applications/VMware Fusion.app").join(p)).into()
    } else {
        vec!["/usr/bin/vmrun".into()]
    }
}

pub fn find(config: &Config) -> Option<Vmware> {
    let list = if config.vmrun.is_empty() { guess() } else { vec![PathBuf::from(&config.vmrun)] };
    list.into_iter().find(|p| p.is_file()).map(|vmrun| Vmware { vmrun })
}

fn product_version() -> String {
    let read = |p: &str, args: &[&str]| {
        sys::quiet(p).args(args).output().ok().filter(|o| o.status.success()).map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
    };
    if cfg!(windows) {
        for key in [r"HKLM\SOFTWARE\WOW6432Node\VMware, Inc.\VMware Workstation", r"HKLM\SOFTWARE\VMware, Inc.\VMware Workstation"] {
            // Only the version is read. The licence sits elsewhere and is not our business.
            if let Some(v) = read("reg", &["query", key, "/v", "ProductVersion"]).and_then(|o| o.split_whitespace().last().map(str::to_string)) {
                return v;
            }
        }
    } else if cfg!(target_os = "macos") {
        return read("defaults", &["read", "/Applications/VMware Fusion.app/Contents/Info", "CFBundleShortVersionString"]).unwrap_or_default();
    }
    String::new()
}

/// The settings in a .vmx file that matter here.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Vmx {
    pub name: String,
    pub memory_mb: u64,
    pub cpus: u32,
    pub os: String,
}

pub fn parse_vmx(text: &str) -> Vmx {
    let mut v = Vmx { cpus: 1, os: "other".into(), ..Default::default() };
    for line in text.lines() {
        let Some((k, val)) = line.split_once('=') else { continue };
        let val = val.trim().trim_matches('"');
        match k.trim().to_lowercase().as_str() {
            "displayname" => v.name = val.into(),
            "memsize" => v.memory_mb = val.parse().unwrap_or(0),
            "numvcpus" => v.cpus = val.parse().unwrap_or(1),
            "guestos" => {
                let g = val.to_lowercase();
                let g = g.strip_prefix("arm-").unwrap_or(&g);
                v.os = if g.starts_with("win") {
                    "windows"
                } else if g.starts_with("darwin") {
                    "macos"
                } else {
                    "linux"
                }
                .into();
            }
            _ => {}
        }
    }
    v
}

fn read_vmx(path: &Path) -> Option<Vmx> {
    let raw = std::fs::read(path).ok()?;
    let mut v = parse_vmx(&crate::runner::decode(&raw));
    if v.name.is_empty() {
        v.name = path.file_stem()?.to_string_lossy().into_owned();
    }
    Some(v)
}

/// VMs that VMware's own library or its usual folders know about.
fn library() -> Vec<PathBuf> {
    let home = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).map(PathBuf::from).unwrap_or_default();
    let mut out = vec![];
    if let Some(app) = std::env::var_os("APPDATA")
        && let Ok(raw) = std::fs::read(PathBuf::from(app).join(r"VMware\inventory.vmls"))
    {
        out.extend(parse_inventory(&crate::runner::decode(&raw)));
    }
    let folders = [home.join("Documents/Virtual Machines"), home.join("Virtual Machines"), home.join("Virtual Machines.localized"), home.join("vmware")];
    for f in folders {
        let found = ignore::WalkBuilder::new(f).standard_filters(false).max_depth(Some(3)).build().flatten();
        out.extend(found.map(|e| e.into_path()).filter(|p| p.extension().is_some_and(|e| e == "vmx")));
    }
    out
}

fn parse_inventory(text: &str) -> Vec<PathBuf> {
    text.lines()
        .filter_map(|l| l.split_once('='))
        .filter(|(k, _)| k.trim().starts_with("vmlist") && k.trim().ends_with(".config"))
        .map(|(_, v)| PathBuf::from(v.trim().trim_matches('"')))
        .filter(|p| p.extension().is_some_and(|e| e == "vmx"))
        .collect()
}

/// Two spellings of one path compare equal.
fn same(p: &Path) -> String {
    let s = p.to_string_lossy().replace('\\', "/");
    if cfg!(target_os = "linux") { s } else { s.to_lowercase() }
}

/// VMware on this machine as found by a check.
#[derive(Debug, Clone, Default)]
pub struct Survey {
    pub info: Option<VmwareInfo>,
    pub vms: Vec<Vm>,
    /// Every VM's file, for the person to pick test VMs from.
    pub paths: Vec<(String, String)>,
}

pub fn survey(config: &Config) -> Survey {
    let Some(v) = find(config) else { return Survey::default() };
    let mut info = VmwareInfo {
        product: if cfg!(target_os = "macos") { "VMware Fusion" } else { "VMware Workstation" }.into(),
        version: product_version(),
        ready: true,
        problem: String::new(),
    };
    let running = match v.running() {
        Ok(r) => r,
        Err(e) => {
            // Whatever VMware says, a missing licence included, is passed on as it is.
            info.ready = false;
            info.problem = e.to_string();
            vec![]
        }
    };
    let on: std::collections::HashSet<String> = running.iter().map(|p| same(p)).collect();
    let tests: HashMap<String, &TestVm> = config.test_vms.iter().map(|t| (same(Path::new(&t.vmx)), t)).collect();
    let mut seen = std::collections::HashSet::new();
    let mut names = std::collections::HashSet::new();
    let mut out = Survey::default();
    for path in config.test_vms.iter().map(|t| PathBuf::from(&t.vmx)).chain(running).chain(library()) {
        let key = same(&path);
        if !seen.insert(key.clone()) {
            continue;
        }
        let is_on = on.contains(&key);
        let Some(x) = read_vmx(&path).or_else(|| {
            // It is running but its settings cannot be read. Count something rather than nothing.
            is_on.then(|| Vmx { name: "VM".into(), memory_mb: 4096, cpus: 1, os: "other".into() })
        }) else {
            continue;
        };
        let test = tests.get(&key);
        let base = test.map(|t| t.name.clone()).unwrap_or(x.name);
        let name = (1..).map(|n| if n == 1 { base.clone() } else { format!("{base} ({n})") }).find(|n| !names.contains(n)).unwrap_or_default();
        names.insert(name.clone());
        out.paths.push((name.clone(), path.to_string_lossy().into_owned()));
        out.vms.push(Vm { name, memory_mb: x.memory_mb, cpus: x.cpus, guest_os: x.os, running: is_on, test: test.is_some() });
    }
    out.info = Some(info);
    out
}

fn kind() -> &'static str {
    if cfg!(target_os = "macos") { "fusion" } else { "ws" }
}

/// `vmrun` writes its errors to standard output.
fn verdict(out: &std::process::Output) -> Result<String> {
    let text = format!("{}{}", crate::runner::decode(&out.stdout), crate::runner::decode(&out.stderr));
    let text = text.trim().to_string();
    if out.status.success() && !text.starts_with("Error:") {
        return Ok(text);
    }
    bail!(if text.is_empty() { t!("vmrun 失敗，代碼 {:?}", "vmrun failed with code {:?}", out.status.code()) } else { text })
}

fn parse_running(text: &str) -> Vec<PathBuf> {
    text.lines().map(str::trim).filter(|l| l.to_lowercase().ends_with(".vmx")).map(PathBuf::from).collect()
}

impl Vmware {
    pub fn running(&self) -> Result<Vec<PathBuf>> {
        let out = sys::quiet(&self.vmrun).args(["-T", kind(), "list"]).output()?;
        Ok(parse_running(&verdict(&out)?))
    }

    pub fn snapshots(&self, vmx: &str) -> Result<Vec<String>> {
        let out = sys::quiet(&self.vmrun).args(["-T", kind(), "listSnapshots", vmx]).output()?;
        Ok(verdict(&out)?.lines().skip(1).map(|l| l.trim().to_string()).filter(|l| !l.is_empty()).collect())
    }
}

/// One test VM, ready to be told what to do.
pub struct Session {
    vmware: Vmware,
    vmx: String,
    snapshot: String,
    user: String,
    password: String,
    vm_password: String,
    cancel: watch::Receiver<bool>,
    /// Set once this job has begun to change the VM, so it knows what it has to turn off.
    touched: std::sync::atomic::AtomicBool,
}

pub struct Report<'a> {
    pub log: &'a (dyn Fn(String) + Sync),
    pub step: &'a (dyn Fn(String, u32, u32) + Sync),
}

impl Session {
    /// Only a VM that the person marked on this machine can be opened, whatever
    /// the host asks for.
    pub fn open(config: &Config, name: &str, cancel: watch::Receiver<bool>) -> Result<Session> {
        let vm = config
            .test_vms
            .iter()
            .find(|v| v.name == name)
            .with_context(|| t!("「{}」不是這台電腦上標記過的測試虛擬機", "\"{}\" is not marked as a test VM on this machine", name))?;
        ensure!(!vm.snapshot.is_empty(), t!("「{}」沒有指定快照", "\"{}\" has no snapshot chosen", name));
        Ok(Session {
            vmware: find(config).context(t!("找不到 VMware 的 vmrun", "VMware's vmrun was not found"))?,
            vmx: vm.vmx.clone(),
            snapshot: vm.snapshot.clone(),
            user: vm.user.clone(),
            password: secret::open_text(&vm.password)?,
            vm_password: secret::open_text(&vm.vm_password)?,
            cancel,
            touched: false.into(),
        })
    }

    pub fn touched(&self) -> bool {
        self.touched.load(std::sync::atomic::Ordering::Relaxed)
    }

    pub fn secrets(&self) -> Vec<String> {
        vec![self.password.clone(), self.vm_password.clone()]
    }

    async fn vmrun(&self, guest: bool, limit: u64, args: &[&str]) -> Result<String> {
        let mut c = tokio::process::Command::from(sys::quiet(&self.vmware.vmrun));
        c.args(["-T", kind()]);
        if !self.vm_password.is_empty() {
            c.args(["-vp", &self.vm_password]);
        }
        if guest {
            c.args(["-gu", &self.user, "-gp", &self.password]);
        }
        c.args(args).kill_on_drop(true).stdin(std::process::Stdio::null());
        let out = tokio::select! {
            r = tokio::time::timeout(Duration::from_secs(limit), c.output()) => r.map_err(|_| anyhow::anyhow!("{}", t!("vmrun {} 超過時間沒有回應", "vmrun {} did not answer in time", args[0])))??,
            _ = crate::runner::raised(self.cancel.clone()) => bail!(CANCELLED),
        };
        verdict(&out).with_context(|| args[0].to_string())
    }

    /// Turns the VM off. Not cancelled by the job's own cancel.
    pub async fn off(&self) {
        let mut c = tokio::process::Command::from(sys::quiet(&self.vmware.vmrun));
        c.args(["-T", kind()]);
        if !self.vm_password.is_empty() {
            c.args(["-vp", &self.vm_password]);
        }
        let _ = tokio::time::timeout(Duration::from_secs(120), c.args(["stop", &self.vmx, "hard"]).output()).await;
    }

    /// Reverts, starts, copies in, runs the steps and copies out. Returns the
    /// exit code of the first step that failed, or zero.
    pub async fn test(&self, task: &Task, dir: &Path, report: &Report<'_>) -> Result<i32> {
        let opts = task.vm.clone().unwrap_or_default();
        let total = task.steps.len() as u32 + 3;
        let say = |s: String| (report.log)(s);

        ensure!(
            !self.vmware.running()?.iter().any(|p| same(p) == same(Path::new(&self.vmx))),
            t!(
                "測試虛擬機已經開著。為了不丟掉裡面的東西，沒有還原它；請先關機。",
                "the test VM is already on. It was not reverted, so nothing in it is lost; turn it off first."
            )
        );
        self.touched.store(true, std::sync::atomic::Ordering::Relaxed);
        (report.step)(t!("還原快照", "revert to snapshot"), 1, total);
        self.vmrun(false, 600, &["revertToSnapshot", &self.vmx, &self.snapshot]).await?;
        say(t!("已還原到快照 {}", "reverted to snapshot {}", self.snapshot));

        (report.step)(t!("開機", "start the VM"), 2, total);
        // Programs with windows need a desktop to appear on.
        self.vmrun(false, 300, &["start", &self.vmx, if opts.interactive { "gui" } else { "nogui" }]).await?;
        self.wait_for_tools().await?;
        say(t!("虛擬機已就緒", "the VM is ready"));

        (report.step)(t!("放入檔案", "copy files in"), 3, total);
        self.make_dir(GUEST_DIR).await?;
        for (i, c) in opts.copy_in.iter().enumerate() {
            let n = self.copy_in(dir, c, i).await?;
            say(t!("放入 {} 個檔案：{} → {}", "{} files in: {} -> {}", n, c.from, c.to));
        }

        let mut code = 0;
        for (i, s) in task.steps.iter().enumerate() {
            (report.step)(s.name.clone(), i as u32 + 4, total);
            let (script, log) = (format!("step{i}.cmd"), format!("step{i}.log"));
            let local = dir.join(&script);
            std::fs::write(&local, guest_script(s, &format!(r"{GUEST_DIR}\{log}")))?;
            let there = format!(r"{GUEST_DIR}\{script}");
            self.vmrun(true, 120, &["CopyFileFromHostToGuest", &self.vmx, &local.to_string_lossy(), &there]).await?;
            let mut args = vec!["runProgramInGuest", self.vmx.as_str()];
            if opts.interactive {
                args.extend(["-activeWindow", "-interactive"]);
            }
            args.extend([r"C:\Windows\System32\cmd.exe", "/c", there.as_str()]);
            let limit = if task.timeout_minutes == 0 { 3600 } else { u64::from(task.timeout_minutes) * 60 };
            let ran = self.vmrun(true, limit, &args).await;
            // Its own output first, whether or not it worked.
            let got = dir.join(&log);
            if self.vmrun(true, 120, &["CopyFileFromGuestToHost", &self.vmx, &format!(r"{GUEST_DIR}\{log}"), &got.to_string_lossy()]).await.is_ok() {
                for l in crate::runner::decode(&std::fs::read(&got)?).lines() {
                    say(l.to_string());
                }
            }
            if let Err(e) = ran {
                match guest_exit(&format!("{e:#}")) {
                    Some(n) => code = n,
                    None => return Err(e),
                }
                say(t!("步驟「{}」失敗，代碼 {}", "step \"{}\" failed with code {}", s.name, code));
                break;
            }
        }
        for c in &opts.copy_out {
            let to = crate::blobs::safe_join(dir, &c.to)?;
            std::fs::create_dir_all(to.parent().unwrap_or(dir))?;
            if let Err(e) = self.vmrun(true, 600, &["CopyFileFromGuestToHost", &self.vmx, &c.from, &to.to_string_lossy()]).await {
                say(t!("取不到 {}：{:#}", "could not fetch {}: {:#}", c.from, e));
            }
        }
        if opts.screenshot {
            let to = dir.join(SCREENSHOT);
            if let Err(e) = self.vmrun(true, 120, &["captureScreen", &self.vmx, &to.to_string_lossy()]).await {
                say(t!("截圖失敗：{:#}", "the screenshot failed: {:#}", e));
            }
        }
        Ok(code)
    }

    async fn make_dir(&self, there: &str) -> Result<()> {
        match self.vmrun(true, 120, &["createDirectoryInGuest", &self.vmx, there]).await {
            Err(e) if !format!("{e:#}").contains("already exists") => Err(e),
            _ => Ok(()),
        }
    }

    async fn wait_for_tools(&self) -> Result<()> {
        for _ in 0..100 {
            // `vmrun` reports the state as text and may fail until the VM is up.
            if self.vmrun(false, 60, &["checkToolsState", &self.vmx]).await.is_ok_and(|s| s.contains("running")) {
                // The tools answer a moment before Windows lets anyone sign in.
                let probe = ["directoryExistsInGuest", &self.vmx, r"C:\Windows"];
                match self.vmrun(true, 60, &probe).await {
                    Ok(_) => return Ok(()),
                    Err(e) if format!("{e:#}").contains("Invalid user name or password") => {
                        bail!(t!("測試虛擬機的帳號或密碼不對", "the test VM's user name or password is wrong"))
                    }
                    Err(_) => {}
                }
            }
            if *self.cancel.borrow() {
                bail!(CANCELLED);
            }
            tokio::time::sleep(Duration::from_secs(3)).await;
        }
        bail!(t!("等了 5 分鐘，虛擬機裡的 VMware Tools 還沒準備好", "VMware Tools in the VM was not ready after 5 minutes"))
    }

    /// Packs the matching files into one archive, because `vmrun` copies one file
    /// at a time and slowly.
    async fn copy_in(&self, dir: &Path, c: &crate::proto::Copy, i: usize) -> Result<usize> {
        let (pack, n) = pack(dir, &c.from, i)?;
        ensure!(n > 0, t!("沒有符合 {} 的檔案可以放進虛擬機", "no files match {} to copy into the VM", c.from));
        let to = if c.to.contains(':') { c.to.replace('/', r"\") } else { format!(r"{GUEST_DIR}\{}", c.to.replace('/', r"\")) };
        let there = format!(r"{GUEST_DIR}\in{i}.tar.gz");
        self.vmrun(true, 1800, &["CopyFileFromHostToGuest", &self.vmx, &pack.to_string_lossy(), &there]).await?;
        self.make_dir(&to).await?;
        self.vmrun(true, 1800, &["runProgramInGuest", &self.vmx, r"C:\Windows\System32\tar.exe", "-xf", &there, "-C", &to])
            .await
            .context(t!("在虛擬機裡解開檔案", "unpacking files in the VM"))?;
        Ok(n)
    }
}

pub const CANCELLED: &str = "cancelled";

/// Writes `inN.tar.gz` with the files that match, named from the pattern's fixed part.
fn pack(dir: &Path, from: &str, i: usize) -> Result<(PathBuf, usize)> {
    let from = from.replace('\\', "/");
    let set = crate::project::patterns(&[&from])?;
    let fixed: Vec<&str> = from.split('/').take_while(|p| !p.contains(['*', '?', '[', '{'])).collect();
    let whole = fixed.len() == from.split('/').count();
    let mut base = dir.join(fixed.join("/"));
    if whole && base.is_file() {
        base.pop();
    }
    let path = dir.join(format!("in{i}.tar.gz"));
    let mut tar = tar::Builder::new(flate2::write::GzEncoder::new(std::fs::File::create(&path)?, flate2::Compression::fast()));
    let mut n = 0;
    for e in ignore::WalkBuilder::new(dir).standard_filters(false).build() {
        let e = e?;
        if e.file_type().is_some_and(|t| t.is_file()) && set.is_match(e.path().strip_prefix(dir)?) && e.path() != path {
            tar.append_path_with_name(e.path(), e.path().strip_prefix(&base).unwrap_or(e.path().strip_prefix(dir)?))?;
            n += 1;
        }
    }
    tar.into_inner()?.finish()?;
    Ok((path, n))
}

fn guest_exit(text: &str) -> Option<i32> {
    let i = text.find("non-zero exit code:")?;
    text[i..].split(':').nth(1)?.trim().split(|c: char| !(c.is_ascii_digit() || c == '-')).next()?.parse().ok()
}

/// A step as a Windows command file that keeps its output.
fn guest_script(s: &crate::proto::Step, log: &str) -> String {
    // In a command file a percent sign has to be doubled to stay itself.
    let quote = |a: &String| format!("\"{}\"", a.replace('%', "%%").replace('"', "\"\""));
    let line = s.run.iter().map(quote).collect::<Vec<_>>().join(" ");
    let ext = s.run[0].to_lowercase();
    // Another command file would otherwise take over and never come back.
    let call = if ext.ends_with(".cmd") || ext.ends_with(".bat") { "call " } else { "" };
    let dir = if s.dir.is_empty() { GUEST_DIR.to_string() } else { format!(r"{GUEST_DIR}\{}", s.dir.replace('/', r"\")) };
    let mut out = String::from("@echo off\r\nchcp 65001 >nul\r\n");
    for (k, v) in &s.env {
        out += &format!("set \"{k}={}\"\r\n", v.replace('%', "%%"));
    }
    out + &format!("cd /d \"{dir}\"\r\n{call}{line} > \"{log}\" 2>&1\r\nexit /b %ERRORLEVEL%\r\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proto::Step;
    use crate::testutil::{temp, write};

    #[test]
    fn reads_a_vmx() {
        let v = parse_vmx(".encoding = \"UTF-8\"\r\ndisplayName = \"ERP 測試機\"\r\nmemsize = \"8192\"\r\nnumvcpus = \"4\"\r\nguestOS = \"windows9-64\"\r\n");
        assert_eq!(v, Vmx { name: "ERP 測試機".into(), memory_mb: 8192, cpus: 4, os: "windows".into() });
        assert_eq!(parse_vmx("guestOS = \"arm-windows11-64\"").os, "windows");
        assert_eq!(parse_vmx("guestOS = \"ubuntu-64\"").os, "linux");
    }

    #[test]
    fn reads_lists_from_vmware() {
        assert_eq!(parse_running("Total running VMs: 1\r\nD:\\VMs\\win 10\\win10.vmx\r\n"), [PathBuf::from("D:\\VMs\\win 10\\win10.vmx")]);
        assert!(parse_running("Total running VMs: 0").is_empty());
        let inv = ".encoding = \"UTF-8\"\nvmlist1.config = \"C:\\VMs\\a.vmx\"\nvmlist1.DisplayName = \"a\"\nvmlist2.config = \"folder1\"\n";
        assert_eq!(parse_inventory(inv), [PathBuf::from("C:\\VMs\\a.vmx")]);
    }

    #[test]
    fn exit_codes_inside_the_vm_are_told_from_vmrun_failures() {
        assert_eq!(guest_exit("runProgramInGuest: Guest program exited with non-zero exit code: 12"), Some(12));
        assert_eq!(guest_exit("Error: The virtual machine is not powered on"), None);
    }

    #[test]
    fn a_step_becomes_a_safe_command_file() {
        let s = Step { name: "x".into(), run: vec![r"C:\a b\run.bat".into(), "100%".into(), "a\"b".into(), "c & del".into()], ..Default::default() };
        let text = guest_script(&s, r"C:\masterbrain\step0.log");
        assert!(
            text.contains("call \"C:\\a b\\run.bat\" \"100%%\" \"a\"\"b\" \"c & del\" > \"C:\\masterbrain\\step0.log\" 2>&1\r\nexit /b %ERRORLEVEL%"),
            "{text}"
        );
    }

    #[test]
    fn files_are_packed_from_the_fixed_part_of_the_pattern() {
        let d = temp();
        write(d.path(), "out/Release/app.exe", "x");
        write(d.path(), "out/Release/zh/app.dll", "x");
        write(d.path(), "out/other.txt", "x");
        let list = |from: &str| {
            let (p, _) = pack(d.path(), from, 0).unwrap();
            let mut a = tar::Archive::new(flate2::read::GzDecoder::new(std::fs::File::open(p).unwrap()));
            let mut v: Vec<String> = a.entries().unwrap().map(|e| e.unwrap().path().unwrap().to_string_lossy().into_owned()).collect();
            v.sort();
            v
        };
        assert_eq!(list("out/Release/**"), ["app.exe", "zh/app.dll"]);
        assert_eq!(list("out/Release/app.exe"), ["app.exe"]);
        assert_eq!(list("out/Release"), ["app.exe", "zh/app.dll"]);
    }
}
