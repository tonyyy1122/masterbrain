//! masterbrain: hand builds and VMware tests to your other computers.

mod adjust;
mod blobs;
mod claude;
mod config;
mod daemon;
mod desktop;
mod develop;
mod disks;
mod dotnet;
mod files;
mod git;
mod gpu;
mod guest;
mod hub;
mod hyperv;
mod install;
mod lang;
mod ledger;
mod mcp;
mod near;
mod net;
mod notify;
mod phone;
mod powershell;
mod project;
mod proto;
mod redact;
mod release;
mod remote;
mod reuse;
mod runner;
mod secret;
mod swap;
mod sys;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod testutil;
mod trust;
mod update;
mod vmware;
mod worker;

use anyhow::{Result, bail, ensure};
use clap::{Parser, Subcommand};
use config::Home;
use daemon::{Ask, Daemon, Door};
use proto::{Reply, Request};
use serde_json::Value;
use std::io::{IsTerminal, Write};
use std::time::Duration;

#[derive(Parser)]
#[command(version = proto::VERSION, about = "Send builds and VMware tests to your other computers, by free memory and CPU")]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Start in the background and open the page (the same as no command)
    Open,
    /// Run in this window until closed
    Up {
        /// A new version that the old one is watching
        #[arg(long, hide = true)]
        on_trial: bool,
    },
    /// Start in the background without opening the page
    Start,
    /// Stop the one in the background
    Stop,
    /// Speak MCP on standard input and output, for Claude and ChatGPT
    Mcp,
    /// Show machines and their free memory
    Machines,
    /// Show tasks and their stages
    Status {
        id: Option<String>,
    },
    /// Start a task on its own branch
    Task {
        project: String,
        title: String,
        /// Have a Claude Code session on another computer write the code
        #[arg(long)]
        instruction: Option<String>,
    },
    /// Send the code and run tasks, then follow along
    Run {
        /// A task id, a project name, or a full folder path (default: this folder)
        target: Option<String>,
        /// Only these tasks from masterbrain.toml
        #[arg(long = "task")]
        tasks: Vec<String>,
        #[arg(long)]
        keep_vm: bool,
        /// Do not wait for the end
        #[arg(long)]
        no_wait: bool,
    },
    /// Print a job's whole output
    Logs {
        job: String,
    },
    /// Fetch the files that a task made
    Fetch {
        id: String,
    },
    Cancel {
        id: String,
    },
    /// Send an interrupted or failed task again as it was
    Retry {
        id: String,
    },
    /// Merge a task that has passed into the main branch
    Merge {
        id: String,
    },
    /// Make a one-time code for a new machine and confirm it (control computer)
    Pair,
    /// Join a host with a pairing code, or with its 8 lines of digits and a phone
    Join {
        code: String,
        /// The host's own relay, if it has one. A pairing code says so by itself
        #[arg(long, default_value = "")]
        relay: String,
    },
    /// Show paired computers
    Devices,
    /// Remove a computer by its name (control computer)
    Remove {
        name: String,
    },
    /// Look at tasks waiting for approval and decide (control computer)
    Approve,
    /// Cancel everything and stop handing out work
    StopAll,
    Resume,
    /// Look for a new version and bring every computer to it (control computer)
    Update,
    /// Open the page where a new version is signed. Only for whoever publishes
    /// masterbrain, so the usual page and the usual help do not mention it.
    #[command(hide = true)]
    Publish,
    /// Write the list that is signed for a new version (for publishing)
    #[command(hide = true)]
    ReleaseList {
        /// Folder with the finished files
        files: std::path::PathBuf,
        /// Folder with changes.zh.txt and changes.en.txt
        notes: std::path::PathBuf,
        /// The oldest version that can go to this one by itself
        oldest: String,
    },
    /// Show what was done, by whom
    Audit {
        #[arg(default_value_t = 50)]
        last: usize,
    },
}

#[tokio::main]
async fn main() {
    let command = Cli::parse().command.unwrap_or(Command::Open);
    // The Finder leaves what it opens to launchd, which is always process 1.
    #[cfg(target_os = "macos")]
    let clicked = matches!(command, Command::Open) && std::os::unix::process::parent_id() == 1;
    if let Err(e) = run(command).await {
        eprintln!("{e:#}");
        #[cfg(target_os = "macos")]
        if clicked {
            say_in_a_window(&format!("{e:#}"));
        }
        std::process::exit(1);
    }
}

