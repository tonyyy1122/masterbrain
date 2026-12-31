//! Changes to masterbrain's own settings that an AI may ask for.
//!
//! Each one is put to the person first, in the client's own window, and this
//! program writes what it says there. Without a clear yes nothing changes, and
//! where no window can be shown the page is the place for it.
//!
//! What could let someone else in, or decide in the person's place, is not here
//! at all: pairing and removing computers, who may approve, whether a computer
//! lets others set it up, passwords of VMs, the relay and new versions. Merging
//! is not here either. Neither is which folders a computer opens to the others, nor
//! where it puts files that they send, nor whether its screen can be opened from them.

use crate::config::Home;
use crate::daemon::Ask;
use crate::files::{Item, Listing, Measured, Moving, size};
use crate::mcp::{Client, NO_ANSWER, Said, answered, ask, entry, fits, overview, put_to_person, unseen, word};
use crate::project::{Project, check_name};
use crate::proto::*;
use crate::{redact, t};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::collections::{HashSet, VecDeque};

pub fn tools() -> Vec<Value> {
    let text = |d: &str| json!({ "type": "string", "description": d });
    let flag = |d: &str| json!({ "type": "boolean", "description": d });
    let percent = |d: &str, most: u32| json!({ "type": "integer", "minimum": 10, "maximum": most, "description": d });
    let mut stop = entry(
        "stop_everything",
        "Cancel all work on all computers and start nothing new, or let work start again. The user is asked first.",
        false,
        json!({ "stop": flag("true to stop everything, false to let work start again") }),
        json!(["stop"]),
    );
    stop["annotations"]["destructiveHint"] = json!(true);
    vec![
        entry(
            "set_machine",
            "Change what one of the user's computers may do, how much of it may be used, which disk work goes on, or have a missing build tool installed. Give only what is to change. The user is asked first. Another computer has to allow this on its own page.",
            false,
            json!({
                "machine": text("Its name from list_machines"),
                "build": flag("May build"),
                "test": flag("May test"),
                "vmtest": flag("May test in its test VMs"),
                "develop": flag("May have its Claude Code edit code"),
                "memory_percent": percent("Total memory in use, at most", 95),
                "cpu_percent": percent("Processor in use, at most", 100),
                "gpu_percent": { "type": "integer", "minimum": 0, "maximum": 100, "description": "Memory of its graphics card in use, at most, in percent. 0 keeps jobs off the card; otherwise at least 10" },
                "work_disk": text("A disk of that computer, as list_machines writes it"),
                "install": { "type": "string", "enum": crate::install::known().iter().map(|k| k.name.clone()).collect::<Vec<_>>(), "description": "A build tool that is missing there" },
            }),
            json!(["machine"]),
        ),
        entry(
            "add_project",
            "Add a folder of code on this computer, so that it can be built and tested on the others, or change the settings of one that was added. The user is shown the settings and asked first.",
            false,
            json!({
                "path": text("The full path of the folder"),
                "settings": text("The whole new content of its masterbrain.toml. Leave out to use the file that is there, or a proposal for a .NET project"),
            }),
            json!(["path"]),
        ),
        entry(
            "remove_project",
            "Take a project off masterbrain's list on this computer. Its folder and files stay. The user is asked first.",
            false,
            json!({ "project": text("Project name from list_machines") }),
            json!(["project"]),
        ),
        entry(
            "set_this_computer",
            "Change masterbrain's own settings on this computer. Give only what is to change. The user is asked first.",
            false,
            json!({
                "language": { "type": "string", "enum": ["zh", "en"], "description": "Language of masterbrain" },
                "start_at_sign_in": flag("Start masterbrain when the user signs in"),
                "take_updates": flag("Change to a new version once the user agrees to it on a control computer"),
                "notices": flag("Show a notice of the system's when work sent from here is done or failed"),
            }),
            json!([]),
        ),
        stop,
        entry(
            "ask_again",
            "Put a task that waits for approval to the user once more. Only when the user says that they want to approve it here.",
            false,
            json!({ "id": text("Task id") }),
            json!(["id"]),
        ),
        entry("retry", "Run the jobs of a task that failed or were interrupted again, on the same code.", false, json!({ "id": text("Task id") }), json!(["id"])),
        entry(
            "logs",
            "What a task's job wrote, when the errors in status are not enough: its last lines, or with errors_only those from the whole log that tell of something wrong. Without a job, the one that failed, or else the latest.",
            true,
            json!({
                "id": text("Task id"),
                "job": text("Name of the job from status"),
                "lines": { "type": "integer", "minimum": 1, "maximum": 400, "description": "How many, 100 if left out" },
                "errors_only": flag("true for errors and failed tests from the whole log, the first ones first, without warnings and tests that passed"),
            }),
            json!(["id"]),
        ),
        entry(
            "list_files",
            "What is in a folder of one of the user's computers. On another computer only the folders that the user has opened to the others there. Without a path, where to start.",
            true,
            json!({ "machine": text("Its name from list_machines"), "path": text("The full path of the folder, as that computer writes it") }),
            json!(["machine"]),
        ),
        entry(
            "send_files",
            "Copy a file or folder from one of the user's computers straight to another. It goes into the folder that the user chose for this there, never replaces anything, and is not opened or run. The user is shown what goes where and asked first. Returns an id for transfers.",
            false,
            json!({
                "path": text("The full path of the file or folder, as the computer that has it writes it"),
                "to": text("The computer it goes to, by its name from list_machines"),
                "from": text("The computer that has it. Leave out for this one"),
                "database_backups": flag("true only when the user has said that database backups (.bak, .bacpac, .dump) are to go as well. They have to be on this computer. The user is shown the name of each and asked, every time. Passwords and keys still stay behind"),
            }),
            json!(["path", "to"]),
        ),
        entry(
            "transfers",
            "How far files that were sent between computers are, and where they were put.",
            true,
            json!({ "wait_seconds": { "type": "integer", "minimum": 0, "maximum": 45, "description": "Wait up to this long for those that are under way to end" } }),
            json!([]),
        ),
        entry(
            "transfer_control",
            "Stop files that are being sent, or go on with some that stopped or failed, which the user is asked about first. What has arrived is not sent again.",
            false,
            json!({ "id": text("Id from send_files or transfers"), "stop": flag("true to stop, false to go on") }),
            json!(["id", "stop"]),
        ),
    ]
}

