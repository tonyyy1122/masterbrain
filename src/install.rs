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

/// Whether something is being put in right now.
pub fn busy() -> bool {
    going(&view().state)
}

fn card(k: &Kit) -> KitView {
    KitView { name: k.name.into(), title: k.title.into(), terms: k.terms.into(), asks: k.asks }
}

/// All that this version knows. What a person reads before they say yes comes from
/// here, not from what another machine calls it.
pub fn known() -> Vec<KitView> {
    KITS.iter().map(card).collect()
}

/// What could be put on this machine and is not there.
pub fn offer(tools: &BTreeMap<String, String>) -> Vec<KitView> {
    KITS.iter().filter(|k| (cfg!(windows) || !k.windows_only) && !tools.contains_key(k.name)).map(card).collect()
}

/// Whether this can be put on a machine like this one.
pub fn check(name: &str) -> Result<()> {
    let kit = KITS.iter().find(|k| k.name == name).with_context(|| t!("不認得這個工具：{}", "that tool is not known here: {}", name))?;
    ensure!(cfg!(windows) || !kit.windows_only, t!("{} 只有 Windows 能裝", "{} is for Windows only", kit.title));
    Ok(())
}

/// Begins, and goes on by itself. How it goes is in `view`. Asked for again while it
/// goes on or when the tool is there, it does nothing: a host could hold back that a
/// request has arrived, so that it is made twice.
pub fn start(home: &Home, name: &str) -> Result<()> {
    check(name)?;
    if sys::find_tools(&home.load()?).contains_key(name) {
        return Ok(());
    }
    let on = tokio::runtime::Handle::try_current()?;
    {
        let mut now = NOW.lock().unwrap_or_else(|e| e.into_inner());
        if going(&now.state) {
            ensure!(now.name == name, t!("正在裝 {}，等它好了再裝下一個", "{} is being installed; wait for that first", now.name));
            return Ok(());
        }
        *now = InstallView { name: name.into(), state: "loading".into(), error: String::new() };
    }
    let (home, name) = (home.clone(), name.to_string());
    on.spawn(async move {
        let dir = home.path("installing");
        let done = async {
            tidy(&home);
            std::fs::create_dir_all(&dir)?;
            put_in(&home, &name, &dir).await?;
            let found = sys::find_tools(&home.load()?).remove(&name);
            works(&name, &found.context(t!("安裝程式結束了，但找不到這個工具", "the installer has ended, but the tool is not there"))?).await
        };
        let done = done.await;
        tidy(&home);
        match done {
            Ok(()) => show("done", ""),
            Err(e) => show("failed", &format!("{e:#}")),
        }
        sys::tools_changed();
    });
    Ok(())
}

/// Takes away what an earlier run has left half done.
pub fn clean(home: &Home) {
    if !busy() {
        tidy(home);
    }
}

fn tidy(home: &Home) {
    let tools = home.path("tools");
    let (node, old) = (tools.join("node"), tools.join("node.old"));
    if old.exists() && !node.exists() {
        let _ = std::fs::rename(&old, &node);
    }
    for d in [home.path("installing"), tools.join("new"), old].into_iter().chain(dotnet_dir().map(|d| beside(&d))) {
        let _ = std::fs::remove_dir_all(d);
    }
}

/// Runs it once, so that nothing is called ready that does not start.
async fn works(name: &str, path: &str) -> Result<()> {
    if name == "msbuild" {
        return Ok(());
    }
    let mut c = sys::quiet(path);
    c.arg(if name == "dotnet" { "--list-sdks" } else { "--version" });
    let mut c = tokio::process::Command::from(c);
    c.stdin(std::process::Stdio::null()).kill_on_drop(true);
    let out = tokio::time::timeout(Duration::from_secs(120), c.output()).await.context(t!("裝好了但沒有反應", "it was put in but does not answer"))??;
    let said = format!("{}\n{}", crate::runner::decode(&out.stdout), crate::runner::decode(&out.stderr));
    ensure!(out.status.success() && !out.stdout.is_empty(), t!("裝好了但跑不起來：{}", "it was put in but does not run: {}", tail(&said)));
    Ok(())
}

