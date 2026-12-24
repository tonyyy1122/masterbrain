//! Fitting into the rest of the machine: Claude Desktop, Claude Code, and
//! starting with the computer.

use crate::config::Home;
use crate::{sys, t};
use anyhow::{Context, Result, ensure};
use std::io::Write;
use std::path::{Path, PathBuf};

/// The copy that everything points at, so the downloaded file can be deleted.
/// On a Mac the app in the Applications folder is that copy already.
pub fn installed(home: &Home) -> PathBuf {
    if let Some(app) = mac_app() {
        return app;
    }
    home.path("bin").join(if cfg!(windows) { "masterbrain.exe" } else { "masterbrain" })
}

fn mac_app() -> Option<PathBuf> {
    std::env::current_exe().ok().filter(|e| cfg!(target_os = "macos") && e.to_string_lossy().contains(".app/Contents/MacOS/"))
}

/// Copies this program into place if a newer or different one is running.
pub fn install(home: &Home) -> Result<PathBuf> {
    let (from, to) = (std::env::current_exe()?, installed(home));
    // A Mac runs an app that was never moved from a passing place, which is gone next time.
    ensure!(
        !from.to_string_lossy().contains("/AppTranslocation/"),
        t!("请先把 masterbrain 拖进“应用程序”文件夹，再从那里打开", "move masterbrain to the Applications folder first, then open it from there")
    );
    if from == to || std::fs::canonicalize(&from).ok() == std::fs::canonicalize(&to).ok() {
        return Ok(to);
    }
    if same_content(&from, &to) {
        return Ok(to);
    }
    std::fs::create_dir_all(to.parent().context("no parent")?)?;
    let new = to.with_extension(format!("new{:x}", rand::random::<u32>()));
    std::fs::copy(&from, &new)?;
    // A running program cannot be overwritten on Windows, but it can be moved aside.
    let old = to.with_extension("old");
    let _ = std::fs::remove_file(&old);
    if to.exists() {
        std::fs::rename(&to, &old)?;
    }
    std::fs::rename(&new, &to)?;
    Ok(to)
}

fn same_content(a: &Path, b: &Path) -> bool {
    let size = |p: &Path| p.metadata().map(|m| m.len()).ok();
    size(a).is_some() && size(a) == size(b) && std::fs::read(a).ok() == std::fs::read(b).ok()
}

/// Opens the page. Its address holds a key, and on a Mac or Linux everyone signed
/// in to the computer can read command lines, so it is not put on one.
pub fn open_page(home: &Home, url: &str) -> Result<()> {
    if cfg!(target_os = "macos") {
        let mut c = std::process::Command::new("osascript").arg("-").stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::null()).spawn()?;
        // The address is our own: digits, letters and a few signs, none of them a quote.
        c.stdin.take().context("no input")?.write_all(format!("open location \"{url}\"\n").as_bytes())?;
        ensure!(c.wait()?.success(), "osascript could not open the page");
    } else if cfg!(windows) {
        open(url);
    } else {
        let file = home.path("open.html");
        crate::config::write_private(&file, format!("<!doctype html><meta http-equiv=\"refresh\" content=\"0;url={url}\">").as_bytes())?;
        open(&file.to_string_lossy());
    }
    Ok(())
}

/// Opens a web address or a file the way a double-click would.
pub fn open(what: &str) {
    let _ = if cfg!(windows) {
        sys::quiet("rundll32").args(["url.dll,FileProtocolHandler", what]).spawn()
    } else if cfg!(target_os = "macos") {
        std::process::Command::new("open").arg(what).spawn()
    } else {
        std::process::Command::new("xdg-open").arg(what).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn()
    };
}

