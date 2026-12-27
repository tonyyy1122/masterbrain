//! Tells the person at this computer when work that was sent from here is over, with the
//! system's own notices. The page does not have to be open for it.

use crate::config::Home;
use crate::net::Link;
use crate::proto::{Job, Overview, Reply, Request, State};
use crate::t;
use anyhow::{Result, ensure};
use std::collections::HashSet;
use std::time::Duration;

/// Whoever waits for less than this is still looking at it.
const LONG: u64 = 60;

#[derive(Debug, PartialEq)]
pub struct News {
    title: String,
    text: String,
}

/// Remembers what was going on. What ended while masterbrain was off is not told later.
#[derive(Default)]
pub struct Watch {
    going: HashSet<String>,
}

impl Watch {
    fn look(&mut self, o: &Overview, me: &str) -> Vec<News> {
        let mut news = vec![];
        for w in o.works.iter().filter(|w| w.submitter == me) {
            let jobs: Vec<&Job> = w.jobs.iter().filter_map(|id| o.jobs.iter().find(|j| j.id == *id)).collect();
            let bad = jobs.iter().find(|j| matches!(j.state, State::Failed | State::Interrupted));
            // A VM that was left on for the person belongs to a test that is over.
            let over = bad.is_some() || jobs.iter().all(|j| j.state.done() || j.state == State::Kept);
            if !over {
                self.going.insert(w.id.clone());
                continue;
            }
            // What the person stopped is no news to them.
            if !self.going.remove(&w.id) || (bad.is_none() && jobs.iter().any(|j| j.state == State::Cancelled)) {
                continue;
            }
            let title = plain(&w.title, 80);
            if let Some(j) = bad {
                news.push(News { title: t!("{} 沒有完成", "{} did not finish", title), text: plain(&format!("{}: {}", j.name, j.error), 200) });
                continue;
            }
            let start = jobs.iter().map(|j| j.started).filter(|s| *s > 0).min().unwrap_or(0);
            let took = jobs.iter().map(|j| j.finished).max().unwrap_or(0).saturating_sub(start);
            if took >= LONG {
                let on = jobs.last().map(|j| plain(&j.machine_name, 40)).unwrap_or_default();
                news.push(News { title: t!("{} 做完了", "{} is done", title), text: t!("在 {} 上，用了{}", "On {}, in {}", on, long(took)) });
            }
        }
        news
    }
}

fn long(seconds: u64) -> String {
    let (h, m) = (seconds / 3600, seconds / 60 % 60);
    if h > 0 { t!(" {} 小時 {} 分鐘", "{} h {} min", h, m) } else { t!(" {} 分鐘", "{} min", m) }
}

/// Names and errors come from other machines.
fn plain(s: &str, most: usize) -> String {
    s.chars().map(|c| if c.is_control() { ' ' } else { c }).take(most).collect()
}

pub async fn run(home: Home, link: Link, me: String) {
    let mut watch = Watch::default();
    loop {
        tokio::time::sleep(Duration::from_secs(if watch.going.is_empty() { 20 } else { 5 })).await;
        if !home.load().is_ok_and(|c| c.notify) {
            watch = Watch::default();
            continue;
        }
        let Ok(Ok(Reply::Overview(o))) = tokio::time::timeout(Duration::from_secs(10), link.call(&Request::Overview)).await else { continue };
        for n in watch.look(&o, &me) {
            let home = home.clone();
            match tokio::task::spawn_blocking(move || show(&home, &n)).await {
                Ok(Err(e)) => eprintln!("notice: {e:#}"),
                _ => continue,
            }
        }
    }
}

/// Windows shows notices only for programs that it knows by name, so that name is put into
/// this person's part of the registry first.
#[cfg(windows)]
const SCRIPT: &str = "
$key = 'HKCU:\\Software\\Classes\\AppUserModelId\\masterbrain'
if (-not (Test-Path -LiteralPath $key)) { New-Item -Path $key -Force | Out-Null }
Set-ItemProperty -LiteralPath $key -Name DisplayName -Value 'masterbrain'
Set-ItemProperty -LiteralPath $key -Name IconUri -Value $a.icon
$manager = [Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType = WindowsRuntime]
$notice = [Windows.UI.Notifications.ToastNotification, Windows.UI.Notifications, ContentType = WindowsRuntime]
$xml = $manager::GetTemplateContent([Windows.UI.Notifications.ToastTemplateType]::ToastText02)
$lines = $xml.GetElementsByTagName('text')
[void]$lines.Item(0).AppendChild($xml.CreateTextNode($a.title))
[void]$lines.Item(1).AppendChild($xml.CreateTextNode($a.text))
$manager::CreateToastNotifier('masterbrain').Show($notice::new($xml))
Say $true";