/// Where Microsoft's script puts .NET for one user.
fn dotnet_dir() -> Option<PathBuf> {
    if cfg!(windows) {
        std::env::var_os("LOCALAPPDATA").map(|p| PathBuf::from(p).join(r"Microsoft\dotnet"))
    } else {
        std::env::var_os("HOME").map(|p| PathBuf::from(p).join(".dotnet"))
    }
}

/// On the same disk, so that it can be moved over in one go.
fn beside(dir: &Path) -> PathBuf {
    dir.with_file_name("dotnet.masterbrain-new")
}

/// Moves all of it over, on top of what is there. The program itself comes last,
/// because it is what .NET is known by.
fn move_over(from: &Path, to: &Path) -> Result<()> {
    if !to.exists() {
        return std::fs::rename(from, to).with_context(|| to.display().to_string());
    }
    let mut all: Vec<PathBuf> = std::fs::read_dir(from)?.flatten().map(|e| e.path()).collect();
    all.sort_by_key(|p| (p.is_file(), p.file_stem().is_some_and(|n| n == "dotnet")));
    for p in all {
        let there = to.join(p.file_name().context("no name")?);
        if p.is_dir() {
            move_over(&p, &there)?;
        } else {
            std::fs::rename(&p, &there).with_context(|| there.display().to_string())?;
        }
    }
    Ok(())
}

async fn put_in(home: &Home, name: &str, dir: &Path) -> Result<()> {
    match name {
        "dotnet" => {
            let file = dir.join(if cfg!(windows) { "dotnet-install.ps1" } else { "dotnet-install.sh" });
            load(if cfg!(windows) { "https://dot.net/v1/dotnet-install.ps1" } else { "https://dot.net/v1/dotnet-install.sh" }, &file).await?;
            if cfg!(windows) {
                by_microsoft(&file).await?;
            }
            let to = dotnet_dir().context("no home folder")?;
            let new = beside(&to);
            show("installing", "");
            let [channel, place, path] = if cfg!(windows) { ["-Channel", "-InstallDir", "-NoPath"] } else { ["--channel", "--install-dir", "--no-path"] };
            script(&file, &[channel.as_ref(), "LTS".as_ref(), place.as_ref(), new.as_os_str(), path.as_ref()]).await?;
            // Before it takes the place of anything.
            works(name, &new.join(if cfg!(windows) { "dotnet.exe" } else { "dotnet" }).to_string_lossy()).await?;
            tokio::task::spawn_blocking(move || move_over(&new, &to)).await?
        }
        "claude" => {
            let file = dir.join(if cfg!(windows) { "claude.ps1" } else { "claude.sh" });
            load(if cfg!(windows) { "https://claude.ai/install.ps1" } else { "https://claude.ai/install.sh" }, &file).await?;
            show("installing", "");
            script(&file, &[]).await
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
            let v = match powershell::tell(script, &json!({ "file": setup }), Duration::from_secs(3 * 3600)).await {
                Ok(v) => v.context(t!("等了 3 小時還沒裝完，請到那台電腦上看", "it was not finished after 3 hours; have a look at that computer"))?,
                Err(e) => {
                    return Err(
                        e.context(t!("那台電腦上沒有人按「是」，或安裝沒有開始", "nobody pressed Yes on that computer, or the installer did not start"))
                    );
                }
            };
            match v["code"].as_i64() {
                // The second one asks for a restart some time.
                Some(0 | 3010) => Ok(()),
                n => bail!(t!("安裝程式結束，代碼 {:?}", "the installer ended with code {:?}", n)),
            }
        }
        _ => bail!("unknown tool"),
    }
}

fn tail(text: &str) -> String {
    let lines: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    lines[lines.len().saturating_sub(4)..].join(" / ")
}

