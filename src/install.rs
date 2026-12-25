//! Getting a build tool that this machine lacks, when the person asks for it.
//!
//! Only the tools listed here, only from where their makers offer them, and as
//! this user, without administrator rights. The one exception is Microsoft's build
//! tools for old projects: Windows itself asks at the machine before those go in,
//! and nothing here gets round that.

use crate::config::Home;
use crate::proto::{InstallView, KitView};
use crate::update::Updates;
use crate::{powershell, sys, t};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;
use tokio::io::AsyncWriteExt;

struct Kit {
    /// As in the list of tools.
    name: &'static str,
    title: &'static str,
    /// Where its terms are, for the person to read before.
    terms: &'static str,
    windows_only: bool,
    /// Windows asks for an administrator.
    asks: bool,
}

const KITS: &[Kit] = &[
    Kit { name: "dotnet", title: ".NET SDK", terms: "https://dotnet.microsoft.com/platform/free", windows_only: false, asks: false },
    Kit { name: "node", title: "Node.js", terms: "https://github.com/nodejs/node/blob/main/LICENSE", windows_only: false, asks: false },
    Kit { name: "claude", title: "Claude Code", terms: "https://code.claude.com/docs/en/legal-and-compliance", windows_only: false, asks: false },
    Kit { name: "msbuild", title: "Visual Studio Build Tools", terms: "https://visualstudio.microsoft.com/license-terms/", windows_only: true, asks: true },
];

/// Far more than any of these is.
const MAX: u64 = 1024 * 1024 * 1024;

static NOW: Mutex<InstallView> = Mutex::new(InstallView { name: String::new(), state: String::new(), error: String::new() });