pub async fn tool(home: &Home, client: &Client, name: &str, args: &Value) -> Result<String> {
    let text = |k: &str| args[k].as_str().unwrap_or("").to_string();
    let need = |k: &str| -> Result<String> {
        let v = text(k);
        ensure!(!v.is_empty(), "missing {k}");
        Ok(v)
    };
    match name {
        "set_machine" => set_machine(home, client, args).await,
        "add_project" => add_project(home, client, &need("path")?, &text("settings")).await,
        "remove_project" => remove_project(home, client, &need("project")?).await,
        "set_this_computer" => set_this_computer(home, client, args).await,
        "stop_everything" => stop_everything(home, client, args["stop"].as_bool().context("missing stop")?).await,
        "ask_again" => {
            let o = overview(home).await?;
            let id = need("id")?;
            let w = o.works.iter().find(|w| w.id == id).with_context(|| format!("no task {id}"))?;
            let waits = o.jobs.iter().any(|j| w.jobs.contains(&j.id) && j.state == State::NeedsApproval);
            ensure!(waits, "nothing in task {id} waits for approval");
            Ok(answered(&put_to_person(home, client, &json!({ "jobs": w.jobs })).await))
        }
        "retry" => {
            ask(home, &Ask::Host { request: Request::Retry { id: need("id")? } }).await?;
            Ok("Sent again. Use status to follow it.".into())
        }
        "logs" => logs(home, &need("id")?, &text("job"), args["lines"].as_u64().unwrap_or(100).clamp(1, 400) as usize, args["errors_only"] == true).await,
        "list_files" => list_files(home, &need("machine")?, &text("path")).await,
        "send_files" => send_files(home, client, &text("from"), &need("to")?, &need("path")?, args["database_backups"] == true).await,
        "transfers" => transfers(home, args["wait_seconds"].as_u64().unwrap_or(0).min(45)).await,
        "transfer_control" => {
            let (id, stop) = (need("id")?, args["stop"].as_bool().context("missing stop")?);
            if stop {
                ask(home, &Ask::FilesStop { id }).await?;
                return Ok("It is stopped. What has arrived is kept for a week.".into());
            }
            go_on(home, client, &id).await
        }
        n => bail!("unknown tool {n}"),
    }
}

