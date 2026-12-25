//! Getting every machine onto a new version, after one yes.
//!
//! A control computer looks at the download page and shows what is new. When the
//! person agrees, it signs a note that names the version (`Wanted`), and the host
//! passes that on. Each machine then checks two signatures for itself: that an
//! control computer wants this version, and that the publisher made it. Only then
//! does it fetch the file, straight from the download page. So neither the host,
//! nor the download page, nor the publisher's key is enough alone.
//!
//! Machines go one after another where it matters: the host after the others, and
//! the one with the person in front of it last. `swap` does the changing.

use crate::config::{Home, Role, read_json, write_json};
use crate::daemon::Daemon;
use crate::net::Link;
use crate::proto::*;
use crate::release::{self, LIST, MAX_LIST, Part, Release, SIGNED, newer};
use crate::trust::{CLOCK_SLACK, Rules, sha};
use crate::{swap, t};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::AsyncWriteExt;

const fn secs(usual: u64, drill: u64) -> Duration {
    Duration::from_secs(if cfg!(feature = "drill") { drill } else { usual })
}

/// How long a yes counts. A machine that was off for longer asks for another one,
/// so that a host cannot bring up an old decision years later.
pub const LIFETIME: u64 = 30 * 24 * 3600;
const LOOK_EVERY: Duration = secs(6 * 3600, 5);
/// Machines whose turn is later do not wait for the others for ever: a build may
/// go on for hours, and one that is stuck must not hold up the rest.
const PATIENCE: Duration = secs(20 * 60, 40);
/// A new version has to show within this time that it works.
pub const PROOF: Duration = secs(5 * 60, 25);
const TRIES: u32 = 3;
/// After a failure, longer each time.
const PAUSE: Duration = secs(10 * 60, 3);

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Kept {
    decided: Decided,
    trouble: Trouble,
    /// The highest version that the download page has shown, for each key. It cannot
    /// go back to an older one, whose faults may be known by now. A stolen key
    /// cannot close the way for the spare one like this.
    seen: BTreeMap<String, String>,
    offer: Option<Signed>,
    /// On the page of the person who publishes: what still has to be signed.
    draft: Option<String>,
    looked: u64,
    look_error: String,
}

/// The latest decision, and the numbers that keep older ones from coming back.
#[derive(Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Decided {
    pub note: Option<Signed>,
    group: String,
    /// The highest number from each control computer. Those of one that has been taken
    /// off the list no longer count, so that it cannot hold anything up.
    seqs: BTreeMap<String, u64>,
}

impl Decided {
    fn highest(&self, rules: &Rules) -> u64 {
        if self.group != rules.group {
            return 0;
        }
        self.seqs.iter().filter(|(by, _)| rules.owner(by)).map(|(_, n)| *n).max().unwrap_or(0)
    }

    /// The number for the next decision.
    pub fn next(&self, rules: &Rules) -> u64 {
        self.highest(rules).saturating_add(1)
    }

    /// Takes this one in place of the one before, if it is newer.
    pub fn take(&mut self, note: Signed, rules: &Rules) -> Result<Wanted> {
        ensure!(note.body.len() <= MAX_LIST * 2, "too much at once");
        ensure!(rules.owner(&note.by), t!("只有指揮電腦能決定更新", "only a control computer may decide about updates"));
        let w: Wanted = note.open()?;
        ensure!(w.group == rules.group, "that decision is for another group of machines");
        ensure!(
            w.at <= now() + CLOCK_SLACK,
            t!("決定更新的時間在未來，這台電腦的時間可能不對", "that decision is from the future; the clock of this machine may be wrong")
        );
        ensure!(w.seq > self.highest(rules), "that decision is older than the last one");
        if self.group != w.group {
            *self = Decided { group: w.group.clone(), ..Default::default() };
        }
        self.seqs.insert(note.by.clone(), w.seq);
        self.note = Some(note);
        Ok(w)
    }
}