#[cfg(windows)]
fn show(home: &Home, n: &News) -> Result<()> {
    let icon = home.path("icon.png");
    if !icon.is_file() {
        std::fs::write(&icon, include_bytes!("../packaging/icon.png"))?;
    }
    let said = crate::powershell::ask(SCRIPT, &serde_json::json!({ "title": n.title, "text": n.text, "icon": icon }))?;
    ensure!(said == true, "{said}");
    Ok(())
}

#[cfg(not(windows))]
fn show(_home: &Home, n: &News) -> Result<()> {
    // The words go in as arguments and are never part of a script.
    let mut c = if cfg!(target_os = "macos") {
        let mut c = crate::sys::quiet("/usr/bin/osascript");
        c.args(["-e", "on run a", "-e", "display notification (item 2 of a) with title (item 1 of a)", "-e", "end run", "--"]);
        c
    } else {
        let mut c = crate::sys::quiet("notify-send");
        c.args(["--app-name=masterbrain", "--"]);
        c
    };
    let out = c.args([&n.title, &n.text]).output()?;
    ensure!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr).trim());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn overview(jobs: Value) -> Overview {
        let list: Vec<Value> = jobs.as_array().unwrap().clone();
        let full = list.iter().enumerate().map(|(i, j)| {
            let mut full = json!({
                "id": format!("j{i}"), "work": "w", "project": "p", "name": "render", "approval": "", "submitter": "me", "created": 1,
                "machine_name": "pc", "started": 1000, "task": { "kind": "build", "steps": [] },
            });
            full.as_object_mut().unwrap().extend(j.as_object().unwrap().clone());
            serde_json::from_value(full).unwrap()
        });
        let ids: Vec<String> = (0..list.len()).map(|i| format!("j{i}")).collect();
        let work = json!({ "id": "w", "title": "film: render", "project": "p", "submitter": "me", "created": 1, "jobs": ids });
        Overview { jobs: full.collect(), works: vec![serde_json::from_value(work).unwrap()], ..Default::default() }
    }

    #[test]
    fn the_end_of_long_work_is_told_once() {
        let mut w = Watch::default();
        let done = overview(json!([{ "state": "succeeded", "finished": 1000 + 3900 }]));
        // It was over before anyone looked.
        assert!(w.look(&done, "me").is_empty());
        let going = overview(json!([{ "state": "running" }]));
        assert!(w.look(&going, "me").is_empty());
        assert!(w.look(&done, "someone else").is_empty());
        let news = w.look(&done, "me");
        assert!(news.len() == 1 && news[0].title.contains("film: render") && news[0].text.contains("pc") && news[0].text.contains('5'), "{news:?}");
        assert!(w.look(&done, "me").is_empty());

        // A short one only when it went wrong, and at once, whatever would have come after it.
        w.look(&going, "me");
        assert!(w.look(&overview(json!([{ "state": "succeeded", "finished": 1010 }])), "me").is_empty());
        w.look(&going, "me");
        let news = w.look(&overview(json!([{ "state": "failed", "finished": 1010, "error": "no\nscene" }, { "state": "waiting", "started": 0 }])), "me");
        assert!(news.len() == 1 && news[0].text == "render: no scene", "{news:?}");

        // Between two steps it is not over, and what the person stopped is no news.
        w.look(&going, "me");
        assert!(w.look(&overview(json!([{ "state": "succeeded", "finished": 9000 }, { "state": "queued", "started": 0 }])), "me").is_empty());
        assert!(w.look(&overview(json!([{ "state": "succeeded", "finished": 9000 }, { "state": "cancelled" }])), "me").is_empty());
        assert!(w.going.is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn windows_knows_the_words_of_the_script() {
        // Only up to where it would be shown, because nobody is there to see it.
        let quiet = SCRIPT.replace(".Show($notice::new($xml))", " | Out-Null; [void]$notice::new($xml)").replace("AppUserModelId\\masterbrain'", "AppUserModelId\\masterbrain.test'")
            + "\nRemove-Item -LiteralPath $key";
        let said = crate::powershell::ask(&quiet, &serde_json::json!({ "title": "<a> & b", "text": "中文", "icon": "" })).unwrap();
        assert_eq!(said, true);
    }
}