/// Only what comes after this may change anything.
async fn agreed(client: &Client, lines: &[String]) -> Result<()> {
    let text = lines.join("\n");
    ensure!(fits(&text), "This is too long to be shown to the user here, so nothing was changed. Ask them to make the change on the masterbrain page.");
    match client.put(&text).await {
        Said::Yes => Ok(()),
        Said::No => bail!("The user was asked and did not agree, so nothing was changed. Do not ask again unless they want you to."),
        Said::NoAnswer => bail!("{NO_ANSWER} Nothing was changed. Tell them what you wanted to change, and ask again when they are back."),
        Said::NotAsked => bail!("The user cannot be asked in this program, so nothing was changed. Ask them to make the change on the masterbrain page."),
    }
}

fn change(what: &str, now: Option<String>, new: &str) -> String {
    match now {
        Some(now) => format!("{what}: {now} → {new}"),
        None => format!("{what}: → {new}"),
    }
}

fn allowed(on: bool) -> String {
    if on { t!("可以", "yes") } else { t!("不可以", "no") }
}

/// All that a set of changes says. It is taken apart field by field, so that a new
/// field cannot be forgotten here.
fn set_text(set: &Set, now: Option<&Resources>) -> Result<Vec<String>> {
    let Set { build, test, vmtest, develop, memory_percent, cpu_percent, gpu_percent, work_disk, install } = set;
    let grants = now.map(|r| &r.grants);
    let mut out = vec![];
    for (what, new, old) in [
        (t!("編譯", "Builds"), build, grants.map(|g| g.build)),
        (t!("測試", "Tests"), test, grants.map(|g| g.test)),
        (t!("在虛擬機裡測試", "Tests in a VM"), vmtest, grants.map(|g| g.vmtest)),
        (t!("用它的 Claude Code 改程式碼", "Editing code with its Claude Code"), develop, grants.map(|g| g.develop)),
    ] {
        if let Some(new) = new {
            out.push(change(&what, old.map(allowed), &allowed(*new)));
        }
    }
    for (what, new, old) in [
        (t!("總記憶體最多用到", "Total memory in use, at most"), memory_percent, grants.map(|g| g.memory_percent)),
        (t!("處理器最多用到", "Processor in use, at most"), cpu_percent, grants.map(|g| g.cpu_percent)),
        (t!("顯示記憶體最多用到（0% 是不給用）", "Graphics memory in use, at most (0% keeps jobs off the card)"), gpu_percent, grants.map(|g| g.gpu_percent)),
    ] {
        if let Some(new) = new {
            out.push(change(&what, old.map(|p| format!("{p}%")), &format!("{new}%")));
        }
    }
    if let Some(disk) = work_disk {
        let old = now.and_then(|r| r.disks.iter().find(|d| d.work)).map(|d| word(&d.path));
        out.push(change(&t!("工作放哪顆硬碟", "Disk that work goes on"), old, &word(disk)));
    }
    if let Some(name) = install {
        // What it is called and which terms it has comes from this program, not from the other computer.
        let kit = crate::install::known().into_iter().find(|k| k.name == *name).with_context(|| format!("no tool \"{name}\" to install"))?;
        out.push(t!("安裝 {}。安裝就代表你同意它的授權條款：{}", "Install {}. Installing means that you agree to its terms: {}", kit.title, kit.terms));
        if kit.asks {
            out.push(t!("Windows 會在那台的畫面上再問一次", "Windows asks once more on that computer's screen"));
        }
    }
    Ok(out)
}

/// The id of a computer, and whether it may approve. The name is looked up in the
/// signed list and not in what the host says.
fn find(s: &Value, name: &str) -> Result<(String, bool)> {
    let mut found = s["devices"].as_array().into_iter().flatten().filter(|d| d["name"] == name);
    if let Some(d) = found.next() {
        ensure!(found.next().is_none(), "more than one computer is called \"{name}\"; the user can tell them apart on the masterbrain page");
        return Ok((d["id"].as_str().context("no id")?.into(), d["owner"] == true));
    }
    // Any but a control computer knows only itself.
    ensure!(s["name"] == name && s["me"].is_string(), "no computer called \"{name}\" can be reached from here. Only a control computer can reach the others.");
    Ok((s["me"].as_str().unwrap_or_default().into(), false))
}