/// What went wrong with one decision.
#[derive(Default, Clone, Serialize, Deserialize)]
#[serde(default)]
struct Trouble {
    note: String,
    /// Times that a new version was put in and did not work.
    tries: u32,
    /// Times that it could not even be fetched.
    fetches: u32,
    not_before: u64,
    error: String,
}

pub struct Updates {
    home: Home,
    kept: Mutex<Kept>,
    view: Mutex<UpdateView>,
    source: Mutex<String>,
    /// Since when this machine has been ready for which decision.
    ready: Mutex<Option<(String, Instant)>>,
    /// A decision that was turned down, so that it is not fetched every second.
    refused: Mutex<Option<(String, Instant, String)>>,
    pub hurry: tokio::sync::Notify,
}

#[derive(Debug, PartialEq)]
enum Wish {
    Nothing,
    /// There is a version to go to, but not from here.
    Cannot(String, String),
    Go(Box<Release>),
}

pub fn name_of(note: &Signed) -> String {
    note.hash::<Wanted>()
}

impl Updates {
    pub fn open(home: &Home) -> Result<Arc<Updates>> {
        let mut kept: Kept = read_json(&home.path("updates.json")).unwrap_or_default().unwrap_or_default();
        if let Some(b) = swap::take_back(home) {
            let note = kept.decided.note.as_ref().map(name_of).unwrap_or_default();
            let mut tries = if kept.trouble.note == note { kept.trouble.tries } else { 0 };
            // One that does not even start will not do so the next time.
            tries = if b.again { tries + 1 } else { TRIES };
            let error = t!("{} 沒有成功，已換回 {}：{}", "{} did not work, so this is {} again: {}", b.version, VERSION, b.why);
            kept.trouble = Trouble { note, tries, fetches: 0, not_before: now() + PAUSE.as_secs() * 3 * u64::from(tries), error };
        }
        let u = Updates {
            home: home.clone(),
            kept: Mutex::new(kept),
            view: Default::default(),
            source: Mutex::new(release::SOURCE.into()),
            ready: Default::default(),
            refused: Default::default(),
            hurry: Default::default(),
        };
        u.save(&u.kept.lock().unwrap());
        Ok(Arc::new(u))
    }

    fn save(&self, k: &Kept) {
        if let Err(e) = write_json(&self.home.path("updates.json"), k) {
            eprintln!("updates.json: {e:#}");
        }
    }

    fn change(&self, f: impl FnOnce(&mut Kept)) {
        let mut k = self.kept.lock().unwrap();
        f(&mut k);
        self.save(&k);
    }

    pub fn view(&self) -> UpdateView {
        self.view.lock().unwrap().clone()
    }

    fn show(&self, state: &str, to: &str, percent: u8, error: &str) {
        *self.view.lock().unwrap() = UpdateView { state: state.into(), to: to.into(), percent, error: error.into() };
    }

    #[cfg(test)]
    pub fn read_from(&self, source: &str) {
        *self.source.lock().unwrap() = source.into();
    }

    // ---- What was decided ----

    /// Takes a decision over from the host, or from this machine itself.
    pub fn accept(&self, note: Signed, rules: &Rules) -> Result<()> {
        let mut k = self.kept.lock().unwrap();
        if k.decided.note.as_ref() == Some(&note) {
            return Ok(());
        }
        k.decided.take(note, rules)?;
        self.save(&k);
        drop(k);
        self.hurry.notify_one();
        Ok(())
    }

    /// The host has named its latest decision. Fetches it if it is news.
    pub async fn heard(&self, link: &Link, name: &str, rules: &Rules) -> Result<()> {
        if name.is_empty() || self.kept.lock().unwrap().decided.note.as_ref().is_some_and(|w| name_of(w) == name) {
            return Ok(());
        }
        if self.refused.lock().unwrap().as_ref().is_some_and(|(n, at, _)| n == name && at.elapsed() < Duration::from_secs(300)) {
            return Ok(());
        }
        let Reply::Wanted { note: Some(note) } = link.call(&Request::Wanted).await? else { bail!("unexpected reply") };
        let done = self.accept(note, rules);
        *self.refused.lock().unwrap() = done.as_ref().err().map(|e| (name.into(), Instant::now(), format!("{e:#}")));
        done
    }