pub fn view() -> InstallView {
    NOW.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

fn show(state: &str, error: &str) {
    let mut now = NOW.lock().unwrap_or_else(|e| e.into_inner());
    (now.state, now.error) = (state.into(), error.chars().take(600).collect());
}

fn going(state: &str) -> bool {
    matches!(state, "loading" | "installing" | "asking")
}

/// What could be put on this machine and is not there.
pub fn offer(tools: &BTreeMap<String, String>) -> Vec<KitView> {
    let fits = |k: &&Kit| (cfg!(windows) || !k.windows_only) && !tools.contains_key(k.name);
    KITS.iter().filter(fits).map(|k| KitView { name: k.name.into(), title: k.title.into(), terms: k.terms.into(), asks: k.asks }).collect()
}

/// Whether this can be put here now.
pub fn check(name: &str) -> Result<()> {
    let kit = KITS.iter().find(|k| k.name == name).with_context(|| t!("不認得這個工具：{}", "that tool is not known here: {}", name))?;
    ensure!(cfg!(windows) || !kit.windows_only, t!("{} 只有 Windows 能裝", "{} is for Windows only", kit.title));
    let v = view();
    ensure!(!going(&v.state), t!("正在裝 {}，等它好了再裝下一個", "{} is being installed; wait for that first", v.name));
    Ok(())
}

/// Begins, and goes on by itself. How it goes is in `view`.
pub fn start(home: &Home, name: &str) -> Result<()> {
    check(name)?;
    *NOW.lock().unwrap_or_else(|e| e.into_inner()) = InstallView { name: name.into(), state: "loading".into(), error: String::new() };
    let (home, name) = (home.clone(), name.to_string());
    tokio::runtime::Handle::try_current()?.spawn(async move {
        let dir = home.path("installing");
        let _ = std::fs::remove_dir_all(&dir);
        let done = async {
            std::fs::create_dir_all(&dir)?;
            put_in(&home, &name, &dir).await
        };
        match done.await {
            Ok(()) => show("done", ""),
            Err(e) => show("failed", &format!("{e:#}")),
        }
        let _ = std::fs::remove_dir_all(&dir);
        sys::tools_changed();
    });
    Ok(())
}

async fn put_in(home: &Home, name: &str, dir: &Path) -> Result<()> {
    match name {
        "dotnet" if cfg!(windows) => {
            let script = dir.join("dotnet-install.ps1");
            load("https://dot.net/v1/dotnet-install.ps1", &script).await?;
            by_microsoft(&script).await?;
            let to = PathBuf::from(std::env::var_os("LOCALAPPDATA").context("LOCALAPPDATA")?).join(r"Microsoft\dotnet");
            show("installing", "");
            // Ends with an error of its own if something is wrong.
            run("& $a.file -Channel LTS -InstallDir $a.to -NoPath *> $a.log; Say @{}", json!({ "file": script, "to": to, "log": dir.join("log.txt") }), 1800)
                .await
                .map(drop)
        }
        "dotnet" => {
            let script = dir.join("dotnet-install.sh");
            load("https://dot.net/v1/dotnet-install.sh", &script).await?;
            let to = PathBuf::from(std::env::var_os("HOME").context("HOME")?).join(".dotnet");
            show("installing", "");
            shell(&script, &["--channel".as_ref(), "LTS".as_ref(), "--install-dir".as_ref(), to.as_os_str(), "--no-path".as_ref()]).await
        }
        "claude" if cfg!(windows) => {
            let script = dir.join("claude.ps1");
            load("https://claude.ai/install.ps1", &script).await?;
            show("installing", "");
            run("& $a.file *> $a.log; Say @{}", json!({ "file": script, "log": dir.join("log.txt") }), 1800).await.map(drop)
        }
        "claude" => {
            let script = dir.join("claude.sh");
            load("https://claude.ai/install.sh", &script).await?;
            show("installing", "");
            shell(&script, &[]).await
        }
        "node" => node(home, dir).await,
        "msbuild" => {
            let setup = dir.join("vs_BuildTools.exe");
            load("https://aka.ms/vs/17/release/vs_BuildTools.exe", &setup).await?;
            by_microsoft(&setup).await?;
            show("asking", "");
            // Windows asks on this machine's screen, and only a person there can say yes.
            let script = "$p = Start-Process -FilePath $a.file -Verb RunAs -Wait -PassThru -ArgumentList '--passive --wait --norestart --add Microsoft.VisualStudio.Workload.ManagedDesktopBuildTools --includeRecommended'
Say @{ code = $p.ExitCode }";
            let v = run(script, json!({ "file": setup }), 3 * 3600)
                .await
                .context(t!("那台電腦上沒有人按「是」，或安裝沒有開始", "nobody pressed Yes on that computer, or the installer did not start"))?;
            match v["code"].as_i64() {
                // The second one asks for a restart some time.
                Some(0 | 3010) => Ok(()),
                n => bail!(t!("安裝程式結束，代碼 {:?}", "the installer ended with code {:?}", n)),
            }
        }
        _ => bail!("unknown tool"),
    }
}

async fn run(script: &str, args: Value, limit: u64) -> Result<Value> {
    let log = args["log"].as_str().map(PathBuf::from);
    let done = powershell::tell(script, &args, Duration::from_secs(limit)).await;
    let last = || log.and_then(|l| std::fs::read(l).ok()).map(|r| tail(&crate::runner::decode(&r))).unwrap_or_default();
    match done {
        Ok(Some(v)) => Ok(v),
        Ok(None) => bail!(t!("花太久了，已停止。{}", "it took too long and was stopped. {}", last())),
        Err(e) => Err(e.context(last())),
    }
}

fn tail(text: &str) -> String {
    let lines: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    lines[lines.len().saturating_sub(4)..].join(" / ")
}

async fn shell(script: &Path, args: &[&std::ffi::OsStr]) -> Result<()> {
    let mut c = tokio::process::Command::new("bash");
    c.arg(script).args(args).stdin(std::process::Stdio::null()).kill_on_drop(true);
    let out = tokio::time::timeout(Duration::from_secs(1800), c.output()).await.context(t!("花太久了，已停止", "it took too long and was stopped"))??;
    ensure!(out.status.success(), "{} {}", out.status, tail(&format!("{}\n{}", crate::runner::decode(&out.stdout), crate::runner::decode(&out.stderr))));
    Ok(())
}

/// Whether Microsoft has signed this file, as Windows itself sees it.
async fn by_microsoft(file: &Path) -> Result<()> {
    let script =
        "$s = Get-AuthenticodeSignature -LiteralPath $a.file; Say @{ ok = ([string]$s.Status -eq 'Valid'); by = [string]$s.SignerCertificate.Subject }";
    let v = run(script, json!({ "file": file }), 120).await?;
    let by = v["by"].as_str().unwrap_or("");
    ensure!(
        v["ok"] == true && by.split(", ").any(|p| p == "O=Microsoft Corporation"),
        t!("下載的檔案沒有 Microsoft 的簽名，沒有執行", "the file that came is not signed by Microsoft and was not run")
    );
    Ok(())
}

async fn load(url: &str, to: &Path) -> Result<()> {
    let mut res = Updates::web()?.get(url).send().await.map_err(|e| e.without_url()).with_context(|| url.to_string())?;
    ensure!(res.status().is_success(), "{url}: {}", res.status());
    let mut f = tokio::fs::File::create(to).await?;
    let mut have = 0;
    while let Some(c) = res.chunk().await.map_err(|e| e.without_url())? {
        have += c.len() as u64;
        ensure!(have <= MAX, "too large");
        f.write_all(&c).await?;
    }
    f.flush().await?;
    Ok(())
}

/// The version with long support, from the maker's own list.
async fn node(home: &Home, dir: &Path) -> Result<()> {
    const FROM: &str = "https://nodejs.org/dist";
    let list = dir.join("index.json");
    load(&format!("{FROM}/index.json"), &list).await?;
    let list: Vec<Value> = serde_json::from_slice(&std::fs::read(list)?)?;
    let version = list.iter().find(|v| v["lts"].is_string()).and_then(|v| v["version"].as_str()).context("no version")?;
    ensure!(version.len() < 20 && version.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.'), "bad version");
    let cpu = if cfg!(target_arch = "aarch64") { "arm64" } else { "x64" };
    let name = match std::env::consts::OS {
        "windows" => format!("node-{version}-win-{cpu}.zip"),
        "macos" => format!("node-{version}-darwin-{cpu}.tar.gz"),
        _ => format!("node-{version}-linux-{cpu}.tar.gz"),
    };
    let (sums, pack) = (dir.join("sums.txt"), dir.join(&name));
    load(&format!("{FROM}/{version}/SHASUMS256.txt"), &sums).await?;
    load(&format!("{FROM}/{version}/{name}"), &pack).await?;
    show("installing", "");
    let to = home.path("tools");
    tokio::task::spawn_blocking(move || {
        let mut hash = Sha256::new();
        std::io::copy(&mut std::fs::File::open(&pack)?, &mut hash)?;
        let sum = data_encoding::HEXLOWER.encode(&hash.finalize());
        let listed = std::fs::read_to_string(&sums)?.lines().any(|l| l.split_once("  ").is_some_and(|(s, n)| s == sum && n == name));
        ensure!(listed, t!("下載的檔案和 Node.js 公布的不一樣，沒有採用", "the file that came is not the one that Node.js lists; not taken"));
        let new = to.join("new");
        let _ = std::fs::remove_dir_all(&new);
        std::fs::create_dir_all(&new)?;
        let file = std::fs::File::open(&pack)?;
        if name.ends_with(".zip") {
            zip::ZipArchive::new(file)?.extract(&new)?;
        } else {
            tar::Archive::new(flate2::read::GzDecoder::new(file)).unpack(&new)?;
        }
        // All of it is in one folder.
        let inside = std::fs::read_dir(&new)?.flatten().map(|e| e.path()).find(|p| p.is_dir()).context("nothing in it")?;
        let old = to.join("node");
        if old.exists() {
            std::fs::remove_dir_all(&old)?;
        }
        std::fs::rename(inside, &old)?;
        let _ = std::fs::remove_dir_all(&new);
        Ok(())
    })
    .await?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_is_missing_and_known_is_offered() {
        let have = [("dotnet".to_string(), "x".to_string())].into();
        let names: Vec<String> = offer(&have).into_iter().map(|k| k.name).collect();
        assert!(!names.contains(&"dotnet".into()) && names.contains(&"node".into()));
        assert_eq!(names.contains(&"msbuild".into()), cfg!(windows));
        assert!(check("rm -rf").is_err() && check("").is_err());
        assert!(KITS.iter().all(|k| sys::TOOLS.contains(&k.name) && k.terms.starts_with("https://")));
        assert_eq!(tail("a\n\nb\nc\nd\ne\n"), "b / c / d / e");
    }

    /// Really fetches and installs, in a home of its own as far as the maker allows.
    #[tokio::test]
    #[ignore = "downloads from the makers' pages and leaves the .NET SDK installed"]
    async fn gets_real_tools() {
        let d = crate::testutil::temp();
        let home = Home::at(d.path().into()).unwrap();
        for (name, program) in [
            ("node", None),
            (
                "dotnet",
                if cfg!(windows) {
                    std::env::var_os("LOCALAPPDATA").map(|p| PathBuf::from(p).join(r"Microsoft\dotnet\dotnet.exe"))
                } else {
                    std::env::var_os("HOME").map(|p| PathBuf::from(p).join(".dotnet/dotnet"))
                },
            ),
        ] {
            let dir = home.path("installing");
            std::fs::create_dir_all(&dir).unwrap();
            put_in(&home, name, &dir).await.unwrap();
            let program = program.unwrap_or_else(|| home.path("tools").join("node").join(if cfg!(windows) { "node.exe" } else { "bin/node" }));
            let out = std::process::Command::new(&program).arg("--version").output().unwrap();
            println!("{name}: {}", String::from_utf8_lossy(&out.stdout));
            assert!(out.status.success());
        }
        #[cfg(windows)]
        {
            let setup = d.path().join("vs.exe");
            load("https://aka.ms/vs/17/release/vs_BuildTools.exe", &setup).await.unwrap();
            by_microsoft(&setup).await.unwrap();
            crate::testutil::write(d.path(), "x.ps1", "echo hi");
            assert!(by_microsoft(&d.path().join("x.ps1")).await.is_err());
        }
    }
}