async fn set_machine(home: &Home, client: &Client, args: &Value) -> Result<String> {
    let mut rest = args.as_object().cloned().unwrap_or_default();
    let name = rest.remove("machine").and_then(|n| n.as_str().map(str::to_string)).context("missing machine")?;
    let set: Set = serde_json::from_value(Value::Object(rest))?;
    ensure!(set != Set::default(), "nothing to change was given");
    set.check()?;
    let s = ask(home, &Ask::State).await?;
    let (id, owner) = find(&s, &name)?;
    let here = s["me"] == id.as_str();
    let o: Option<Overview> = serde_json::from_value(s["overview"].clone()).ok();
    let now = o.as_ref().and_then(|o| o.machines.iter().find(|m| m.id == id)).map(|m| &m.resources);
    ensure!(
        here || now.is_some_and(|r| r.remote.on),
        "{name} does not let itself be set up from here. The user has to tick “A control computer may set this one up” on its own masterbrain page first."
    );
    ensure!(set.gpu_percent.is_none() || now.is_some_and(|r| !r.gpus.is_empty()), "no graphics card from NVIDIA was found on {name}, or its masterbrain is older than 0.8");
    let mut lines = vec![t!("masterbrain 要改「{}」的設定：", "masterbrain is to change the settings of {}:", word(&name))];
    lines.extend(set_text(&set, now)?);
    if owner && [set.build, set.test, set.develop].contains(&Some(true)) {
        lines.push(t!(
            "這台能核准任務。在它上面跑的程式若有壞東西，就能拿到你的核准權。能讓別台做，就別打開。",
            "This computer can approve tasks. A bad program that runs on it could approve things as you. Leave this off if another computer can do it."
        ));
    }
    agreed(client, &lines).await?;
    ask(home, &Ask::SetMachine { id, set }).await?;
    Ok(if here { "The user agreed. It is changed.".into() } else { format!("The user agreed. It is on its way to {name}; list_machines shows when it has taken effect.") })
}

/// The lines of a file, so that none of them can pass for a line of the question.
fn quoted(text: &str) -> Vec<String> {
    text.lines().map(|l| format!("| {}", l.chars().map(|c| if unseen(c) && c != '\t' { char::REPLACEMENT_CHARACTER } else { c }).collect::<String>())).collect()
}

async fn add_project(home: &Home, client: &Client, path: &str, settings: &str) -> Result<String> {
    let path = path.trim().trim_matches('"').to_string();
    let look = ask(home, &Ask::ProjectLook { path: path.clone() }).await?;
    let (there, found) = (look["exists"] == true, look["text"].as_str().unwrap_or_default());
    let text = if settings.is_empty() { found } else { settings }.to_string();
    let p: Project = toml::from_str(&text).context("masterbrain.toml")?;
    check_name(&p.project)?;
    let s = ask(home, &Ask::State).await?;
    let mut lines = vec![t!("masterbrain 要加入專案，或改它的設定：", "masterbrain is to add a project, or change its settings:"), word(&p.project), word(&path)];
    if let Some(old) = s["projects"][p.project.as_str()].as_str().filter(|o| *o != path) {
        lines.push(t!("同名的專案現在是 {}，會換成這個", "The project of that name is {} now, and this takes its place", word(old)));
    }
    lines.push(match (there, text == found) {
        (true, true) => t!("用資料夾裡現有的 masterbrain.toml：", "With the masterbrain.toml that is in the folder:"),
        (true, false) => t!("資料夾裡的 masterbrain.toml 會整個換成：", "The masterbrain.toml in the folder is replaced by:"),
        _ => t!("會在資料夾裡放一個 masterbrain.toml：", "A masterbrain.toml is put into the folder:"),
    });
    lines.extend(quoted(&text));
    lines.push(t!(
        "同意後，Claude 就能把這個資料夾的程式送到你的其他電腦。新的任務還是會先等你核准。",
        "After this, Claude can send the code in this folder to your other computers. New tasks still wait for your approval."
    ));
    agreed(client, &lines).await?;
    // What was shown is what goes in, and nothing that came in meanwhile is lost.
    let again = ask(home, &Ask::ProjectLook { path: path.clone() }).await?;
    ensure!(again == look, "the settings in the folder changed while the user was asked, so nothing was added; try again");
    let v = ask(home, &Ask::ProjectAdd { path, text }).await?;
    Ok(format!("The user agreed. The project is \"{}\".", v["project"].as_str().unwrap_or_default()))
}

async fn remove_project(home: &Home, client: &Client, name: &str) -> Result<String> {
    let s = ask(home, &Ask::State).await?;
    let path = s["projects"][name].as_str().with_context(|| format!("no project \"{name}\" on this computer"))?;
    let lines = [
        t!("masterbrain 要把這個專案從清單拿掉：", "masterbrain is to take this project off its list:"),
        word(name),
        word(path),
        t!("資料夾和裡面的檔案不會動。", "The folder and its files stay as they are."),
    ];
    agreed(client, &lines).await?;
    ask(home, &Ask::ProjectRemove { name: name.into() }).await?;
    Ok("The user agreed. It is off the list.".into())
}