    /// The number for the next decision.
    pub fn after(&self, rules: &Rules) -> u64 {
        self.kept.lock().unwrap().decided.next(rules)
    }

    fn wish(&self, rules: &Rules) -> (String, String, Wish) {
        let k = self.kept.lock().unwrap();
        let nothing = (String::new(), String::new(), Wish::Nothing);
        let Some(note) = k.decided.note.clone() else { return nothing };
        drop(k);
        // The rules may have changed since it was taken.
        let Some(w) = note.open::<Wanted>().ok().filter(|w| rules.owner(&note.by) && w.group == rules.group) else { return nothing };
        let Some(signed) = w.release else { return nothing };
        let (name, by) = (name_of(&note), note.by);
        let r = match Release::open(&signed, &release::keys()) {
            Ok(r) => r,
            Err(e) => return (name, by, Wish::Cannot(String::new(), format!("{e:#}"))),
        };
        // Never back to an older one, however it is signed.
        if !newer(&r.version, VERSION) {
            return nothing;
        }
        let cannot = if now() > w.at + LIFETIME {
            Some(t!("上次的同意超過 30 天了，請再按一次更新", "the last yes was more than 30 days ago; agree again"))
        } else if newer(&r.oldest, VERSION) {
            Some(t!("差太多版，要在這台電腦上手動裝一次", "too many versions apart; install it by hand on this machine once"))
        } else {
            r.part().err().map(|e| format!("{e:#}"))
        };
        let wish = match cannot {
            Some(why) => Wish::Cannot(r.version, why),
            None => Wish::Go(Box::new(r)),
        };
        (name, by, wish)
    }

    // ---- The download page ----

    pub fn web() -> Result<reqwest::Client> {
        let tls = iroh::tls::CaTlsConfig::default().client_config(iroh::tls::default_provider())?;
        Ok(reqwest::Client::builder()
            .tls_backend_preconfigured(tls)
            .https_only(!cfg!(any(test, feature = "drill")))
            .referer(false)
            .user_agent("masterbrain")
            .connect_timeout(Duration::from_secs(20))
            .read_timeout(Duration::from_secs(30))
            .build()?)
    }