/// Runs a maker's own script, in a shell of its own.
async fn script(file: &Path, args: &[&std::ffi::OsStr]) -> Result<()> {
    let mut c = if cfg!(windows) {
        let mut c = sys::quiet(powershell::system32().join(r"WindowsPowerShell\v1.0\powershell.exe"));
        c.args(["-NoLogo", "-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-File"]).env_remove("PSModulePath");
        c
    } else {
        sys::quiet("bash")
    };
    c.arg(file).args(args).stdin(std::process::Stdio::null());
    let mut c = tokio::process::Command::from(c);
    let out = tokio::time::timeout(Duration::from_secs(1800), c.kill_on_drop(true).output());
    let out = out.await.context(t!("花太久了，已停止", "it took too long and was stopped"))??;
    ensure!(out.status.success(), "{} {}", out.status, tail(&format!("{}\n{}", crate::runner::decode(&out.stdout), crate::runner::decode(&out.stderr))));
    Ok(())
}

/// Whether Microsoft has signed this file, as Windows itself sees it.
async fn by_microsoft(file: &Path) -> Result<()> {
    let script =
        "$s = Get-AuthenticodeSignature -LiteralPath $a.file; Say @{ ok = ([string]$s.Status -eq 'Valid'); by = [string]$s.SignerCertificate.Subject }";
    let v = powershell::tell(script, &json!({ "file": file }), Duration::from_secs(120)).await?.context("PowerShell")?;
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
        // What is there may be in use. It is put aside whole, or stays as it is.
        let (node, old) = (to.join("node"), to.join("node.old"));
        if node.exists() {
            std::fs::rename(&node, &old)?;
        }
        if let Err(e) = std::fs::rename(inside, &node) {
            let _ = std::fs::rename(&old, &node);
            return Err(e.into());
        }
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

    #[test]
    fn a_new_one_goes_over_what_is_there() {
        use crate::testutil::write;
        let d = crate::testutil::temp();
        let (new, to) = (d.path().join("new"), d.path().join("to"));
        for (f, t) in [("dotnet", "2"), ("sdk/2/a", "2"), ("shared/x/2/b", "2")] {
            write(&new, f, t);
        }
        for (f, t) in [("tools/mine", "kept"), ("sdk/1/a", "1"), ("dotnet", "1")] {
            write(&to, f, t);
        }
        move_over(&new, &to).unwrap();
        for (f, t) in [("tools/mine", "kept"), ("sdk/1/a", "1"), ("sdk/2/a", "2"), ("shared/x/2/b", "2"), ("dotnet", "2")] {
            assert_eq!(std::fs::read_to_string(to.join(f)).unwrap(), t, "{f}");
        }
    }

    #[test]
    fn what_was_left_half_done_goes_away() {
        use crate::testutil::write;
        let d = crate::testutil::temp();
        let home = Home::at(d.path().into()).unwrap();
        write(&home.path("tools"), "node.old/bin/node", "old");
        write(&home.path("tools"), "new/x", "");
        write(&home.path("installing"), "x", "");
        tidy(&home);
        assert!(home.path("tools").join("node/bin/node").is_file(), "the one before is put back");
        assert!(!home.path("tools").join("node.old").exists() && !home.path("tools").join("new").exists() && !home.path("installing").exists());
    }

    #[tokio::test]
    #[ignore = "installs Claude Code for this user"]
    async fn gets_claude() {
        let d = crate::testutil::temp();
        let home = Home::at(d.path().into()).unwrap();
        println!("before: {:?}", sys::find_tools(&home.load().unwrap()).get("claude"));
        start(&home, "claude").unwrap();
        while busy() {
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        println!("{:?} {:?}", view(), sys::find_tools(&home.load().unwrap()).get("claude"));
        assert_eq!(view().state, "done");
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
            works(name, &program.to_string_lossy()).await.unwrap();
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