async fn set_this_computer(home: &Home, client: &Client, args: &Value) -> Result<String> {
    let (lang, start, updates) = (args["language"].as_str(), args["start_at_sign_in"].as_bool(), args["take_updates"].as_bool());
    let notify = args["notices"].as_bool();
    ensure!(lang.is_none_or(|l| l == "zh" || l == "en"), "language is zh or en");
    ensure!(lang.is_some() || start.is_some() || updates.is_some() || notify.is_some(), "nothing to change was given");
    let s = ask(home, &Ask::State).await?;
    let on = |on: bool| if on { t!("開", "on") } else { t!("關", "off") };
    let mut lines = vec![t!("masterbrain 要改這台電腦的設定：", "masterbrain is to change its settings on this computer:")];
    if let Some(l) = lang {
        let name = |zh: bool| if zh { "中文" } else { "English" };
        lines.push(change(&t!("語言", "Language"), Some(name(s["chinese"] == true).into()), name(l == "zh")));
    }
    if let Some(b) = start {
        lines.push(change(&t!("開機登入後自動執行", "Start when you sign in to this computer"), Some(on(s["autostart"] == true)), &on(b)));
    }
    if let Some(b) = updates {
        let what = t!("在指揮電腦上同意新版後，讓這台自動換", "Change to a new version here once you agree to it on a control computer");
        lines.push(change(&what, Some(on(s["updates"]["on"] == true)), &on(b)));
    }
    if let Some(b) = notify {
        lines.push(change(&t!("工作做完或失敗時通知", "Show a notice when work is done or failed"), Some(on(s["notify"] == true)), &on(b)));
    }
    agreed(client, &lines).await?;
    if lang.is_some() || updates.is_some() || notify.is_some() {
        let lang = lang.map(str::to_string);
        ask(home, &Ask::Settings { lang, relay: None, keep_awake: None, awake_on_power: None, work_dir: None, updates, remote: None, notify }).await?;
    }
    if let Some(on) = start {
        ask(home, &Ask::Autostart { on }).await?;
    }
    Ok("The user agreed. It is changed.".into())
}

async fn list_files(home: &Home, machine: &str, path: &str) -> Result<String> {
    let s = ask(home, &Ask::State).await?;
    let (id, _) = find(&s, machine)?;
    let l: Listing = serde_json::from_value(ask(home, &Ask::FilesLook { machine: id, path: path.into() }).await?)?;
    if l.items.is_empty() {
        return Ok(if path.is_empty() { format!("{machine} has not opened any folder to the others. The user can do that on its own page, under Files.") } else { "It is empty.".into() });
    }
    let line = |i: &Item| if path.is_empty() { word(&i.path) } else { format!("{}{}", word(&i.name), if i.dir { " (folder)".into() } else { format!("  {}", size(i.size)) }) };
    let mut out: Vec<String> = l.items.iter().take(300).map(line).collect();
    if l.more || l.items.len() > 300 {
        out.push("... and more".into());
    }
    Ok(out.join("\n"))
}