    async fn read_page(&self, name: &str) -> Result<Option<String>> {
        let url = format!("{}/latest/download/{name}", self.source.lock().unwrap());
        let mut r = Updates::web()?.get(url).send().await.map_err(|e| e.without_url())?;
        if r.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(None);
        }
        ensure!(r.status().is_success(), "{}", r.status());
        let mut raw = Vec::new();
        while let Some(c) = r.chunk().await.map_err(|e| e.without_url())? {
            raw.extend_from_slice(&c);
            ensure!(raw.len() <= MAX_LIST, "too much at once");
        }
        Ok(Some(String::from_utf8(raw)?))
    }

    /// Looks for a new version. All that this sends is the request for a file that
    /// is the same for everyone.
    pub async fn look(&self) -> Result<()> {
        let publisher = self.home.load()?.publisher;
        let found = async {
            let signed = self.read_page(SIGNED).await?;
            let draft = if publisher { self.read_page(LIST).await? } else { None };
            anyhow::Ok((signed, draft))
        }
        .await;
        let mut k = self.kept.lock().unwrap();
        k.looked = now();
        k.look_error.clear();
        let done = found.and_then(|(signed, draft)| {
            // What was signed here is not on the page until the person puts it there.
            let mine = k.offer.take().filter(|o| draft.as_ref() == Some(&o.body));
            k.draft = None;
            if let Some(text) = signed {
                let s: Signed = serde_json::from_str(&text).context("the download page is not as expected")?;
                let r = Release::open(&s, &release::keys())?;
                ensure!(
                    !k.seen.get(&s.by).is_some_and(|v| newer(v, &r.version)),
                    t!(
                        "下載頁給的版本 {} 比之前看過的舊，沒有採用",
                        "the download page shows {}, which is older than what it showed before; not taken",
                        r.version
                    )
                );
                k.seen.insert(s.by.clone(), r.version);
                k.offer = Some(s);
            }
            if mine.is_some() {
                k.offer = mine;
            } else if let Some(d) = draft.filter(|d| k.offer.as_ref().is_none_or(|o| o.body != *d)) {
                let r = Release::read_all(&d)?;
                if !newer(VERSION, &r.version) {
                    k.draft = Some(d);
                }
            }
            Ok(())
        });
        if let Err(e) = &done {
            k.look_error = format!("{e:#}");
        }
        self.save(&k);
        done
    }

    pub fn offer(&self, version: &str) -> Result<Signed> {
        let k = self.kept.lock().unwrap();
        let s = k.offer.clone().with_context(|| t!("現在沒有新版", "there is no new version just now"))?;
        let r = Release::open(&s, &release::keys())?;
        ensure!(r.version == version, t!("下載頁剛換了別的版本，請再看一次", "the download page has changed; look again"));
        Ok(s)
    }

    /// Signs the version that waits on the page. `number` is the one that the
    /// person was shown, so nothing else can slip in between.
    pub fn sign(&self, secret: &str, number: &str) -> Result<Release> {
        let key = release::read_secret(secret)?;
        ensure!(release::keys().contains(&key.public().to_string()), t!("這把鑰匙不是 masterbrain 認得的那一把", "masterbrain does not know this key"));
        let mut k = self.kept.lock().unwrap();
        let body = k
            .draft
            .clone()
            .filter(|d| release::number(d) == number)
            .with_context(|| t!("要簽的版本變了，請再看一次", "the version to sign has changed; look again"))?;
        let r = Release::read_all(&body)?;
        k.seen.insert(key.public().to_string(), r.version.clone());
        // Exactly what was shown, not something that only means the same.
        (k.offer, k.draft) = (Some(Signed::text::<Release>(&key, body)), None);
        self.save(&k);
        Ok(r)
    }

    /// For the page on this machine.
    pub fn state(&self, rules: Option<&Rules>) -> Value {
        let config = self.home.load().unwrap_or_default();
        let k = self.kept.lock().unwrap();
        let text = |body: &str, r: &Release| json!({ "version": r.version, "zh": r.zh, "en": r.en, "number": release::number(body), "at": r.at });
        let offer = k.offer.as_ref().and_then(|s| Some(text(&s.body, &Release::open(s, &release::keys()).ok()?)));
        let draft = k.draft.as_ref().and_then(|d| Some(text(d, &serde_json::from_str(d).ok()?)));
        let wanted = k.decided.note.as_ref().zip(rules).filter(|(w, r)| r.owner(&w.by)).and_then(|(s, r)| {
            let w: Wanted = s.open().ok().filter(|w: &Wanted| w.group == r.group)?;
            let release: Release = w.release?.open().ok()?;
            Some(json!({ "version": release.version, "at": w.at, "old": now() > w.at + LIFETIME, "by": r.members.get(&s.by).map(|m| &m.name) }))
        });
        json!({
            "can": !release::keys().is_empty(), "on": config.updates, "publisher": config.publisher,
            "offer": offer, "draft": draft, "wanted": wanted, "looked": k.looked, "look_error": k.look_error,
            "mine": *self.view.lock().unwrap(),
        })
    }

    // ---- The file ----

    /// Fetches the file for this machine, going on where an earlier try stopped,
    /// and leaves it in `next` only if it is exactly the one that was signed.
    async fn fetch(&self, r: &Release) -> Result<()> {
        let part = r.part()?;
        let next = swap::next(&self.home);
        if next.exists() && is_file(&next, part).await? {
            return Ok(());
        }
        let dir = next.parent().context("no folder")?;
        std::fs::create_dir_all(dir)?;
        let name = format!("{}.part", &part.sha256[..16]);
        for e in std::fs::read_dir(dir)?.flatten() {
            let n = e.file_name().to_string_lossy().into_owned();
            if n.ends_with(".part") && n != name {
                let _ = std::fs::remove_file(e.path());
            }
        }
        let at = dir.join(name);
        let mut have = at.metadata().map_or(0, |m| m.len());
        if have > part.size {
            std::fs::remove_file(&at)?;
            have = 0;
        }
        let room = crate::sys::disk_free(dir);
        ensure!(room == 0 || room > (part.size - have) / 1024 / 1024 + 200, t!("硬碟空間不夠，只剩 {} MB", "not enough disk space: {} MB left", room));
        if have < part.size {
            self.load(r, part, &at, have).await?;
        }
        if !is_file(&at, part).await? {
            let _ = std::fs::remove_file(&at);
            bail!(t!("下載的檔案和簽名的不一樣，沒有採用", "the file that came is not the one that was signed; not taken"));
        }
        swap::may_run(&at)?;
        let _ = std::fs::remove_file(&next);
        std::fs::rename(&at, &next)?;
        // Whether it runs on this machine at all, before anything is changed.
        let mut c = tokio::process::Command::from(crate::sys::quiet(&next));
        let out = tokio::time::timeout(Duration::from_secs(60), c.arg("--version").kill_on_drop(true).output()).await;
        let said = out.context("no answer").and_then(|o| Ok(String::from_utf8_lossy(&o?.stdout).trim().to_string()));
        if !said.as_ref().is_ok_and(|s| *s == format!("masterbrain {}", r.version)) {
            let _ = std::fs::remove_file(&next);
            bail!(t!("新版在這台電腦上打不開：{:?}", "the new version does not run on this machine: {:?}", said));
        }
        Ok(())
    }

    async fn load(&self, r: &Release, part: &Part, at: &Path, mut have: u64) -> Result<()> {
        let url = r.address(&self.source.lock().unwrap(), part);
        let mut req = Updates::web()?.get(url);
        if have > 0 {
            req = req.header("Range", format!("bytes={have}-"));
        }
        let mut res = req.send().await.map_err(|e| e.without_url())?;
        ensure!(res.status().is_success(), t!("下載頁回答 {}", "the download page answered {}", res.status()));
        // It may answer with all of it although only the rest was asked for.
        if res.status() != reqwest::StatusCode::PARTIAL_CONTENT {
            have = 0;
        }
        let mut f = tokio::fs::File::options().create(true).append(have > 0).write(true).truncate(have == 0).open(at).await?;
        while let Some(c) = res.chunk().await.map_err(|e| e.without_url())? {
            have += c.len() as u64;
            if have > part.size {
                drop(f);
                let _ = std::fs::remove_file(at);
                bail!(t!("下載的檔案比簽名的大，沒有採用", "the file is larger than the one that was signed; not taken"));
            }
            f.write_all(&c).await?;
            self.show("loading", &r.version, u8::try_from(have * 100 / part.size).unwrap_or(100), "");
        }
        f.sync_all().await?;
        ensure!(have == part.size, t!("下載到一半斷了", "the download was cut short"));
        Ok(())
    }

    /// It could not even be put in. Counts like one that does not work.
    pub fn could_not(&self, why: String) {
        self.change(|k| {
            let note = k.decided.note.as_ref().map(name_of).unwrap_or_default();
            let tries = if k.trouble.note == note { k.trouble.tries + 1 } else { 1 };
            k.trouble = Trouble { note, tries, fetches: 0, not_before: now() + PAUSE.as_secs() * 3 * u64::from(tries), error: why };
        });
    }

    // ---- Doing it ----

    /// Runs for as long as the program does, and returns when everything is ready
    /// to change over: the version, and what `swap::forward` wants to know.
    pub async fn run(self: Arc<Self>, d: Arc<Daemon>) -> (String, bool, bool) {
        let mut looked = Instant::now().checked_sub(LOOK_EVERY.saturating_sub(secs(30, 1)));
        loop {
            let _ = tokio::time::timeout(Duration::from_secs(2), self.hurry.notified()).await;
            if swap::read(&self.home).trial.is_some() {
                let to = VERSION;
                self.show("trying", to, 0, "");
                continue;
            }
            let (Ok(config), Ok(rules)) = (self.home.load(), d.trust.get()) else { continue };
            if config.role == Role::New {
                continue;
            }
            if release::keys().is_empty() || !config.updates {
                self.show(if config.updates { "no_keys" } else { "off" }, "", 0, "");
                d.rest(false).await;
                continue;
            }
            // The others hear of it from here, so they need not look themselves.
            if d.me().is_ok_and(|me| rules.owner(&me)) && looked.is_none_or(|l| l.elapsed() >= LOOK_EVERY) {
                looked = Some(Instant::now());
                let me = self.clone();
                tokio::spawn(async move {
                    if let Err(e) = me.look().await {
                        eprintln!("looking for a new version: {e:#}");
                    }
                });
            }
            if let Some(r) = self.step(&d, &rules).await {
                let (connected, others) = d.connection().await;
                self.show("installing", &r, 0, "");
                return (r, connected, others);
            }
        }
    }

    async fn step(&self, d: &Daemon, rules: &Rules) -> Option<String> {
        let (note, by, wish) = self.wish(rules);
        let r = match wish {
            Wish::Go(r) => r,
            other => {
                match other {
                    Wish::Cannot(to, why) => self.show("failed", &to, 0, &why),
                    // Said on the page, as a clock that is far off can be the cause.
                    _ => match self.refused.lock().unwrap().as_ref() {
                        Some((_, _, why)) => self.show("failed", "", 0, why),
                        None => self.show("", "", 0, ""),
                    },
                }
                *self.ready.lock().unwrap() = None;
                d.rest(false).await;
                return None;
            }
        };
        let trouble = Some(self.kept.lock().unwrap().trouble.clone()).filter(|t| t.note == note).unwrap_or_default();
        if trouble.tries >= TRIES || now() < trouble.not_before {
            self.show("failed", &r.version, 0, &trouble.error);
            d.rest(false).await;
            return None;
        }
        let since = self.ready.lock().unwrap().as_ref().filter(|(n, _)| *n == note).map(|(_, at)| *at);
        let since = match since {
            Some(at) => at,
            None => {
                d.rest(false).await;
                self.show("loading", &r.version, 0, "");
                if let Err(e) = self.fetch(&r).await {
                    let fetches = (trouble.fetches + 1).min(6);
                    let not_before = now() + PAUSE.as_secs() * u64::from(fetches) / 2;
                    let error = format!("{e:#}");
                    self.show("failed", &r.version, 0, &error);
                    self.change(|k| k.trouble = Trouble { note, tries: trouble.tries, fetches, not_before, error });
                    return None;
                }
                let at = Instant::now();
                *self.ready.lock().unwrap() = Some((note, at));
                at
            }
        };
        if since.elapsed() < PATIENCE && !d.my_turn(&by, &r.version).await {
            self.show("others", &r.version, 0, "");
            // It may have been resting already, before another one came along.
            d.rest(false).await;
            return None;
        }
        // From here on it takes no new work, and what is going on is let finish.
        self.show("jobs", &r.version, 0, "");
        if !d.rest(true).await {
            return None;
        }
        // A last look, right before it is used.
        match is_file(&swap::next(&self.home), r.part().ok()?).await {
            Ok(true) => Some(r.version),
            _ => {
                *self.ready.lock().unwrap() = None;
                d.rest(false).await;
                None
            }
        }
    }
}

