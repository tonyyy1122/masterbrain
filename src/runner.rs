//! Runs a program with everything it starts, watches its memory, and can stop
//! all of it at once.

use anyhow::{Context, Result};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWriteExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::{mpsc, watch};

#[derive(Debug, Default, Clone)]
pub struct Cmd {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub dir: PathBuf,
    pub env: BTreeMap<String, String>,
    pub remove_env: Vec<String>,
    pub stdin: Option<String>,
}

#[derive(Debug, PartialEq)]
pub enum End {
    Exit(i32),
    Cancelled,
    TimedOut,
}

/// Memory in use now and at most, in MB, by a job's programs.
#[derive(Debug, Default)]
pub struct Gauge {
    pub now: AtomicU64,
    pub peak: AtomicU64,
}

/// Resolves when the flag is raised, and never if its owner is gone.
pub async fn raised(mut flag: watch::Receiver<bool>) {
    if flag.wait_for(|v| *v).await.is_err() {
        std::future::pending::<()>().await;
    }
}

pub async fn run(cmd: &Cmd, lines: mpsc::Sender<String>, cancel: watch::Receiver<bool>, limit: Duration, gauge: &Gauge) -> Result<End> {
    let mut c = Command::new(&cmd.program);
    c.args(&cmd.args).current_dir(&cmd.dir).env("PATH", crate::sys::search_path()).kill_on_drop(true);
    for k in &cmd.remove_env {
        c.env_remove(k);
    }
    c.envs(&cmd.env);
    c.stdout(Stdio::piped()).stderr(Stdio::piped());
    c.stdin(if cmd.stdin.is_some() { Stdio::piped() } else { Stdio::null() });
    #[cfg(unix)]
    c.process_group(0);
    #[cfg(windows)]
    c.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    let mut child = c.spawn().with_context(|| format!("{}", cmd.program.display()))?;
    let tree = Tree::of(&child)?;
    let pid = child.id();

    if let (Some(text), Some(mut pipe)) = (cmd.stdin.clone(), child.stdin.take()) {
        tokio::spawn(async move {
            let _ = pipe.write_all(text.as_bytes()).await;
        });
    }
    let out = tokio::spawn(pump(child.stdout.take().context("stdout")?, lines.clone()));
    let err = tokio::spawn(pump(child.stderr.take().context("stderr")?, lines));

    let watch_memory = async {
        let mut sys = System::new();
        loop {
            tokio::time::sleep(Duration::from_secs(1)).await;
            let Some(pid) = pid else { continue };
            // Reading every process takes a moment, so keep it off the async threads.
            let Ok((s, mb)) = tokio::task::spawn_blocking(move || {
                let mb = tree_memory(&mut sys, pid);
                (sys, mb)
            })
            .await
            else {
                return std::future::pending().await;
            };
            sys = s;
            gauge.now.store(mb, Ordering::Relaxed);
            gauge.peak.fetch_max(mb, Ordering::Relaxed);
        }
    };

    let end = tokio::select! {
        r = child.wait() => End::Exit(exit_code(r?)),
        _ = raised(cancel) => End::Cancelled,
        _ = tokio::time::sleep(limit) => End::TimedOut,
        () = watch_memory => End::Cancelled,
    };
    if end == (End::Exit(0)) || matches!(end, End::Exit(_)) {
        // A helper left behind may hold the output open. Give it a moment only.
        let both = async { (out.await, err.await) };
        let _ = tokio::time::timeout(Duration::from_secs(3), both).await;
    }
    tree.kill();
    let _ = child.kill().await;
    gauge.now.store(0, Ordering::Relaxed);
    Ok(end)
}

fn exit_code(s: std::process::ExitStatus) -> i32 {
    // Killed by a signal: no code of its own.
    s.code().unwrap_or(-1)
}

fn tree_memory(sys: &mut System, root: u32) -> u64 {
    sys.refresh_processes_specifics(ProcessesToUpdate::All, true, ProcessRefreshKind::nothing().with_memory());
    let mut children: std::collections::HashMap<Pid, Vec<Pid>> = Default::default();
    for (pid, p) in sys.processes() {
        // Threads show up as processes on Linux and share their owner's memory.
        if p.thread_kind().is_none()
            && let Some(parent) = p.parent()
        {
            children.entry(parent).or_default().push(*pid);
        }
    }
    let (mut todo, mut total) = (vec![Pid::from_u32(root)], 0);
    while let Some(p) = todo.pop() {
        total += sys.process(p).map_or(0, |p| p.memory());
        todo.extend(children.remove(&p).unwrap_or_default());
    }
    total / 1024 / 1024
}

async fn pump(pipe: impl AsyncRead + Unpin, lines: mpsc::Sender<String>) {
    let mut r = BufReader::new(pipe);
    let mut buf = Vec::new();
    loop {
        buf.clear();
        match r.read_until(b'\n', &mut buf).await {
            Ok(0) | Err(_) => return,
            Ok(_) => {}
        }
        while matches!(buf.last(), Some(b'\n' | b'\r')) {
            buf.pop();
        }
        if lines.send(decode(&buf)).await.is_err() {
            return;
        }
    }
}