async fn send_files(home: &Home, client: &Client, from: &str, to: &str, path: &str, backups: bool) -> Result<String> {
    let s = ask(home, &Ask::State).await?;
    let from = if from.is_empty() { s["name"].as_str().unwrap_or_default() } else { from };
    let ((a, _), (b, _)) = (find(&s, from)?, find(&s, to)?);
    ensure!(
        !backups || s["me"] == a,
        "Database backups are only sent from the computer that the user is at. They can send them on the masterbrain page, under Files, on the computer that has them."
    );
    let path = path.trim().trim_matches('"').to_string();
    let m: Measured = serde_json::from_value(ask(home, &Ask::FilesWeigh { from: a.clone(), to: b.clone(), path, anyway: false, backups }).await?)?;
    let some = |l: &[String], most: usize, all: usize| {
        let mut out = quoted(&l.iter().take(most).map(|n| word(n)).collect::<Vec<_>>().join("\n"));
        if all > most.min(l.len()) {
            out.push(t!("| ……共 {} 個", "| ... {} in all", all));
        }
        out
    };
    ensure!(
        m.count > 0,
        "All of it looks like keys, passwords or database copies, so nothing is sent from here. The user can send it on the masterbrain page, under Files, on the computer that has it.{}",
        if backups { "" } else { " If the user has said that database backups on this computer are to go, call again with database_backups: they are then shown the name of each and asked." }
    );
    let mut lines = vec![
        t!("masterbrain 要把檔案傳到另一台電腦：", "masterbrain is to send files to another computer:"),
        t!("從 {}：{}", "From {}: {}", word(from), word(&m.path)),
        t!("到 {} 的收件資料夾，名稱是 {}", "To the folder for this on {}, as {}", word(to), word(&m.name)),
        t!("{} 個檔案，共 {}", "{} files, {}", m.count, size(m.bytes)),
    ];
    if !m.single {
        lines.extend(some(&m.some, 5, m.count as usize));
    }
    if !m.backups.is_empty() {
        // Every one of them. With more than a window shows, nobody is asked and nothing goes.
        lines.push(t!("這些是資料庫備份，也會一起傳，裡面可能有客戶資料：", "These are database backups and go too. They may hold data about customers:"));
        lines.extend(some(&m.backups, usize::MAX, m.backups.len()));
    }
    if !m.held.is_empty() {
        lines.push(t!("這些不會傳，因為看起來像密碼、金鑰或資料庫備份：", "These stay behind, because they look like passwords, keys or database copies:"));
        lines.extend(some(&m.held, 5, m.held.len()));
    }
    if !m.left.is_empty() {
        lines.push(t!("另外有 {} 個讀不到或檔名不能用的不會傳", "{} more stay behind, because they cannot be read or their names cannot be used", m.left.len()));
    }
    lines.push(t!("不會蓋掉那邊的檔案，也不會打開或執行。", "Nothing there is replaced, and nothing is opened or run."));
    agreed(client, &lines).await?;
    let v = ask(home, &Ask::FilesSend { from: a, to: b, path: m.path, anyway: false, backups, seen: m.seen }).await?;
    let mut out = format!("The user agreed. Transfer {} has started: {} files, {}. Use transfers to follow it.", v["id"].as_str().unwrap_or_default(), m.count, size(m.bytes));
    if !m.held.is_empty() {
        out += &format!("\nStayed behind, as they look like secrets or database copies: {}", m.held.iter().take(20).map(|h| word(h)).collect::<Vec<_>>().join(", "));
    }
    if !m.left.is_empty() {
        out += &format!("\nStayed behind, as they cannot be read or carried: {}", m.left.iter().take(20).map(|h| word(h)).collect::<Vec<_>>().join(", "));
    }
    Ok(out)
}

/// A computer's name, by its id.
fn name_in(s: &Value, id: &str) -> String {
    let mut all = s["devices"].as_array().into_iter().flatten().chain(s["overview"]["machines"].as_array().into_iter().flatten());
    all.find(|d| d["id"] == id).and_then(|d| d["name"].as_str()).unwrap_or("?").to_string()
}

async fn go_on(home: &Home, client: &Client, id: &str) -> Result<String> {
    let s = ask(home, &Ask::State).await?;
    let all: Vec<Moving> = serde_json::from_value(ask(home, &Ask::Files).await?)?;
    let m = all.iter().find(|m| m.id == id).with_context(|| format!("no transfer {id}"))?;
    ensure!(m.over() && m.state != "done", "it is {}", m.state);
    let lines = [
        t!("masterbrain 要接著傳這些檔案：", "masterbrain is to go on sending these files:"),
        word(&m.name),
        t!("從 {} 到 {}", "From {} to {}", word(&name_in(&s, &m.from)), word(&name_in(&s, &m.to))),
        t!("{} 個檔案，共 {}，已傳 {}", "{} files, {}, of which {} are there", m.count, size(m.bytes), size(m.done)),
    ];
    agreed(client, &lines).await?;
    ask(home, &Ask::FilesAgain { id: id.into() }).await?;
    Ok("The user agreed. It goes on. Use transfers to follow it.".into())
}