async fn is_file(path: &Path, part: &Part) -> Result<bool> {
    let (path, part) = (path.to_path_buf(), part.clone());
    tokio::task::spawn_blocking(move || {
        use sha2::{Digest, Sha256};
        if path.metadata()?.len() != part.size {
            return Ok(false);
        }
        let mut h = Sha256::new();
        std::io::copy(&mut std::fs::File::open(&path)?, &mut h)?;
        Ok(data_encoding::HEXLOWER.encode(&h.finalize()) == part.sha256)
    })
    .await?
}

/// In a new version that has just been put in: it stays once it has shown that it
/// works, and otherwise it puts the old one back itself. That is for when nobody
/// is watching any more; usually the old version is, and is quicker.
pub async fn prove(home: &Home, d: &Daemon) -> bool {
    let start = Instant::now();
    let Some(t) = swap::read(home).trial else { return true };
    loop {
        tokio::time::sleep(Duration::from_millis(500)).await;
        if d.works(&t, start.elapsed()).await {
            if let Err(e) = swap::settle(home) {
                eprintln!("settling the update: {e:#}");
                continue;
            }
            return true;
        }
        if start.elapsed() > PROOF + Duration::from_secs(60) {
            return false;
        }
    }
}

/// Two new keys for the person who publishes. They are shown once and kept nowhere.
pub fn new_keys() -> Value {
    let (main, spare) = (iroh::SecretKey::generate(), iroh::SecretKey::generate());
    json!({
        "main": release::write_secret(&main),
        "spare": release::write_secret(&spare),
        "public": format!("{}\n{}", main.public(), spare.public()),
    })
}