/// An app that was opened with a click has no terminal, so nobody would see what went wrong.
/// Comes back when the person has closed the window.
#[cfg(target_os = "macos")]
fn say_in_a_window(what: &str) {
    let mut c = sys::quiet("/usr/bin/osascript");
    // In front of the other windows if it can be, but shown in any case.
    for line in ["on run a", "try", "activate", "end try", "display alert (item 1 of a) message (item 2 of a) as critical", "end run"] {
        c.args(["-e", line]);
    }
    // The words go in as arguments and are never part of the script.
    let _ = c.args(["--", &t!("masterbrain 沒有打開", "masterbrain did not open"), what]).status();
}

async fn run(command: Command) -> Result<()> {
    let home = Home::find()?;
    let lang = std::env::var("MASTERBRAIN_LANG").ok().or_else(|| home.load().ok().map(|c| c.lang)).unwrap_or_default();
    lang::set(&lang);
    if let Command::ReleaseList { files, notes, oldest } = &command {
        return update::write_list(files, notes, oldest);
    }
    let by_person = matches!(command, Command::Open | Command::Publish | Command::Start | Command::Up { .. });
    let end = async || {
        if mcp::running(&home).await {
            let _ = stop(&home).await;
        }
    };
    if let swap::Turn::Other(program) = swap::turn(&home, by_person, end).await? {
        match swap::hand_over(&program)? {}
    }
    let host = |request| Ask::Host { request };
    match command {
        Command::ReleaseList { .. } => {}
        Command::Update => update_all(&home).await?,
        Command::Open | Command::Publish => {
            start(&home).await?;
            let mut url = page(&home).await?;
            if matches!(command, Command::Publish) {
                url += "/publish";
            }
            println!("{}", t!("masterbrain 正在執行。頁面（只能打開一次）：{}", "masterbrain is running. Page (opens once): {}", url));
            claude::open_page(&home, &url)?;
        }
        Command::Start => start(&home).await?,
        Command::Up { on_trial } => up(home, on_trial).await?,
        Command::Stop => stop(&home).await?,
        Command::Mcp => mcp::serve(home).await?,
        Command::Machines => {
            let (o, s) = (overview(&home).await?, daemon::call(&home, &Ask::State).await?);
            println!("{}", mcp::machines_text(&o, &s["projects"]));
        }
        Command::Status { id } => {
            let o = overview(&home).await?;
            for w in o.works.iter().filter(|w| id.as_ref().is_none_or(|i| *i == w.id)).take(30) {
                println!("{}\n", shown(&mcp::work_text(&o, w, id.is_some())));
            }
        }
        Command::Task { project, title, instruction } => {
            let project = target_or_here(Some(project))?;
            let v = daemon::call(&home, &Ask::StartTask { project, title, instruction: instruction.unwrap_or_default() }).await?;
            println!("{}", t!("任務 {}\n分支 {}\n資料夾 {}", "task {}\nbranch {}\nfolder {}", text(&v["work"]), text(&v["branch"]), text(&v["folder"])));
        }
        Command::Run { target, tasks, keep_vm, no_wait } => {
            let v = daemon::call(&home, &Ask::Run { target: target_or_here(target)?, tasks, keep_vm }).await?;
            println!("{}", t!("任務 {}：{} 個檔案，新傳 {} 個", "task {}: {} files, {} sent", text(&v["work"]), v["files"], v["files_sent"]));
            for h in v["held_back"].as_array().into_iter().flatten() {
                println!("{}", t!("沒有傳（像是密碼或資料庫）：{}", "not sent (looks like a secret or a database): {}", text(h)));
            }
            for l in v["left_out"].as_array().into_iter().flatten() {
                println!("{}", t!("沒有傳（在 git 裡，但 .gitignore 有列）：{}", "not sent (in git, but named in .gitignore): {}", text(l)));
            }
            if v["needs_approval"] == true {
                println!(
                    "{}",
                    t!(
                        "等你核准：在指揮電腦的頁面上核准，或執行 masterbrain approve",
                        "waiting for your approval: on the page of a control computer, or with masterbrain approve"
                    )
                );
            }
            if !no_wait {
                follow(&home, &text(&v["work"])).await?;
            }
        }
        Command::Logs { job } => {
            let mut offset = 0;
            loop {
                let Reply::Log { text, next } = serde_json::from_value(daemon::call(&home, &host(Request::Log { id: job.clone(), offset })).await?)? else {
                    bail!("unexpected reply")
                };
                if text.is_empty() {
                    break;
                }
                print!("{text}");
                offset = next;
            }
        }
        Command::Fetch { id } => {
            let v = daemon::call(&home, &Ask::Fetch { id, to: String::new() }).await?;
            println!("{}", t!("{} 個檔案在 {}", "{} files in {}", v["files"], text(&v["folder"])));
            if v["by_host"] == true {
                println!("{}", daemon::only_the_host());
            }
        }
        Command::Cancel { id } => drop(daemon::call(&home, &host(Request::Cancel { id })).await?),
        Command::Retry { id } => drop(daemon::call(&home, &host(Request::Retry { id })).await?),
        Command::Merge { id } => {
            let look = daemon::call(&home, &Ask::MergeLook { work: id.clone() }).await?;
            for f in look["files"].as_array().into_iter().flatten() {
                println!("{}", text(f));
            }
            if look["by_host"] == true {
                println!("{}", daemon::only_the_host());
            }
            if look["behind"] != 0 {
                println!(
                    "{}",
                    t!(
                        "注意：{} 在這期間多了 {} 個提交，合併後的結果還沒整體測過。",
                        "note: {} has {} newer commits, so the merged result has not been tested as a whole.",
                        text(&look["into"]),
                        look["behind"]
                    )
                );
            }
            if yes(&t!("合併到 {}？", "Merge into {}?", text(&look["into"])))? {
                let v = daemon::call(&home, &Ask::Merge { work: id }).await?;
                println!("{}", if v["merged"].is_string() { t!("已合併：{}", "merged: {}", text(&v["merged"])) } else { text(&v["note"]) });
            }
        }
        Command::Pair => pair(&home).await?,
        Command::Join { code, relay } => {
            start(&home).await?;
            let ask = Ask::Join { code, name: String::new(), relay, remote: false };
            let join = daemon::call(&home, &ask);
            let confirm = async {
                let check = loop {
                    tokio::time::sleep(Duration::from_millis(500)).await;
                    let s = daemon::call(&home, &Ask::State).await?;
                    let p = &s["joining"]["phone"];
                    if p["busy"] == false {
                        println!("{}", t!("主機 {}，還能試 {} 次。{}", "Host {}, {} tries left. {}", text(&p["host"]), p["left"], text(&p["said"])));
                        let digits = tokio::task::spawn_blocking(|| line(&t!("Authenticator 上的 6 位數：", "The 6 digits on the authenticator: "))).await?;
                        daemon::call(&home, &Ask::PhoneDigits { digits: digits.unwrap_or_default() }).await?;
                    }
                    if let Some(c) = s["joining"]["check"].as_str() {
                        break c.to_string();
                    }
                };
                println!("{}", t!("核對碼 {}", "check number {}", check));
                // Reading the terminal must not hold up the rest.
                let same = tokio::task::spawn_blocking(|| {
                    yes(&t!("產生配對碼的那台電腦上，顯示的是同一個數字嗎？", "Does the computer that made the code show the same number?"))
                });
                let same = same.await?;
                daemon::call(&home, &Ask::JoinConfirm { yes: *same.as_ref().unwrap_or(&false) }).await?;
                same.map(drop)?;
                std::future::pending::<Result<Value>>().await
            };
            let v = tokio::select! {
                r = join => r?,
                r = confirm => r?,
            };
            println!("{}", t!("已加入 {}。打開頁面選這台電腦可以做什麼。", "joined {}. Open the page to choose what this machine may do.", text(&v["host"])));
        }
        Command::Devices => {
            for d in daemon::call(&home, &Ask::State).await?["devices"].as_array().into_iter().flatten() {
                let may = [("owner", "owner"), ("submit", "send"), ("work", "work")]
                    .iter()
                    .filter(|(k, _)| d[*k] == true)
                    .map(|(_, n)| *n)
                    .collect::<Vec<_>>()
                    .join(", ");
                println!("{} ({}) {}: {may}", text(&d["name"]), text(&d["os"]), text(&d["id"]).get(..10).unwrap_or(""));
            }
        }
        Command::Remove { name } => {
            let s = daemon::call(&home, &Ask::State).await?;
            let Some(d) = s["devices"].as_array().into_iter().flatten().find(|d| d["name"] == name.as_str()) else {
                bail!(t!("沒有叫「{}」的電腦", "there is no computer \"{}\"", name))
            };
            if yes(&t!("移除 {}？", "Remove {}?", name))? {
                daemon::call(&home, &Ask::RemoveDevice { id: text(&d["id"]) }).await?;
            }
        }
        Command::Approve => {
            let v = daemon::call(&home, &Ask::Approvals).await?;
            let waiting: Vec<proto::Approval> =
                v["approvals"].as_array().into_iter().flatten().filter(|a| a["approved"] == 0).filter_map(|a| serde_json::from_value(a.clone()).ok()).collect();
            if waiting.is_empty() {
                println!("{}", t!("沒有等核准的任務", "nothing is waiting for approval"));
            }
            for a in waiting {
                println!("\n{} / {}\n{}", a.project, a.name, serde_json::to_string_pretty(&a.task)?);
                let ok = yes(&t!("核准這個任務？", "Approve this task?"))?;
                daemon::call(&home, &if ok { Ask::Approve { key: a.key } } else { Ask::Unapprove { key: a.key } }).await?;
            }
        }
        Command::StopAll => drop(daemon::call(&home, &host(Request::StopAll)).await?),
        Command::Resume => drop(daemon::call(&home, &host(Request::Resume)).await?),
        Command::Audit { last } => {
            let Reply::Audit { entries } = serde_json::from_value(daemon::call(&home, &host(Request::Audit { last })).await?)? else {
                bail!("unexpected reply")
            };
            for e in entries {
                println!("{}", shown(&format!("{} {} {} {}", e.at, e.who, e.action, e.detail)));
            }
        }
    }
    Ok(())
}