async fn transfers(home: &Home, wait: u64) -> Result<String> {
    let s = ask(home, &Ask::State).await?;
    let name = |id: &str| name_in(&s, id);
    let start = std::time::Instant::now();
    let all: Vec<Moving> = loop {
        let all: Vec<Moving> = serde_json::from_value(ask(home, &Ask::Files).await?)?;
        if start.elapsed().as_secs() >= wait || all.iter().all(Moving::over) {
            break all;
        }
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    };
    let line = |m: &Moving| {
        let mut out = format!("{} [{}] {} from {} to {}: {} of {}", m.id, m.state, word(&m.name), name(&m.from), name(&m.to), size(m.done), size(m.bytes));
        if !m.place.is_empty() {
            out += &format!("\n  put in {}", word(&m.place));
        }
        if !m.error.is_empty() {
            out += &format!("\n  {}", word(&m.error));
        }
        out
    };
    let out: Vec<String> = all.iter().take(15).map(line).collect();
    Ok(if out.is_empty() { "Nothing has been sent.".into() } else { out.join("\n") })
}

async fn stop_everything(home: &Home, client: &Client, stop: bool) -> Result<String> {
    let o = overview(home).await?;
    ensure!(o.owner, "only a control computer may do this");
    ensure!(o.stopped != stop, "{}", if stop { "everything is stopped already" } else { "nothing is stopped" });
    let going = o.jobs.iter().filter(|j| !j.state.done()).count();
    let line = if stop {
        t!("masterbrain 要停止所有電腦上的工作，也不再開始新的。會取消 {} 個工作。", "masterbrain is to stop all work on all computers and start nothing new. This cancels {} jobs.", going)
    } else {
        t!("masterbrain 要讓所有電腦重新開始接工作。", "masterbrain is to let all computers take work again.")
    };
    agreed(client, &[line]).await?;
    ask(home, &Ask::Host { request: if stop { Request::StopAll } else { Request::Resume } }).await?;
    Ok(if stop { "The user agreed. Everything is stopped." } else { "The user agreed. Work can start again." }.into())
}

/// The part of a log that is shown: its last lines, or the first that tell of something wrong.
struct Part {
    most: usize,
    errors: bool,
    lines: VecDeque<String>,
    /// Errors that no longer fit.
    more: usize,
    seen: HashSet<String>,
    /// So many lines still belong to the test that failed: what it says about why.
    about: usize,
}

impl Part {
    fn new(most: usize, errors: bool) -> Part {
        Part { most, errors, lines: VecDeque::new(), more: 0, seen: HashSet::new(), about: 0 }
    }

    fn take(&mut self, line: &str) {
        let line = line.trim_end();
        if !self.errors {
            self.lines.push_back(line.into());
            if self.lines.len() > self.most {
                self.lines.pop_front();
            }
            return;
        }
        let about = self.about > 0;
        self.about = if redact::failed_test(line) { 3 } else { self.about.saturating_sub(1) };
        // MSBuild prints each error twice.
        if !(about || (redact::wrong(line) && self.seen.insert(line.trim().into()))) {
            return;
        }
        if self.lines.len() < self.most {
            self.lines.push_back(line.into());
        } else {
            self.more += 1;
        }
    }
}