/// Build tools on a Chinese Windows often print in the system's own code page
/// rather than UTF-8.
pub fn decode(raw: &[u8]) -> String {
    match std::str::from_utf8(raw) {
        Ok(s) => s.to_string(),
        #[cfg(windows)]
        Err(_) => {
            use windows_sys::Win32::Globalization::{CP_OEMCP, MultiByteToWideChar};
            let mut wide = vec![0u16; raw.len() + 1];
            // SAFETY: the lengths passed are those of the two buffers.
            let n = unsafe { MultiByteToWideChar(CP_OEMCP, 0, raw.as_ptr(), raw.len() as i32, wide.as_mut_ptr(), wide.len() as i32) };
            if n > 0 { String::from_utf16_lossy(&wide[..n as usize]) } else { String::from_utf8_lossy(raw).into_owned() }
        }
        #[cfg(not(windows))]
        Err(_) => String::from_utf8_lossy(raw).into_owned(),
    }
}

/// A program and everything it started.
#[cfg(unix)]
struct Tree(Option<i32>);

#[cfg(unix)]
impl Tree {
    fn of(child: &Child) -> Result<Tree> {
        Ok(Tree(child.id().map(|p| p as i32)))
    }
    fn kill(&self) {
        if let Some(group) = self.0 {
            // SAFETY: the child was started as the leader of its own group.
            unsafe { libc::killpg(group, libc::SIGKILL) };
        }
    }
}

#[cfg(unix)]
impl Drop for Tree {
    fn drop(&mut self) {
        self.kill();
    }
}

#[cfg(windows)]
struct Tree(windows_sys::Win32::Foundation::HANDLE);

// SAFETY: a job object handle may be used from any thread.
#[cfg(windows)]
unsafe impl Send for Tree {}
#[cfg(windows)]
unsafe impl Sync for Tree {}

#[cfg(windows)]
impl Tree {
    fn of(child: &Child) -> Result<Tree> {
        use windows_sys::Win32::System::JobObjects::*;
        // SAFETY: plain calls into the system with valid pointers; the handle is
        // closed in `drop`, which also ends everything still in the job.
        unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if job.is_null() {
                return Err(std::io::Error::last_os_error()).context("CreateJobObject");
            }
            let tree = Tree(job);
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let size = std::mem::size_of_val(&info) as u32;
            if SetInformationJobObject(job, JobObjectExtendedLimitInformation, &info as *const _ as _, size) == 0 {
                return Err(std::io::Error::last_os_error()).context("SetInformationJobObject");
            }
            if let Some(h) = child.raw_handle()
                && AssignProcessToJobObject(job, h as _) == 0
            {
                return Err(std::io::Error::last_os_error()).context("AssignProcessToJobObject");
            }
            Ok(tree)
        }
    }
    fn kill(&self) {
        unsafe { windows_sys::Win32::System::JobObjects::TerminateJobObject(self.0, 1) };
    }
}

#[cfg(windows)]
impl Drop for Tree {
    fn drop(&mut self) {
        unsafe { windows_sys::Win32::Foundation::CloseHandle(self.0) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shell(script_unix: &str, script_windows: &str) -> Cmd {
        let (program, flag, script) = if cfg!(windows) { ("cmd.exe", "/c", script_windows) } else { ("/bin/sh", "-c", script_unix) };
        Cmd { program: program.into(), args: vec![flag.into(), script.into()], dir: std::env::temp_dir(), ..Default::default() }
    }

    async fn go(cmd: Cmd, cancel_after: Option<u64>, limit: u64) -> (End, Vec<String>, u64) {
        let (tx, mut rx) = mpsc::channel(100);
        let (stop, flag) = watch::channel(false);
        if let Some(ms) = cancel_after {
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(ms)).await;
                let _ = stop.send(true);
                std::future::pending::<()>().await;
            });
        }
        let gauge = Gauge::default();
        let end = run(&cmd, tx, flag, Duration::from_millis(limit), &gauge).await.unwrap();
        let mut lines = vec![];
        while let Ok(l) = rx.try_recv() {
            lines.push(l.trim().to_string());
        }
        (end, lines, gauge.peak.load(Ordering::Relaxed))
    }

    #[tokio::test]
    async fn output_and_exit_code_come_back() {
        let (end, lines, _) = go(shell("echo one; echo two >&2; exit 3", "echo one& echo two>&2& exit 3"), None, 20_000).await;
        assert_eq!(end, End::Exit(3));
        assert!(lines.contains(&"one".into()) && lines.contains(&"two".into()), "{lines:?}");
    }

    #[tokio::test]
    async fn cancel_and_time_limit_stop_it() {
        let long = || shell("sleep 30", "ping -n 30 127.0.0.1");
        let t = std::time::Instant::now();
        assert_eq!(go(long(), Some(300), 20_000).await.0, End::Cancelled);
        assert_eq!(go(long(), None, 300).await.0, End::TimedOut);
        assert!(t.elapsed() < Duration::from_secs(10));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn children_die_too() {
        let mark = std::env::temp_dir().join(format!("mb-mark-{:x}", rand::random::<u64>()));
        let script = format!("(sleep 2; touch {}) & sleep 30", mark.display());
        assert_eq!(go(shell(&script, ""), Some(300), 20_000).await.0, End::Cancelled);
        tokio::time::sleep(Duration::from_millis(2500)).await;
        assert!(!mark.exists(), "a child outlived the job");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_helper_left_behind_does_not_hang_the_job() {
        // As MSBuild's reused nodes and compiler servers do.
        let t = std::time::Instant::now();
        assert_eq!(go(shell("sleep 30 & echo done", ""), None, 20_000).await.0, End::Exit(0));
        assert!(t.elapsed() < Duration::from_secs(8));
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn memory_of_children_is_counted() {
        let (end, _, peak) = go(shell("python3 -c 'b=bytearray(200*1024*1024); import time; time.sleep(3)'; true", ""), None, 20_000).await;
        assert_eq!(end, End::Exit(0));
        assert!((190..400).contains(&peak), "peak was {peak} MB");
    }
}
