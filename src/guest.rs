//! A test in a VM: back to the snapshot, start, files in, steps, files out. How to
//! speak to the VM is up to `vmware` and `hyperv`.

use crate::config::Config;
use crate::proto::Task;
use crate::{hyperv, t, vmware};
use anyhow::{Context, Result, ensure};
use std::path::{Path, PathBuf};
use tokio::sync::watch;

/// The picture that a VM test can bring back.
pub const SCREENSHOT: &str = "masterbrain-screen.png";

/// Where everything of ours goes inside a VM.
pub const GUEST_DIR: &str = r"C:\masterbrain";

pub const CANCELLED: &str = "cancelled";

enum Guest {
    Vmware(vmware::Guest),
    HyperV(hyperv::Guest),
}

/// The same call to whichever it is.
macro_rules! guest {
    ($s:expr, $g:ident => $call:expr) => {
        match &$s.guest {
            Guest::Vmware($g) => $call,
            Guest::HyperV($g) => $call,
        }
    };
}

/// One test VM, ready to be told what to do.
pub struct Session {
    guest: Guest,
    snapshot: String,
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
        let guest =
            if hyperv::ours(&vm.vmx) { Guest::HyperV(hyperv::Guest::open(vm, cancel)?) } else { Guest::Vmware(vmware::Guest::open(config, vm, cancel)?) };
        Ok(Session { guest, snapshot: vm.snapshot.clone(), touched: false.into() })
    }

    pub fn touched(&self) -> bool {
        self.touched.load(std::sync::atomic::Ordering::Relaxed)
    }

    pub fn secrets(&self) -> Vec<String> {
        guest!(self, g => g.secrets())
    }

    /// Turns the VM off, and says why if it could not. Not cancelled by the job's own cancel.
    pub async fn off(&self) -> Option<String> {
        guest!(self, g => g.off().await)
    }

    fn is_on(&self) -> Result<bool> {
        guest!(self, g => g.is_on())
    }

    async fn put(&self, here: &Path, there: &str) -> Result<()> {
        guest!(self, g => g.put(here, there).await)
    }

    async fn get(&self, there: &str, here: &Path) -> Result<()> {
        guest!(self, g => g.get(there, here).await)
    }

    async fn make_dir(&self, there: &str) -> Result<()> {
        guest!(self, g => g.make_dir(there).await)
    }

    /// Runs the steps between copying in and out. Returns the exit code of the first
    /// step that failed, or zero.
    pub async fn test(&self, task: &Task, dir: &Path, report: &Report<'_>) -> Result<i32> {
        let opts = task.vm.clone().unwrap_or_default();
        let total = task.steps.len() as u32 + 3;
        let say = |s: String| (report.log)(s);

        ensure!(
            !self.is_on()?,
            t!(
                "測試虛擬機已經開著。為了不丟掉裡面的東西，沒有還原它；請先關機。",
                "the test VM is already on. It was not reverted, so nothing in it is lost; turn it off first."
            )
        );
        self.touched.store(true, std::sync::atomic::Ordering::Relaxed);
        (report.step)(t!("還原快照", "revert to snapshot"), 1, total);
        guest!(self, g => g.revert().await)?;
        say(t!("已還原到快照 {}", "reverted to snapshot {}", self.snapshot));

        (report.step)(t!("開機", "start the VM"), 2, total);
        guest!(self, g => g.start(opts.interactive).await)?;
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
            self.put(&local, &there).await?;
            let limit = if task.timeout_minutes == 0 { 3600 } else { u64::from(task.timeout_minutes) * 60 };
            let ran = guest!(self, g => g.run(&there, opts.interactive, limit).await);
            // Its own output first, whether or not it worked.
            let got = dir.join(&log);
            if self.get(&format!(r"{GUEST_DIR}\{log}"), &got).await.is_ok() {
                for l in crate::runner::decode(&std::fs::read(&got)?).lines() {
                    say(l.to_string());
                }
            }
            code = ran?;
            if code != 0 {
                say(t!("步驟「{}」失敗，代碼 {}", "step \"{}\" failed with code {}", s.name, code));
                break;
            }
        }
        for c in &opts.copy_out {
            let to = crate::blobs::safe_join(dir, &c.to)?;
            std::fs::create_dir_all(to.parent().unwrap_or(dir))?;
            if let Err(e) = self.get(&c.from, &to).await {
                say(t!("取不到 {}：{:#}", "could not fetch {}: {:#}", c.from, e));
            }
        }
        if opts.screenshot
            && let Err(e) = guest!(self, g => g.picture(&dir.join(SCREENSHOT)).await)
        {
            say(t!("截圖失敗：{:#}", "the screenshot failed: {:#}", e));
        }
        Ok(code)
    }

    /// Packs the matching files into one archive, because copying one file at a time
    /// is slow.
    async fn copy_in(&self, dir: &Path, c: &crate::proto::Copy, i: usize) -> Result<usize> {
        let (pack, n) = pack(dir, &c.from, i)?;
        ensure!(n > 0, t!("沒有符合 {} 的檔案可以放進虛擬機", "no files match {} to copy into the VM", c.from));
        let to = if c.to.contains(':') { c.to.replace('/', r"\") } else { format!(r"{GUEST_DIR}\{}", c.to.replace('/', r"\")) };
        let there = format!(r"{GUEST_DIR}\in{i}.tar.gz");
        self.put(&pack, &there).await?;
        self.make_dir(&to).await?;
        guest!(self, g => g.unpack(&there, &to).await).context(t!("在虛擬機裡解開檔案", "unpacking files in the VM"))?;
        Ok(n)
    }
}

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