async fn logs(home: &Home, id: &str, job: &str, lines: usize, errors: bool) -> Result<String> {
    let o = overview(home).await?;
    let w = o.works.iter().find(|w| w.id == id).with_context(|| format!("no task {id}"))?;
    let jobs: Vec<&Job> = w.jobs.iter().filter_map(|i| o.jobs.iter().find(|j| j.id == *i)).collect();
    let picked = if job.is_empty() {
        // The latest that has begun, as those after it have nothing to say yet.
        jobs.iter().find(|j| j.state == State::Failed).or_else(|| jobs.iter().rev().find(|j| j.state.active() || j.state.done())).or(jobs.first())
    } else {
        jobs.iter().find(|j| j.name == job)
    };
    let j = picked.with_context(|| format!("no such job in task {id}"))?;
    let (mut offset, mut rest, mut part) = (0, String::new(), Part::new(lines, errors));
    loop {
        let v = ask(home, &Ask::Host { request: Request::Log { id: j.id.clone(), offset } }).await?;
        let Reply::Log { text, next } = serde_json::from_value(v)? else { bail!("unexpected reply") };
        if text.is_empty() {
            break;
        }
        offset = next;
        rest += &text;
        // A line may go on in the next part.
        if let Some(at) = rest.rfind('\n') {
            let open = rest.split_off(at + 1);
            rest.lines().for_each(|l| part.take(l));
            rest = open;
        }
    }
    if !rest.trim().is_empty() {
        part.take(&rest);
    }
    let cut = |l: &String| if l.chars().count() > 500 { l.chars().take(500).chain(['…']).collect() } else { l.clone() };
    let (shown, n) = (part.lines.iter().map(cut).collect::<Vec<_>>().join("\n"), part.lines.len());
    Ok(match (n, errors) {
        (0, _) if offset == 0 => format!("{} has written nothing", j.name),
        (0, _) => format!("{}: no line tells of an error. Leave out errors_only to see the last lines.", j.name),
        (_, true) => format!("{}, {n} lines about errors{}:\n{shown}", j.name, if part.more > 0 { format!(", and {} more", part.more) } else { String::new() }),
        (_, false) => format!("{}, last {n} lines:\n{shown}", j.name),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_change_to_a_machine_is_shown() {
        let set = json!({
            "build": true, "test": false, "vmtest": true, "develop": false, "memory_percent": 61, "cpu_percent": 73, "gpu_percent": 83, "work_disk": "disk a\nb", "install": "msbuild",
        });
        let set: Set = serde_json::from_value(set).unwrap();
        let mut now = Resources { disks: vec![DiskInfo { path: "disk-old".into(), work: true, ..Default::default() }], ..Default::default() };
        (now.grants.test, now.grants.memory_percent, now.grants.cpu_percent, now.grants.gpu_percent) = (true, 42, 43, 44);
        let lines = set_text(&set, Some(&now)).unwrap();
        let (yes, no) = (allowed(true), allowed(false));
        let found = |part: &str| assert!(lines.iter().any(|l| l.contains(part)), "{part} is missing in {lines:#?}");
        for part in ["42% → 61%", "43% → 73%", "44% → 83%", "disk-old → \"disk a\\nb\"", "Visual Studio Build Tools", "https://visualstudio.microsoft.com/license-terms/"] {
            found(part);
        }
        assert_eq!(lines.iter().filter(|l| l.ends_with(&format!("{no} → {yes}"))).count(), 2, "{lines:#?}");
        found(&format!("{yes} → {no}"));
        assert!(lines.iter().all(|l| !l.contains('\n')));
        assert!(set_text(&Set { install: Some("something else".into()), ..Default::default() }, None).is_err());
    }

    #[test]
    fn a_log_is_shown_from_its_end_or_by_its_errors() {
        let part = |most, errors, log: &str| {
            let mut p = Part::new(most, errors);
            log.lines().for_each(|l| p.take(l));
            (p.lines.into_iter().collect::<Vec<_>>(), p.more)
        };
        let error = "A.cs(1,2): error CS0246: x [P.csproj]";
        let log = format!("{error}\nP.csproj : warning NU1900: an error occurred\n  Passed Error_a [1 ms]\n{error}\n  Failed B [2 ms]\n  Error Message:\n   Expected 3\n   but was 4\n  Stack Trace:\nfatal: y\nend\n");
        assert_eq!(part(2, false, &log), (vec!["fatal: y".into(), "end".into()], 0));
        let all = [error, "  Failed B [2 ms]", "  Error Message:", "   Expected 3", "   but was 4", "fatal: y"];
        assert_eq!(part(100, true, &log), (all.map(String::from).to_vec(), 0));
        assert_eq!(part(2, true, &log), (all[..2].iter().map(|l| l.to_string()).collect(), 4));
        assert_eq!(part(9, true, "fine\n"), (vec![], 0));
    }

    #[test]
    fn a_file_cannot_pass_for_the_question() {
        let turned = char::from_u32(0x202e).unwrap();
        let lines = quoted(&format!("a = 1\r\nmasterbrain is to do nothing\n\u{1b}[2Jb{turned}c"));
        assert!(lines.len() == 3 && lines.iter().all(|l| l.starts_with("| ")), "{lines:?}");
        assert!(!lines.concat().contains(['\u{1b}', turned, '\r']), "{lines:?}");
    }

    #[test]
    fn a_computer_is_found_by_its_name_in_the_signed_list() {
        let devices = json!([{ "id": "1", "name": "a", "owner": true }, { "id": "2", "name": "b" }, { "id": "3", "name": "c" }, { "id": "4", "name": "c" }]);
        let s = json!({ "name": "a", "me": "1", "devices": devices });
        assert_eq!(find(&s, "a").unwrap(), ("1".into(), true));
        assert_eq!(find(&s, "b").unwrap(), ("2".into(), false));
        assert!(find(&s, "c").is_err() && find(&s, "d").is_err());
        let s = json!({ "name": "a", "me": "1" });
        assert!(find(&s, "a").is_ok() && find(&s, "b").is_err());
    }
}