/// Makes the file that Claude Desktop installs with a double-click.
pub fn desktop_bundle(home: &Home) -> Result<PathBuf> {
    let exe = install(home)?;
    let file = exe.file_name().context("no name")?.to_string_lossy().into_owned();
    let entry = format!("server/{file}");
    let tools: Vec<_> = crate::mcp::tools().iter().map(|t| serde_json::json!({ "name": t["name"], "description": t["description"] })).collect();
    let manifest = serde_json::json!({
        "manifest_version": "0.3",
        "name": "masterbrain",
        "display_name": "masterbrain",
        "version": crate::proto::VERSION,
        "description": t!("把编译和测试派到你自己的其他电脑", "Send builds and tests to your other computers"),
        "author": { "name": "tonyyy1122", "url": "https://github.com/tonyyy1122/masterbrain" },
        "license": "Apache-2.0",
        "server": {
            "type": "binary",
            "entry_point": entry,
            "mcp_config": { "command": format!("${{__dirname}}/{entry}"), "args": ["mcp"], "env": {} },
        },
        "tools": tools,
        "compatibility": { "platforms": [if cfg!(windows) { "win32" } else if cfg!(target_os = "macos") { "darwin" } else { "linux" }] },
    });
    let out = home.path("masterbrain.mcpb");
    let mut zip = zip::ZipWriter::new(std::fs::File::create(&out)?);
    let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    zip.start_file("manifest.json", opts)?;
    zip.write_all(&serde_json::to_vec_pretty(&manifest)?)?;
    zip.start_file(&entry, opts.unix_permissions(0o755))?;
    std::io::copy(&mut std::fs::File::open(&exe)?, &mut zip)?;
    zip.finish()?;
    Ok(out)
}

pub fn add_to_claude_code(home: &Home) -> Result<String> {
    let exe = install(home)?;
    let claude = sys::which("claude").context(t!("这台电脑没有装 Claude Code", "Claude Code is not installed on this machine"))?;
    // Adding fails if it is there already, perhaps with an old path.
    let _ = sys::quiet(&claude).args(["mcp", "remove", "--scope", "user", "masterbrain"]).output();
    let out = sys::quiet(&claude).args(["mcp", "add", "--scope", "user", "masterbrain", "--"]).arg(&exe).arg("mcp").output()?;
    let said = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr)).trim().to_string();
    ensure!(out.status.success(), "{said}");
    Ok(said)
}

const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";

fn agent_file() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join("Library/LaunchAgents/io.github.tonyyy1122.masterbrain.plist")
}

pub fn autostart_on(_home: &Home) -> bool {
    if cfg!(windows) {
        sys::quiet("reg").args(["query", RUN_KEY, "/v", "masterbrain"]).output().is_ok_and(|o| o.status.success())
    } else {
        cfg!(target_os = "macos") && agent_file().is_file()
    }
}

pub fn autostart(home: &Home, on: bool) -> Result<()> {
    let exe = install(home)?;
    if cfg!(windows) {
        let line = format!("\"{}\" start", exe.display());
        let out = if on {
            sys::quiet("reg").args(["add", RUN_KEY, "/v", "masterbrain", "/t", "REG_SZ", "/d", &line, "/f"]).output()?
        } else {
            sys::quiet("reg").args(["delete", RUN_KEY, "/v", "masterbrain", "/f"]).output()?
        };
        ensure!(out.status.success(), "{}", crate::runner::decode(&out.stderr));
    } else if cfg!(target_os = "macos") {
        let file = agent_file();
        if on {
            std::fs::create_dir_all(file.parent().context("no parent")?)?;
            std::fs::write(&file, agent_plist(&exe))?;
        } else if file.exists() {
            std::fs::remove_file(&file)?;
        }
    } else {
        anyhow::bail!(t!("这个系统还不支持自动启动", "starting with the computer is not supported on this system yet"));
    }
    Ok(())
}

fn agent_plist(exe: &Path) -> String {
    let path = exe.to_string_lossy().replace('&', "&amp;").replace('<', "&lt;");
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>Label</key><string>io.github.tonyyy1122.masterbrain</string>
<key>ProgramArguments</key><array><string>{path}</string><string>up</string></array>
<key>RunAtLoad</key><true/>
</dict></plist>
"#
    )
}

/// Starts the long-running part on its own, so it outlives whatever called it.
pub fn start_in_background(home: &Home) -> Result<()> {
    let exe = install(home)?;
    let log = std::fs::File::create(home.path("masterbrain.log"))?;
    let mut c = sys::quiet(&exe);
    c.arg("up").stdin(std::process::Stdio::null()).stdout(log.try_clone()?).stderr(log);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        c.process_group(0);
    }
    c.spawn()?;
    Ok(())
}
