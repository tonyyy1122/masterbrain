//! Windows PowerShell, for what only its modules can do.
//!
//! The scripts are fixed text. Whatever differs from call to call, names and
//! passwords included, goes in over standard input, so nothing of it is ever run
//! as a script or seen on a command line.

use crate::{sys, t};
use anyhow::{Context, Result, bail};
use serde_json::Value;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

pub fn system32() -> PathBuf {
    std::env::var_os("SystemRoot").map(PathBuf::from).unwrap_or_else(|| r"C:\Windows".into()).join("System32")
}

const BEFORE: &str = "$ErrorActionPreference = 'Stop'; $ProgressPreference = 'SilentlyContinue'
function Say($v) { [Console]::Out.WriteLine('MB:' + [Convert]::ToBase64String([Text.Encoding]::UTF8.GetBytes((ConvertTo-Json -InputObject $v -Compress -Depth 5)))) }
try {
$a = [Text.Encoding]::UTF8.GetString([Convert]::FromBase64String([Console]::In.ReadToEnd().Trim())) | ConvertFrom-Json
";
const AFTER: &str = "
} catch { Say @{ error = [string]$_.Exception.Message }; exit 1 }";

fn powershell(script: &str) -> std::process::Command {
    let mut c = sys::quiet(system32().join(r"WindowsPowerShell\v1.0\powershell.exe"));
    c.args(["-NoLogo", "-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", &format!("{BEFORE}{script}{AFTER}")]);
    // Started from a newer PowerShell, this would name that one's modules.
    c.env_remove("PSModulePath").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    c
}

fn pass(args: &Value) -> String {
    data_encoding::BASE64.encode(args.to_string().as_bytes())
}

fn answer(out: &std::process::Output) -> Result<Value> {
    let text = String::from_utf8_lossy(&out.stdout);
    let said = text.lines().rev().find_map(|l| l.trim().strip_prefix("MB:"));
    let Some(said) = said else {
        let err = crate::runner::decode(&out.stderr);
        bail!("PowerShell: {} {}", out.status, err.trim().chars().take(500).collect::<String>());
    };
    let v: Value = serde_json::from_slice(&data_encoding::BASE64.decode(said.as_bytes())?)?;
    if let Some(e) = v["error"].as_str() {
        bail!("{}", e.trim());
    }
    Ok(v)
}

/// For quick questions.
pub fn ask(script: &str, args: &Value) -> Result<Value> {
    use std::io::Write;
    let mut child = powershell(script).spawn().context("PowerShell")?;
    child.stdin.take().context("stdin")?.write_all(pass(args).as_bytes())?;
    // One that hangs must not hang the rest.
    let id = child.id();
    let (done, wait) = std::sync::mpsc::channel();
    let t = std::thread::spawn(move || drop(done.send(child.wait_with_output())));
    match wait.recv_timeout(Duration::from_secs(90)) {
        Ok(out) => {
            let _ = t.join();
            answer(&out?)
        }
        Err(_) => {
            let _ = sys::quiet(system32().join("taskkill.exe")).args(["/F", "/PID", &id.to_string()]).output();
            bail!(t!("Windows PowerShell 沒有回應", "Windows PowerShell did not answer"))
        }
    }
}

/// The same, for what may take longer. None if it took too long; it is ended then.
pub async fn tell(script: &str, args: &Value, limit: Duration) -> Result<Option<Value>> {
    use tokio::io::AsyncWriteExt;
    let call = async {
        let mut child = tokio::process::Command::from(powershell(script)).kill_on_drop(true).spawn().context("PowerShell")?;
        let mut to = child.stdin.take().context("stdin")?;
        to.write_all(pass(args).as_bytes()).await?;
        drop(to);
        answer(&child.wait_with_output().await?)
    };
    match tokio::time::timeout(limit, call).await {
        Ok(r) => r.map(Some),
        Err(_) => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn what_powershell_says_is_read_back() {
        let out = |text: &str| std::process::Output { status: Default::default(), stdout: text.into(), stderr: b"broken".to_vec() };
        let say = |v: Value| format!("noise\r\nMB:{}\r\n", pass(&v));
        assert_eq!(answer(&out(&say(json!({ "name": "測試" })))).unwrap()["name"], "測試");
        assert_eq!(answer(&out(&say(json!({ "error": "不行 " })))).unwrap_err().to_string(), "不行");
        assert!(answer(&out("")).unwrap_err().to_string().contains("broken"));
    }
}