/// An address that lets one browser page in.
async fn page(home: &Home) -> Result<String> {
    let ticket = text(&daemon::call(home, &Ask::Ticket).await?["ticket"]);
    Ok(Door::read(home)?.map(|d| d.url(&ticket)).unwrap_or_default())
}

/// Text from other machines, without the codes that would move a terminal's cursor
/// or change what is already on it.
fn shown(s: &str) -> String {
    s.chars().filter(|c| !c.is_control() || matches!(c, '\n' | '\t')).collect()
}

async fn start(home: &Home) -> Result<()> {
    if mcp::running(home).await {
        let v = daemon::call(home, &Ask::State).await;
        if v.is_ok_and(|v| v["version"] == proto::VERSION) {
            return Ok(());
        }
        // An older one is running: let this one take its place.
        stop(home).await?;
    }
    swap::start(home)?;
    for _ in 0..60 {
        tokio::time::sleep(Duration::from_millis(250)).await;
        if mcp::running(home).await {
            return Ok(());
        }
    }
    bail!(t!("masterbrain 沒有啟動成功，詳細資料在 {}", "masterbrain did not start; see {}", home.path("masterbrain.log").display()))
}

async fn stop(home: &Home) -> Result<()> {
    daemon::call(home, &Ask::Quit).await?;
    for _ in 0..60 {
        if !mcp::running(home).await {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    bail!(t!("masterbrain 沒有停下來", "masterbrain did not stop"))
}

async fn up(home: Home, on_trial: bool) -> Result<()> {
    #[cfg(feature = "drill")]
    if env!("MB_DRILL_BREAK") == "crash" {
        std::process::exit(3);
    }
    // Opened by someone just while a new version is being put in: that one starts by itself.
    let not_now = || !on_trial && swap::watched(&home);
    let running = if not_now() { None } else { Some(swap::running(&home)?) };
    if running.is_none() || not_now() {
        bail!(t!("正在換成新版，等一下再打開", "changing to a new version; open it again in a moment"));
    }
    if !on_trial {
        swap::check_place(&home)?;
    }
    if mcp::running(&home).await {
        // One from before there was a lock, such as the copy inside Claude, makes way.
        let v = daemon::call(&home, &Ask::State).await;
        ensure!(v.is_ok_and(|v| release::newer(proto::VERSION, &text(&v["version"]))), t!("masterbrain 已經在執行", "masterbrain is already running"));
        stop(&home).await?;
    }
    let daemon = Daemon::new(home.clone())?;
    let leave = std::sync::Arc::new(tokio::sync::Notify::new());
    let left = leave.clone();
    let (door, server) = daemon::serve(daemon.clone(), async move { left.notified().await }).await?;
    println!("{}", t!("頁面（只能打開一次）：{}", "Page (opens once): {}", door.url(&daemon.ticket())));
    let d = daemon.clone();
    tokio::spawn(async move {
        #[cfg(feature = "drill")]
        if env!("MB_DRILL_BREAK") == "mute" {
            return;
        }
        // Without a network at first, keep trying: laptops wake up before their Wi-Fi does.
        while let Err(e) = d.start().await {
            eprintln!("{e:#}");
            tokio::time::sleep(Duration::from_secs(10)).await;
        }
    });
    let undo = async {
        if update::prove(&home, &daemon).await {
            std::future::pending::<()>().await;
        }
    };
    let mut server = tokio::spawn(server);
    let next = tokio::select! {
        r = &mut server => return r?,
        _ = tokio::signal::ctrl_c() => None,
        plan = daemon.updates.clone().run(daemon.clone()) => Some(Some(plan)),
        () = undo => Some(None),
    };
    // Whoever opens the program from here on is told to wait. Only then does this let go.
    let guard = if next.is_some() { Some(swap::watching(&home)?) } else { None };
    // Pages that are open let go of this program, and the next one can have the port.
    leave.notify_one();
    if tokio::time::timeout(Duration::from_secs(3), &mut server).await.is_err() {
        server.abort();
    }
    daemon.stop().await;
    drop(running);
    match next {
        None => {}
        Some(None) => {
            let undone = swap::back(&home, swap::no_connection(), true);
            drop(guard);
            swap::start(&home)?;
            undone?;
        }
        Some(Some((version, connected, others))) => {
            let updates = daemon.updates.clone();
            // The old version stays behind to see whether the new one works.
            tokio::task::spawn_blocking(move || -> Result<()> {
                let again = match swap::forward(&home, &version, connected, others) {
                    Ok(()) => {
                        let watched = match swap::start_on_trial(&home) {
                            Ok(child) => swap::watch(&home, child, update::PROOF),
                            Err(e) => swap::back(&home, format!("{e:#}"), false).map(|()| true),
                        };
                        // Whatever went wrong there, something has to run. It puts the rest right.
                        watched.unwrap_or_else(|e| {
                            eprintln!("undoing the update: {e:#}");
                            true
                        })
                    }
                    Err(e) => {
                        updates.could_not(format!("{e:#}"));
                        true
                    }
                };
                drop(guard);
                if again {
                    swap::start(&home)?;
                }
                Ok(())
            })
            .await??;
        }
    }
    Ok(())
}

async fn update_all(home: &Home) -> Result<()> {
    let _ = daemon::call(home, &Ask::UpdateLook).await;
    let s = daemon::call(home, &Ask::State).await?;
    let u = &s["updates"];
    let (offer, version) = (&u["offer"], text(&u["offer"]["version"]));
    if !offer.is_object() {
        println!(
            "{}",
            if text(&u["look_error"]).is_empty() {
                t!("沒有新版，現在是 {}", "nothing new; this is {}", proto::VERSION)
            } else {
                text(&u["look_error"])
            }
        );
        return Ok(());
    }
    println!("{version}\n{}", shown(&text(&offer[if lang::chinese() { "zh" } else { "en" }])));
    if yes(&t!("所有電腦都更新到 {}？", "Bring every computer to {}?", version))? {
        daemon::call(home, &Ask::UpdateAll { version }).await?;
    }
    Ok(())
}

async fn overview(home: &Home) -> Result<proto::Overview> {
    match serde_json::from_value(daemon::call(home, &Ask::Host { request: Request::Overview }).await?)? {
        Reply::Overview(o) => Ok(*o),
        _ => bail!("unexpected reply"),
    }
}

/// Prints steps and output as they come, until the task is over.
async fn follow(home: &Home, id: &str) -> Result<()> {
    let mut shown: std::collections::HashMap<String, (String, u64)> = Default::default();
    loop {
        let o = overview(home).await?;
        let Some(w) = o.works.iter().find(|w| w.id == id) else { bail!("no such task") };
        let jobs: Vec<_> = w.jobs.iter().filter_map(|j| o.jobs.iter().find(|x| x.id == *j)).collect();
        for j in &jobs {
            let head = if j.state.active() {
                format!("{} @ {} [{}/{}] {}", j.name, j.machine_name, j.step_index, j.step_total, j.step)
            } else {
                format!("{}: {:?} {}{}", j.name, j.state, j.reason, j.error)
            };
            let entry = shown.entry(j.id.clone()).or_default();
            if entry.0 != head {
                println!("== {head}");
                for y in &j.why {
                    println!("   {y}");
                }
                entry.0 = head;
            }
            if j.state.active() || j.state.done() {
                let ask = Ask::Host { request: Request::Log { id: j.id.clone(), offset: entry.1 } };
                if let Ok(Reply::Log { text, next }) = serde_json::from_value(daemon::call(home, &ask).await?) {
                    print!("{text}");
                    entry.1 = next;
                }
            }
        }
        if jobs.iter().all(|j| j.state.done()) {
            if jobs.iter().any(|j| j.state != proto::State::Succeeded) {
                bail!(t!("沒有全部成功", "not everything succeeded"));
            }
            return Ok(());
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

async fn pair(home: &Home) -> Result<()> {
    let open = daemon::call(home, &Ask::PairOpen).await?;
    println!(
        "{}",
        t!(
            "在新電腦打開 masterbrain。同一個網路的話，它的頁面會自己列出這台，按「加入」就好（10 分鐘內有效，只能用一次）。",
            "Open masterbrain on the new machine. On the same network its page lists this one by itself; press Join there (works once, for 10 minutes)."
        )
    );
    if let Some(n) = open["number"].as_str() {
        println!("{}", t!("在別的網路就輸入這個數字：{}", "On another network, type this number: {}", n));
    }
    println!("{}\n\n{}\n", t!("或貼上這串配對碼：", "Or paste this code:"), text(&open["code"]));
    for _ in 0..600 {
        let v = daemon::call(home, &Ask::PairPending).await?;
        let p = &v["pending"][0];
        if p.is_object() {
            println!("{}", t!("{}（{}）想加入，核對碼 {}", "{} ({}) wants to join, check number {}", text(&p["name"]), text(&p["os"]), text(&p["check"])));
            let ok = yes(&t!("新電腦上顯示的是同一個數字嗎？", "Does the new machine show the same number?"))?;
            let owner = ok && yes(&t!("也讓它當指揮電腦（可以加電腦、核准任務）？", "Make it a control computer too (may add machines and approve tasks)?"))?;
            daemon::call(home, &Ask::PairAnswer { id: text(&p["id"]), yes: ok, owner, check: text(&p["check"]) }).await?;
            return Ok(());
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    bail!(t!("配對碼過期了", "the code has expired"))
}

/// Asks the person. Without a person at a terminal the answer is no.
fn yes(question: &str) -> Result<bool> {
    if !std::io::stdin().is_terminal() {
        bail!(t!("這一步要你本人在終端機裡回答", "this step has to be answered by a person at a terminal"));
    }
    Ok(matches!(line(&format!("{question} [y/N] "))?.to_lowercase().as_str(), "y" | "yes" | "是"))
}

fn line(question: &str) -> Result<String> {
    print!("{question}");
    std::io::stdout().flush()?;
    let mut line = String::new();
    std::io::stdin().read_line(&mut line)?;
    Ok(line.trim().to_string())
}

fn target_or_here(t: Option<String>) -> Result<String> {
    match t {
        Some(t) if t != "." => Ok(t),
        _ => Ok(std::env::current_dir()?.to_string_lossy().into_owned()),
    }
}

fn text(v: &Value) -> String {
    v.as_str().unwrap_or("").to_string()
}