/// For the build that publishes: writes the list that gets signed.
pub fn write_list(dir: &Path, notes: &Path, oldest: &str) -> Result<()> {
    let read = |n: &str| std::fs::read_to_string(notes.join(n)).with_context(|| n.to_string());
    let files = [("windows-x86_64", "masterbrain.exe"), ("macos", "masterbrain-mac"), ("linux-x86_64", "masterbrain-linux")].map(|(p, f)| (p, dir.join(f)));
    let files: Vec<(&str, &Path)> = files.iter().filter(|(_, f)| f.is_file()).map(|(p, f)| (*p, f.as_path())).collect();
    ensure!(!files.is_empty(), "no files in {}", dir.display());
    let r = release::describe(VERSION, oldest, &read("changes.zh.txt")?, &read("changes.en.txt")?, now(), &files)?;
    let body = serde_json::to_string(&r)?;
    std::fs::write(dir.join(LIST), &body)?;
    println!("{VERSION} {} {}", release::number(&body), sha(&body));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use iroh::SecretKey;

    #[test]
    fn an_old_decision_does_not_come_back_when_an_owner_is_removed() {
        let (a, b) = (SecretKey::generate(), SecretKey::generate());
        let mut rules = Rules::read(&[Rules::found(&a, "a", "linux").unwrap()]).unwrap();
        let id = b.public().to_string();
        let other = Device { id: id.clone(), name: "b".into(), os: String::new(), owner: true, submit: true, work: true, paired: 0 };
        let change = |rules: &mut Rules, c| rules.add(&rules.write(&a, c).unwrap()).map(drop).unwrap();
        change(&mut rules, Change::Device { device: other });
        let note = |by: &SecretKey, seq: u64| Signed::new(by, &Wanted { group: rules.group.clone(), seq, at: now(), release: None }).unwrap();
        let (yes, stop, last) = (note(&a, 5), note(&b, 6), note(&b, u64::MAX));
        let (six, mut d) = (note(&a, 6), Decided::default());
        d.take(yes.clone(), &rules).unwrap();
        d.take(stop, &rules).unwrap();
        assert!(d.take(yes.clone(), &rules).is_err() && d.next(&rules) == 7);
        d.take(last, &rules).unwrap();
        assert!(d.take(note(&a, 7), &rules).is_err());
        change(&mut rules, Change::Remove { id });
        assert!(d.take(yes, &rules).is_err(), "taken back, and the one who did so is gone");
        assert_eq!(d.next(&rules), 6);
        d.take(six, &rules).unwrap();
    }
}
