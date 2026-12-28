//! Files from one of the person's computers to another.
//!
//! The two of them connect to each other, and the host only says where each can be
//! reached. A control computer signs what may go: from where, to where, and a hash
//! over the list of files with their sizes and times. Both ends check that for
//! themselves. What a machine lets others take, and where it puts what it is given,
//! is only set on its own page, and is nothing at first.
//!
//! What arrives never takes the place of a file that is there, and is never run.

use crate::blobs::{safe_join, seen_as};
use crate::config::{Home, read_json, write_json};
use crate::desktop::Desktop;
use crate::mcp::unseen;
use crate::net::{addr_of, addr_of_text, not_paired, read_msg, read_small, read_up_to, write_msg};
use crate::proto::*;
use crate::t;
use crate::trust::{CLOCK_SLACK, Note, Trust};
use anyhow::{Context, Error, Result, anyhow, bail, ensure};
use iroh::endpoint::{Connection, RecvStream, SendStream};
use iroh::{Endpoint, SecretKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, UNIX_EPOCH};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use tokio::sync::watch;
use tokio::time::timeout;

const CHUNK: usize = 256 * 1024;
/// More than this is better packed first. The list itself has to be sent and read.
const MAX_FILES: usize = 50_000;
/// A yes counts for this long, also for going on after a break.
const LIFETIME: u64 = 2 * 24 * 3600;
/// When nobody can be reached for this long, it is given up.
const PATIENCE: Duration = Duration::from_secs(10 * 60);
/// Connected, but without a byte for this long. One end may have to read a large file
/// again, for its hash, while the other waits.
const STILL: Duration = Duration::from_secs(20 * 60);
/// Connections that one machine may have here at a time.
const CONNECTIONS: usize = 12;
/// In place of the length of a piece: the reason why no more comes.
const NO_MORE: u32 = u32::MAX;
const SENT: &str = "sent-files.json";
const TAKEN: &str = "taken-files.json";
const OFF: &str = "stopped-files.json";
/// Marks masterbrain's own folder, so that it is known by whatever path one comes to it.
const OWN: &str = ".masterbrain-home";
const PART: &str = ".masterbrain-";

/// What a control computer lets go from one machine to another, once.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Carry {
    pub group: String,
    pub id: String,
    pub from: String,
    pub to: String,
    /// The file or folder, as the machine that has it calls it.
    pub path: String,
    /// What it is called where it goes.
    pub name: String,
    /// A file rather than a folder.
    pub single: bool,
    pub count: u64,
    pub bytes: u64,
    /// A hash over the list of files.
    pub list: String,
    /// The person wants files too that look like secrets.
    pub anyway: bool,
    /// Of those, the person wants the database backups only.
    #[serde(default)]
    pub backups: bool,
    /// Goes up each time that the person lets it go on. Stopping it ends all up to that.
    pub turn: u64,
    pub at: u64,
}

impl Note for Carry {
    const KIND: &'static str = "masterbrain files 1";
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    path: String,
    size: u64,
    at: u64,
}

/// What is in a file or folder that could be sent.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Measured {
    pub path: String,
    pub name: String,
    pub single: bool,
    pub count: u64,
    pub bytes: u64,
    /// The first few, for showing.
    pub some: Vec<String>,
    /// Look like secrets or database copies. They stay behind, unless the person
    /// at that machine wants them sent anyway.
    pub held: Vec<String>,
    /// Database backups that go along, because the person wants those.
    #[serde(default)]
    pub backups: Vec<String>,
    /// Stay behind because they cannot be read, or not be written elsewhere.
    pub left: Vec<String>,
    /// A hash over the list of files.
    pub list: String,
    /// A hash over all of the above, to tell whether it is still what the person saw.
    pub seen: String,
}

/// Which of the files that look like secrets go along.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Along {
    Nothing,
    Backups,
    All,
}

impl Along {
    pub fn wanted(anyway: bool, backups: bool) -> Along {
        match (anyway, backups) {
            (true, _) => Along::All,
            (_, true) => Along::Backups,
            _ => Along::Nothing,
        }
    }

    /// Only the person at the machine that has the files can want them to go.
    fn only_if(self, here: bool) -> Along {
        if here { self } else { Along::Nothing }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Item {
    pub name: String,
    pub path: String,
    pub dir: bool,
    pub size: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Listing {
    /// Empty: the start, with the folders that may be taken from.
    pub path: String,
    pub up: Option<String>,
    pub items: Vec<Item>,
    pub more: bool,
}

/// How far one transfer is.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Moving {
    pub id: String,
    pub from: String,
    pub to: String,
    pub name: String,
    pub count: u64,
    pub bytes: u64,
    pub done: u64,
    /// "going", "waiting" (out of reach just now), "done", "failed" or "stopped".
    pub state: String,
    pub error: String,
    /// Where it was put, once it is there.
    pub place: String,
    pub at: u64,
}

impl Moving {
    fn new(c: &Carry) -> Moving {
        Moving {
            id: c.id.clone(),
            from: c.from.clone(),
            to: c.to.clone(),
            name: c.name.clone(),
            count: c.count,
            bytes: c.bytes,
            state: "going".into(),
            at: now(),
            ..Default::default()
        }
    }
    /// Nothing more comes of it by itself.
    pub fn over(&self) -> bool {
        matches!(self.state.as_str(), "done" | "failed" | "stopped")
    }
}

/// Kept at the control computer that signed it.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct SentFiles {
    note: Signed,
    last: Moving,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum FileAsk {
    // From a control computer.
    Look { path: String },
    Measure {
        path: String,
        anyway: bool,
        #[serde(default)]
        backups: bool,
    },
    /// Connect to the other one and begin.
    Start { note: Signed, peer: HostAddr },
    Progress,
    Stop { id: String, turn: u64 },
    /// From the other end of a transfer. The files follow in the same stream.
    Carry { note: Signed },
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "re", rename_all = "snake_case")]
pub enum FileSay {
    Ok,
    Error { message: String },
    Listing { listing: Listing },
    /// With the list itself, so that nobody has to be believed about what is in it.
    Measured {
        path: String,
        name: String,
        single: bool,
        files: Vec<Entry>,
        held: Vec<String>,
        #[serde(default)]
        backups: Vec<String>,
        left: Vec<String>,
    },
    Progress { all: Vec<Moving> },
    /// All of it has arrived, now or before, and is here.
    There { place: String },
    /// How much of each file on the list is here already.
    Have { of: Vec<u64> },
}

/// A reason to give up, rather than to try again.
#[derive(Debug)]
struct Stuck(String);

impl std::fmt::Display for Stuck {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for Stuck {}

/// Trying again would not change this.
fn stuck(e: impl std::fmt::Display) -> anyhow::Error {
    Error::new(Stuck(format!("{e:#}")))
}

struct Going {
    now: Moving,
    by: String,
    stop: watch::Sender<bool>,
    /// Which attempt it belongs to, as a second one can come in before the first has ended.
    turn: u64,
}

pub struct Files {
    home: Home,
    trust: Arc<Trust>,
    key: SecretKey,
    ep: Endpoint,
    going: Mutex<BTreeMap<String, Going>>,
    conns: Mutex<HashMap<String, Connection>>,
    /// How many connections each machine has here.
    guests: Mutex<HashMap<String, usize>>,
    /// Held while something that has arrived gets its name.
    naming: tokio::sync::Mutex<()>,
}

/// Leaves nothing on the list as going on, however its work ends.
struct Ends<'a>(&'a Files, &'a str, u64);

impl Drop for Ends<'_> {
    fn drop(&mut self) {
        self.0.note(self.1, self.2, |m| {
            if !m.over() {
                m.state = "failed".into();
            }
        });
    }
}

fn hash_of(list: &[Entry]) -> Result<String> {
    Ok(data_encoding::HEXLOWER.encode(&Sha256::digest(serde_json::to_vec(list)?)))
}

/// Without the prefix that Windows puts before a path it has looked up.
fn plain(p: &Path) -> String {
    let s = p.to_string_lossy();
    match s.strip_prefix(r"\\?\UNC\") {
        Some(rest) => format!(r"\\{rest}"),
        None => s.strip_prefix(r"\\?\").unwrap_or(&s).to_string(),
    }
}

fn seconds(at: std::io::Result<std::time::SystemTime>) -> u64 {
    at.ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs())
}

/// Elsewhere a backslash is a letter like any other, and stays one.
fn slashes(p: &Path) -> String {
    let s = p.to_string_lossy();
    if cfg!(windows) { s.replace('\\', "/") } else { s.into_owned() }
}

/// Names that Windows takes for a device, whatever comes after the dot.
fn is_device(part: &str) -> bool {
    let stem = part.split('.').next().unwrap_or("").trim_end().to_lowercase();
    let numbered = |s: &str| stem.strip_prefix(s).is_some_and(|n| n.chars().count() == 1 && n != "0");
    ["con", "prn", "aux", "nul"].contains(&stem.as_str()) || numbered("com") || numbered("lpt")
}

/// Whether every computer can have a file of this name.
fn can_go(rel: &str) -> bool {
    // Without letters that are not seen, or that make a name read another way than it is.
    safe_join(Path::new("/x"), rel).is_ok() && !rel.split('/').any(is_device) && !rel.chars().any(|c| unseen(c) || "<>\"|?*".contains(c))
}

/// A name for one file or folder. The name of a whole disk has a colon in it.
fn name_of(path: &Path) -> String {
    let n = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| plain(path));
    let n: String = n.chars().filter(|c| c.is_alphanumeric() || " ._-()[]+,&@#".contains(*c)).take(100).collect();
    let n = n.trim_start_matches([' ', '.']).trim_end_matches([' ', '.']).to_string();
    if n.is_empty() || !can_go(&n) { "files".into() } else { n }
}

/// Lists what is in a file or folder. Links are left out: they could lead elsewhere.
fn walk(root: &Path, own: &Path, along: Along) -> Result<(Vec<Entry>, Measured)> {
    let (secret, fine) = crate::project::secrets()?;
    let never = crate::project::never_backups()?;
    let meta = std::fs::metadata(root)?;
    let mut m = Measured { path: plain(root), name: name_of(root), single: meta.is_file(), ..Default::default() };
    let mut list = vec![];
    let mut names = HashSet::new();
    let skipped = Arc::new(Mutex::new(vec![]));
    let mut w = ignore::WalkBuilder::new(root);
    w.standard_filters(false).follow_links(false);
    let (own, note, top) = (own.to_path_buf(), skipped.clone(), root.to_path_buf());
    w.filter_entry(move |e| {
        let git = e.depth() > 0 && e.file_name().to_str().is_some_and(|n| seen_as(n) == ".git");
        if git {
            // What is in there decides which programs git starts.
            note.lock().unwrap().push(slashes(e.path().strip_prefix(&top).unwrap_or(e.path())));
        }
        // Never masterbrain's own keys.
        !git && e.path() != own && !(e.file_type().is_some_and(|t| t.is_dir()) && e.path().join(OWN).exists())
    });
    for e in w.build() {
        let e = match e {
            Ok(e) => e,
            Err(e) => {
                m.left.push(e.to_string());
                continue;
            }
        };
        if !e.file_type().is_some_and(|t| t.is_file()) {
            continue;
        }
        let rel = if m.single { Path::new(root.file_name().context("no name")?) } else { e.path().strip_prefix(root)? };
        let shown = slashes(rel);
        // Two that differ only in capitals would be one file on most computers.
        if rel.to_str().is_none() || !can_go(&shown) || !names.insert(seen_as(&shown)) {
            m.left.push(shown);
            continue;
        }
        // By the whole path, so that what is in .ssh is one even if .ssh itself was named.
        if secret.is_match(e.path()) && !fine.is_match(e.path()) {
            if along == Along::Backups && !never.is_match(e.path()) && crate::project::is_backup(e.path()) {
                m.backups.push(shown.clone());
            } else {
                m.held.push(shown.clone());
                if along != Along::All {
                    continue;
                }
            }
        }
        if let Ok(meta) = e.metadata() {
            let at = seconds(meta.modified());
            list.push(Entry { path: shown, size: meta.len(), at });
        } else {
            m.left.push(shown);
        }
        ensure!(
            list.len() <= MAX_FILES,
            t!("裡面超過 {} 個檔案，請先壓縮成一個檔案再傳", "there are more than {} files in it; pack them into one file first", MAX_FILES)
        );
    }
    m.left.append(&mut skipped.lock().unwrap());
    list.sort_by(|a, b| a.path.cmp(&b.path));
    m.sum_up(&list)?;
    Ok((list, m))
}

impl Measured {
    /// What the list says, and nothing that anyone says about it.
    fn sum_up(&mut self, list: &[Entry]) -> Result<()> {
        self.count = list.len() as u64;
        self.bytes = list.iter().fold(0, |n, e| n.saturating_add(e.size));
        self.list = hash_of(list)?;
        self.some = list.iter().take(8).map(|e| e.path.clone()).collect();
        self.seen.clear();
        self.seen = data_encoding::HEXLOWER.encode(&Sha256::digest(serde_json::to_vec(&self)?));
        Ok(())
    }
}

/// Whether a list of files from another machine is one that can be gone by.
fn fine(list: &[Entry], single: bool) -> bool {
    let mut names = HashSet::new();
    list.len() <= MAX_FILES && (!single || list.len() <= 1) && list.iter().all(|e| can_go(&e.path) && names.insert(seen_as(&e.path)))
}

/// A size for a person to read.
pub fn size(bytes: u64) -> String {
    let (kb, b) = (1024.0, bytes as f64);
    match bytes {
        0..1024 => format!("{bytes} B"),
        1024..1_048_576 => format!("{:.0} KB", b / kb),
        1_048_576..1_073_741_824 => format!("{:.1} MB", b / kb / kb),
        _ => format!("{:.1} GB", b / kb / kb / kb),
    }
}

/// The person's own folder for downloads, with one in it for this.
pub fn usual_inbox() -> String {
    let user = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).map(PathBuf::from).filter(|p| p.is_dir());
    user.map(|u| u.join("Downloads").join("masterbrain").to_string_lossy().into_owned()).unwrap_or_default()
}

/// A place in the folder that nothing has yet: "name", "name (2)" and so on. For a file
/// it is taken at once, so that nothing that comes there meanwhile is written over. A
/// folder never takes the place of anything but an empty one.
fn free_place(inbox: &Path, name: &str, single: bool) -> Result<PathBuf> {
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() && e.len() <= 8 => (s, format!(".{e}")),
        _ => (name, String::new()),
    };
    let names = (1..1000).map(|n| if n == 1 { name.to_string() } else { format!("{stem} ({n}){ext}") });
    for place in names.map(|n| inbox.join(n)) {
        if std::fs::symlink_metadata(&place).is_ok() {
            continue;
        }
        if single {
            match std::fs::OpenOptions::new().write(true).create_new(true).open(&place) {
                Ok(_) => {}
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e.into()),
            }
        }
        return Ok(place);
    }
    bail!("too many of that name")
}

async fn say(tx: &mut SendStream, what: &FileSay) -> Result<()> {
    write_msg(tx, what).await?;
    tx.shutdown().await?;
    // The connection may be closed next, and that would lose what is on its way.
    let _ = timeout(Duration::from_secs(10), tx.stopped()).await;
    Ok(())
}

impl Files {
    pub fn new(home: Home, trust: Arc<Trust>, key: SecretKey, ep: Endpoint) -> Arc<Files> {
        let _ = std::fs::write(home.path(OWN), "This folder holds masterbrain's keys. It is never sent to another computer.\n");
        Arc::new(Files { home, trust, key, ep, going: Default::default(), conns: Default::default(), guests: Default::default(), naming: Default::default() })
    }

    fn me(&self) -> String {
        self.key.public().to_string()
    }

    /// What the others may know: where to reach this machine, and whether it takes part.
    pub fn view(&self, c: &crate::config::Config) -> FilesView {
        FilesView { at: addr_of(&self.ep), gives: !c.share.is_empty(), takes: !c.inbox.is_empty() }
    }

    pub fn idle(&self) -> bool {
        self.going.lock().unwrap().values().all(|g| g.now.over())
    }

    pub fn stop_all(&self) {
        for g in self.going.lock().unwrap().values() {
            g.stop.send_replace(true);
        }
    }

    /// Half of something that nobody went on with.
    pub fn clean(&self) {
        let Ok(c) = self.home.load() else { return };
        for inbox in [c.inbox, usual_inbox()].iter().filter(|i| !i.is_empty()) {
            for e in std::fs::read_dir(inbox).into_iter().flatten().flatten() {
                let ours = e.file_name().to_str().and_then(|n| n.strip_prefix(PART)).is_some_and(valid_id);
                let old = e.metadata().and_then(|m| m.modified()).is_ok_and(|m| m.elapsed().is_ok_and(|e| e.as_secs() > 7 * 24 * 3600));
                if ours && old {
                    let _ = std::fs::remove_dir_all(e.path());
                }
            }
        }
    }

    // ---- What this machine gives and takes ----

    fn own(&self) -> PathBuf {
        std::fs::canonicalize(&self.home.0).unwrap_or_else(|_| self.home.0.clone())
    }

    /// Changes what others may take from here, and where things from them go.
    pub fn set(&self, share: Option<Vec<String>>, inbox: Option<String>) -> Result<()> {
        let folder = |p: &str| -> Result<PathBuf> {
            ensure!(Path::new(p).is_absolute(), t!("請寫完整路徑", "give a full path"));
            let real = std::fs::canonicalize(p).with_context(|| t!("打不開這個資料夾：{}", "that folder cannot be opened: {}", p))?;
            ensure!(real.is_dir(), t!("這不是資料夾：{}", "that is not a folder: {}", p));
            ensure!(real.parent().is_some(), t!("請選一個資料夾，不要選整顆硬碟", "choose a folder rather than a whole disk"));
            self.not_own(&real)?;
            Ok(real)
        };
        for p in share.iter().flatten() {
            folder(p)?;
        }
        if let Some(p) = inbox.as_deref().filter(|p| !p.is_empty()) {
            ensure!(Path::new(p).is_absolute(), t!("請寫完整路徑", "give a full path"));
            std::fs::create_dir_all(p).with_context(|| t!("不能建立資料夾 {}", "cannot make the folder {}", p))?;
            folder(p)?;
        }
        self.home.update(|c| {
            if let Some(mut s) = share {
                s.sort();
                s.dedup();
                c.share = s;
            }
            if let Some(i) = inbox {
                c.inbox = i;
            }
            Ok(())
        })
    }

    /// The real path of something that `who` may take from here.
    fn may_take(&self, path: &str, who: &str) -> Result<PathBuf> {
        ensure!(Path::new(path).is_absolute(), t!("請寫完整路徑", "give a full path"));
        let real = std::fs::canonicalize(path);
        // The person here may send whatever they can open themselves.
        if who != self.me() {
            let share = self.home.load()?.share;
            let open = real.as_ref().is_ok_and(|r| share.iter().filter_map(|s| std::fs::canonicalize(s).ok()).any(|s| r.starts_with(s)));
            // The same words whether it is there or not.
            ensure!(open, t!("那台沒有開放這個位置：{}", "that computer has not opened this place to others: {}", path));
        }
        let real = real.with_context(|| t!("找不到 {}", "{} was not found", path))?;
        self.not_own(&real)?;
        Ok(real)
    }

    /// Also when one comes to it by a network name or another name of the disk.
    fn not_own(&self, real: &Path) -> Result<()> {
        let own = real.starts_with(self.own()) || real.ancestors().any(|a| a.join(OWN).exists());
        ensure!(!own, t!("這是 masterbrain 自己的資料夾，裡面有鑰匙", "that is masterbrain's own folder, which holds its keys"));
        Ok(())
    }

    fn inbox(&self, by: &str) -> Result<PathBuf> {
        let set = self.home.load()?.inbox;
        let dir = if set.is_empty() && by == self.me() { usual_inbox() } else { set };
        ensure!(
            !dir.is_empty(),
            t!("那台沒有設定收件資料夾。到它自己的頁面，在「檔案」選一個", "that computer takes no files yet. Choose a folder for them on its own page, under Files")
        );
        std::fs::create_dir_all(&dir).with_context(|| dir.clone())?;
        Ok(std::fs::canonicalize(&dir)?)
    }

    fn look(&self, path: &str, who: &str) -> Result<Listing> {
        if path.is_empty() {
            let items = if who == self.me() {
                crate::disks::folders(&self.home, "")?.folders.into_iter().map(|f| Item { name: f.name, path: f.path, dir: true, size: 0 }).collect()
            } else {
                self.home.load()?.share.into_iter().map(|p| Item { name: p.clone(), path: p, dir: true, size: 0 }).collect()
            };
            return Ok(Listing { items, ..Default::default() });
        }
        let dir = self.may_take(path, who)?;
        let up = dir.parent().map(plain).filter(|p| self.may_take(p, who).is_ok());
        let mut items: Vec<Item> = std::fs::read_dir(&dir)?
            .flatten()
            .filter_map(|e| {
                let (name, kind) = (e.file_name().into_string().ok()?, e.file_type().ok()?);
                let shown = kind.is_dir() || kind.is_file();
                let size = if kind.is_file() { e.metadata().map_or(0, |m| m.len()) } else { 0 };
                shown.then(|| Item { path: plain(&e.path()), name, dir: kind.is_dir(), size })
            })
            .collect();
        items.sort_by_key(|i| (!i.dir, i.name.to_lowercase()));
        let more = items.len() > 1000;
        items.truncate(1000);
        // At the top of what is open, one step up is the list of what is open.
        Ok(Listing { path: plain(&dir), up: Some(up.unwrap_or_default()), items, more })
    }

    fn measure(&self, path: &str, who: &str, along: Along) -> Result<FileSay> {
        // The backups are not cut short: the person is to see every one of them.
        let (files, mut m) = walk(&self.may_take(path, who)?, &self.own(), along.only_if(who == self.me()))?;
        m.held.truncate(200);
        m.left.truncate(200);
        Ok(FileSay::Measured { path: m.path, name: m.name, single: m.single, files, held: m.held, backups: m.backups, left: m.left })
    }

    // ---- Requests from other machines, and from this one ----

    /// For a machine that is not the host, which has nothing else to answer.
    pub async fn listen(self: Arc<Self>, desktop: Arc<Desktop>) {
        let slots = Arc::new(tokio::sync::Semaphore::new(32));
        while let Some(incoming) = self.ep.accept().await {
            let Ok(slot) = slots.clone().try_acquire_owned() else {
                incoming.refuse();
                continue;
            };
            let (me, desktop) = (self.clone(), desktop.clone());
            tokio::spawn(async move {
                let _slot = slot;
                if let Ok(Ok(conn)) = timeout(Duration::from_secs(20), incoming).await {
                    if conn.alpn() == ALPN_DESKTOP { desktop.serve(conn).await } else { me.serve(conn).await }
                }
            });
        }
    }

    /// Answers one machine until it leaves. Its key was proven in the handshake.
    pub async fn serve(self: Arc<Self>, conn: Connection) {
        let who = conn.remote_id().to_string();
        {
            let mut guests = self.guests.lock().unwrap();
            let n = guests.entry(who.clone()).or_default();
            if *n >= CONNECTIONS {
                conn.close(503u32.into(), b"busy");
                return;
            }
            *n += 1;
        }
        self.clone().attend(&who, conn).await;
        let mut guests = self.guests.lock().unwrap();
        if let Some(n) = guests.get_mut(&who) {
            *n -= 1;
            if *n == 0 {
                guests.remove(&who);
            }
        }
    }

    async fn attend(self: Arc<Self>, who: &str, conn: Connection) {
        loop {
            // Looked at again each time, as it may have been removed meanwhile.
            if conn.alpn() != ALPN_FILES || !self.trust.get().is_ok_and(|r| r.members.contains_key(who)) {
                conn.close(403u32.into(), b"not paired");
                return;
            }
            let Ok((tx, rx)) = conn.accept_bi().await else { return };
            let (me, who) = (self.clone(), who.to_string());
            tokio::spawn(async move { me.request(&who, tx, rx).await });
        }
    }

    async fn request(self: Arc<Self>, who: &str, mut tx: SendStream, mut rx: RecvStream) {
        let Ok(Ok(ask)) = timeout(Duration::from_secs(30), read_small::<FileAsk>(&mut rx)).await else { return };
        let result = match ask {
            FileAsk::Carry { note } => match self.let_in(who, &note).await {
                Ok(Ok((c, stop, turn))) => return self.other_end(c, &note.by, &mut tx, &mut rx, stop, turn).await,
                Ok(Err(place)) => Ok(FileSay::There { place }),
                Err(e) => Err(e),
            },
            ask => self.answer(who, ask).await,
        };
        let _ = say(&mut tx, &result.unwrap_or_else(|e| FileSay::Error { message: format!("{e:#}") })).await;
    }

    /// Everything but the files themselves.
    pub async fn answer(self: &Arc<Self>, who: &str, ask: FileAsk) -> Result<FileSay> {
        let rules = self.trust.get()?;
        ensure!(rules.members.contains_key(who), not_paired());
        ensure!(rules.owner(who), t!("只有指揮電腦能做這件事", "only a control computer may do this"));
        let (me, by) = (self.clone(), who.to_string());
        match ask {
            FileAsk::Look { path } => Ok(FileSay::Listing { listing: tokio::task::spawn_blocking(move || me.look(&path, &by)).await?? }),
            FileAsk::Measure { path, anyway, backups } => {
                tokio::task::spawn_blocking(move || me.measure(&path, &by, Along::wanted(anyway, backups))).await?
            }
            FileAsk::Start { note, peer } => {
                ensure!(note.by == who, "signed by another machine");
                let c = self.check(&note)?;
                ensure!(self.caller(&c, &note.by)? == (self.me().as_str(), peer.id.as_str()), "that is another machine");
                let (stop, turn) = self.begin(&c, &note.by).await?;
                tokio::spawn(async move { me.run(c, note, peer, stop, turn).await });
                Ok(FileSay::Ok)
            }
            FileAsk::Progress => {
                let going = self.going.lock().unwrap();
                Ok(FileSay::Progress { all: going.values().filter(|g| g.by == who).map(|g| g.now.clone()).collect() })
            }
            FileAsk::Stop { id, turn } => {
                ensure!(valid_id(&id), "bad id");
                // Also for one that is not going on just now, or the other end could go on with it.
                self.record(OFF, |all: &mut Vec<(String, u64, u64)>| all.push((id.clone(), now(), turn)))?;
                if let Some(g) = self.going.lock().unwrap().get(&id).filter(|g| g.by == who) {
                    g.stop.send_replace(true);
                }
                Ok(FileSay::Ok)
            }
            FileAsk::Carry { .. } => bail!("handled elsewhere"),
        }
    }

    /// Reads what a control computer has signed, and checks all that both ends can.
    pub fn check(&self, note: &Signed) -> Result<Carry> {
        let rules = self.trust.get()?;
        ensure!(note.body.len() <= 64 * 1024, "too much at once");
        ensure!(rules.owner(&note.by), t!("只有指揮電腦能傳檔案", "only a control computer may send files"));
        let c: Carry = note.open()?;
        ensure!(c.group == rules.group && valid_id(&c.id), "that is for another group of machines");
        ensure!(c.from != c.to && rules.members.contains_key(&c.from) && rules.members.contains_key(&c.to), "no such device");
        ensure!(!c.name.contains('/') && can_go(&c.name), "bad name {:?}", c.name);
        let off: Vec<(String, u64, u64)> = read_json(&self.home.path(OFF))?.unwrap_or_default();
        ensure!(!off.iter().any(|(id, _, turn)| *id == c.id && *turn >= c.turn), t!("這次傳送已經停止", "this transfer was stopped"));
        ensure!(
            c.at <= now() + CLOCK_SLACK && now() <= c.at + LIFETIME,
            t!(
                "這次傳檔案是兩天前核准的（或兩台電腦的時間差太多），請重新傳一次",
                "this was approved more than two days ago, or the clocks of the two machines differ too much; send it again"
            )
        );
        Ok(c)
    }

    /// Which end connects, and which is connected to. The host can always be found, and
    /// the control computer that signed it is not always easy to reach.
    fn caller<'a>(&self, c: &'a Carry, by: &str) -> Result<(&'a str, &'a str)> {
        let host = self.trust.get()?.host;
        let from_calls = c.to == host || (c.from != host && c.from == by);
        Ok(if from_calls { (c.from.as_str(), c.to.as_str()) } else { (c.to.as_str(), c.from.as_str()) })
    }

    /// Adds to one of the lists that say which notes count no more. What is on them is
    /// kept until the notes are too old anyway.
    fn record<T: Serialize + serde::de::DeserializeOwned>(&self, file: &str, f: impl FnOnce(&mut Vec<(String, u64, T)>)) -> Result<()> {
        static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
        let _guard = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
        let mut all: Vec<(String, u64, T)> = read_json(&self.home.path(file))?.unwrap_or_default();
        all.retain(|(_, at, _)| now().saturating_sub(*at) < LIFETIME + 2 * CLOCK_SLACK);
        f(&mut all);
        write_json(&self.home.path(file), &all)
    }

    /// What has arrived here lately: its id, when, and where it was put.
    fn taken(&self) -> Vec<(String, u64, String)> {
        read_json(&self.home.path(TAKEN)).ok().flatten().unwrap_or_default()
    }

    // ---- One transfer ----

    /// Puts it on the list, after an earlier attempt at the same one has ended.
    async fn begin(&self, c: &Carry, by: &str) -> Result<(watch::Receiver<bool>, u64)> {
        for _ in 0..100 {
            {
                let mut going = self.going.lock().unwrap();
                match going.get(&c.id) {
                    Some(g) if !g.now.over() => {
                        g.stop.send_replace(true);
                    }
                    _ => {
                        going.retain(|_, g| !g.now.over() || now() - g.now.at < 7 * 24 * 3600);
                        let ((stop, rx), turn) = (watch::channel(false), rand::random());
                        going.insert(c.id.clone(), Going { now: Moving::new(c), by: by.into(), stop, turn });
                        return Ok((rx, turn));
                    }
                }
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        bail!("it is still going on")
    }

    /// Waits for a reason to end it: the person stops it, one of those who are in it no
    /// longer belongs here, the yes is too old, or the other end does nothing.
    async fn called_off(&self, c: &Carry, by: &str, mut stop: watch::Receiver<bool>) -> Error {
        let (mut moved, mut before) = (Instant::now(), 0);
        loop {
            let gone = self.trust.get().is_ok_and(|r| !r.owner(by) || !r.members.contains_key(&c.from) || !r.members.contains_key(&c.to));
            if gone || *stop.borrow_and_update() {
                return stuck("stopped");
            }
            if now() > c.at + LIFETIME + CLOCK_SLACK {
                return stuck(t!("兩天內沒有傳完。按「繼續傳」可以接著傳", "it did not get done within two days; it can be told to go on"));
            }
            let done = self.done(&c.id);
            if done != before {
                (moved, before) = (Instant::now(), done);
            }
            if moved.elapsed() > STILL {
                return anyhow!(t!("另一台電腦沒有反應", "the other computer does not respond"));
            }
            if matches!(timeout(Duration::from_secs(5), stop.changed()).await, Ok(Err(_))) {
                return stuck("stopped");
            }
        }
    }

    fn done(&self, id: &str) -> u64 {
        self.going.lock().unwrap().get(id).map_or(0, |g| g.now.done)
    }

    fn note(&self, id: &str, turn: u64, f: impl FnOnce(&mut Moving)) {
        if let Some(g) = self.going.lock().unwrap().get_mut(id).filter(|g| g.turn == turn) {
            f(&mut g.now);
        }
    }

    fn ended(&self, id: &str, turn: u64, r: &Result<()>, by_person: bool) {
        self.note(id, turn, |m| match r {
            Ok(()) => (m.state, m.done, m.error) = ("done".into(), m.bytes, String::new()),
            Err(_) if by_person => m.state = "stopped".into(),
            Err(e) => (m.state, m.error) = ("failed".into(), format!("{e:#}")),
        });
    }

    /// At the end that connects. Goes on by itself after a break.
    async fn run(self: Arc<Self>, c: Carry, note: Signed, peer: HostAddr, stop: watch::Receiver<bool>, turn: u64) {
        let _ends = Ends(&self, &c.id, turn);
        let (mut last, mut before) = (Instant::now(), 0);
        let r = loop {
            let r = tokio::select! {
                r = self.once(&c, &note, &peer, turn) => r,
                e = self.called_off(&c, &note.by, stop.clone()) => Err(e),
            };
            let Err(e) = r else { break Ok(()) };
            let done = self.done(&c.id);
            if done != before {
                (last, before) = (Instant::now(), done);
            }
            if e.downcast_ref::<Stuck>().is_some() || last.elapsed() > PATIENCE {
                break Err(e);
            }
            self.note(&c.id, turn, |m| m.state = "waiting".into());
            tokio::select! {
                () = tokio::time::sleep(Duration::from_secs(5)) => {}
                _ = self.called_off(&c, &note.by, stop.clone()) => {}
            }
        };
        let by_person = *stop.borrow();
        self.ended(&c.id, turn, &r, by_person);
    }

    async fn once(&self, c: &Carry, note: &Signed, peer: &HostAddr, turn: u64) -> Result<()> {
        let conn = timeout(Duration::from_secs(25), self.ep.connect(addr_of_text(peer)?, ALPN_FILES))
            .await
            .ok()
            .and_then(Result::ok)
            .context(t!("連不上另一台電腦", "the other computer cannot be reached"))?;
        let r = async {
            let (mut tx, mut rx) = conn.open_bi().await?;
            write_msg(&mut tx, &FileAsk::Carry { note: note.clone() }).await?;
            match read_small::<FileSay>(&mut rx).await? {
                FileSay::Ok => {}
                FileSay::There { place } => {
                    self.note(&c.id, turn, |m| m.place = place);
                    return Ok(());
                }
                FileSay::Error { message } => return Err(stuck(message)),
                _ => bail!("unexpected reply"),
            }
            self.note(&c.id, turn, |m| m.state = "going".into());
            self.carry(c, &note.by, &mut tx, &mut rx, turn).await
        }
        .await;
        conn.close(0u32.into(), b"done");
        r
    }

    /// Whether the machine that called may go on with this, or where it is if all has arrived before.
    async fn let_in(&self, who: &str, note: &Signed) -> Result<std::result::Result<(Carry, watch::Receiver<bool>, u64), String>> {
        let c = self.check(note)?;
        ensure!(self.caller(&c, &note.by)? == (who, self.me().as_str()), "that is for other machines");
        if c.to == self.me()
            && let Some((_, _, place)) = self.taken().into_iter().find(|(id, ..)| *id == c.id)
        {
            return Ok(Err(place));
        }
        let (stop, turn) = self.begin(&c, &note.by).await?;
        Ok(Ok((c, stop, turn)))
    }

    /// At the end that was connected to. Only the one that called tries again, and an
    /// end in the middle of a file is not explained, as that could pass for a part of it.
    async fn other_end(&self, c: Carry, by: &str, tx: &mut SendStream, rx: &mut RecvStream, stop: watch::Receiver<bool>, turn: u64) {
        let _ends = Ends(self, &c.id, turn);
        let work = async {
            write_msg(tx, &FileSay::Ok).await?;
            self.carry(&c, by, tx, rx, turn).await
        };
        let r = tokio::select! {
            r = work => r,
            e = self.called_off(&c, by, stop.clone()) => Err(e),
        };
        let r = r.map_err(|e| {
            let known = e.downcast_ref::<Stuck>().is_some();
            if known { e } else { stuck(t!("連線斷了。另一台會自己再試", "the connection broke; the other computer tries again by itself")) }
        });
        let by_person = *stop.borrow();
        self.ended(&c.id, turn, &r, by_person);
    }

    async fn carry(&self, c: &Carry, by: &str, tx: &mut SendStream, rx: &mut RecvStream, turn: u64) -> Result<()> {
        if c.from == self.me() {
            let r = self.give(c, by, tx, rx, turn).await;
            let Err(e) = r else { return Ok(()) };
            if e.downcast_ref::<Stuck>().is_some() {
                // The other end is told why, in place of the next piece.
                let _ = tx.write_u32(NO_MORE).await;
                let _ = say(tx, &FileSay::Error { message: format!("{e:#}") }).await;
                return Err(e);
            }
            // It may have said why it takes no more.
            match timeout(Duration::from_secs(5), read_small::<FileSay>(rx)).await {
                Ok(Ok(FileSay::Error { message })) => Err(stuck(message)),
                _ => Err(e),
            }
        } else {
            let r = self.take(c, by, tx, rx, turn).await;
            let last = match &r {
                Ok(place) => FileSay::There { place: place.clone() },
                Err(e) => FileSay::Error { message: format!("{e:#}") },
            };
            if r.as_ref().err().is_none_or(|e| e.downcast_ref::<Stuck>().is_some()) {
                let _ = say(tx, &last).await;
            }
            r.map(|place| self.note(&c.id, turn, |m| m.place = place))
        }
    }

    async fn give(&self, c: &Carry, by: &str, tx: &mut SendStream, rx: &mut RecvStream, turn: u64) -> Result<()> {
        let root = self.may_take(&c.path, by).map_err(stuck)?;
        let (from, own, along) = (root.clone(), self.own(), Along::wanted(c.anyway, c.backups).only_if(by == self.me()));
        let list = tokio::task::spawn_blocking(move || walk(&from, &own, along)).await?.map_err(stuck)?.0;
        if hash_of(&list)? != c.list {
            return Err(stuck(t!("核准之後，裡面的檔案改過了。請重新傳一次", "files in it have changed since this was approved; send it again")));
        }
        // A zero says that the list comes, where a reason could have come.
        tx.write_u32(0).await?;
        write_msg(tx, &list).await?;
        let have = match read_up_to::<FileSay>(rx, 2 * 1024 * 1024).await? {
            FileSay::Have { of } if of.len() == list.len() => of,
            FileSay::There { place } => {
                self.note(&c.id, turn, |m| m.place = place);
                return Ok(());
            }
            FileSay::Error { message } => return Err(stuck(message)),
            _ => bail!("unexpected reply"),
        };
        self.note(&c.id, turn, |m| m.done = 0);
        let mut buf = vec![0u8; CHUNK];
        for (e, have) in list.iter().zip(have) {
            let path = if c.single { root.clone() } else { root.join(e.path.replace('/', std::path::MAIN_SEPARATOR_STR)) };
            let changed = || stuck(t!("傳到一半，{} 改過了。請重新傳一次", "{} changed while it was being sent; send it again", e.path));
            // Still the file that was listed, and not a link that took its place.
            let real = std::fs::canonicalize(&path).map_err(|_| changed())?;
            if !real.starts_with(&root) {
                return Err(changed());
            }
            let mut f = tokio::fs::File::open(&real).await.map_err(|x| stuck(format!("{}: {x}", e.path)))?;
            let mut hash = Sha256::new();
            let mut at = 0u64;
            while at < e.size {
                // What the other end has already is read again, for the hash.
                let edge = if at < have { have.min(e.size) } else { e.size };
                let want = (edge - at).min(CHUNK as u64) as usize;
                let n = f.read(&mut buf[..want]).await.map_err(|x| stuck(format!("{}: {x}", e.path)))?;
                if n == 0 {
                    return Err(changed());
                }
                hash.update(&buf[..n]);
                if at >= have {
                    tx.write_u32(n as u32).await?;
                    tx.write_all(&buf[..n]).await?;
                }
                at += n as u64;
                self.note(&c.id, turn, |m| m.done += n as u64);
            }
            // Something may have been added at its end, or written into its middle.
            let is = f.metadata().await.map_err(|x| stuck(format!("{}: {x}", e.path)))?;
            if is.len() != e.size || seconds(is.modified()) != e.at {
                return Err(changed());
            }
            tx.write_u32(0).await?;
            tx.write_all(&hash.finalize()).await?;
        }
        match read_small::<FileSay>(rx).await? {
            FileSay::There { place } => {
                self.note(&c.id, turn, |m| m.place = place);
                Ok(())
            }
            FileSay::Error { message } => Err(stuck(message)),
            _ => bail!("unexpected reply"),
        }
    }

    /// Says where it was put.
    async fn take(&self, c: &Carry, by: &str, tx: &mut SendStream, rx: &mut RecvStream, turn: u64) -> Result<String> {
        // Asked for once more after it was all here.
        if let Some((_, _, place)) = self.taken().into_iter().find(|(id, ..)| *id == c.id) {
            return Ok(place);
        }
        let inbox = self.inbox(by).map_err(stuck)?;
        Self::go_on(rx.read_u32().await?, rx).await?;
        let list: Vec<Entry> = read_msg(rx).await?;
        let total: u64 = list.iter().map(|e| e.size).fold(0, u64::saturating_add);
        if hash_of(&list)? != c.list || list.len() as u64 != c.count || total != c.bytes || !fine(&list, c.single) || list.is_empty() {
            return Err(stuck(t!("收到的清單和核准的不一樣", "the list is not the one that was approved")));
        }
        let part = inbox.join(format!("{PART}{}", c.id));
        std::fs::create_dir_all(&part).map_err(stuck)?;
        let (mut have, mut new) = (vec![], vec![]);
        for e in &list {
            let len = std::fs::symlink_metadata(safe_join(&part, &e.path).map_err(stuck)?).ok().map(|m| m.len());
            new.push(len.is_none());
            have.push(len.filter(|l| *l <= e.size).unwrap_or(0));
        }
        let need = (total - have.iter().sum::<u64>()) / 1024 / 1024;
        let free = crate::sys::disk_free(&inbox);
        // Zero is what a folder on the network says.
        if free > 0 && need + 1024 > free {
            return Err(stuck(t!("收件的硬碟空間不夠：要 {} MB，剩 {} MB", "not enough room on the disk it goes to: {} MB needed, {} MB free", need, free)));
        }
        write_msg(tx, &FileSay::Have { of: have.clone() }).await?;
        self.note(&c.id, turn, |m| m.done = 0);
        let mut buf = vec![0u8; CHUNK];
        for ((e, have), new) in list.iter().zip(have).zip(new) {
            let path = safe_join(&part, &e.path).map_err(stuck)?;
            let bad = |x: std::io::Error| stuck(format!("{}: {x}", e.path));
            std::fs::create_dir_all(path.parent().unwrap_or(&part)).map_err(bad)?;
            // One that was not there a moment ago and is now has another name on the list
            // that this disk takes for the same.
            let mut f = tokio::fs::OpenOptions::new().read(true).write(true).create_new(new).open(&path).await.map_err(bad)?;
            let (mut hash, mut at) = (Sha256::new(), 0u64);
            while at < have {
                let want = (have - at).min(CHUNK as u64) as usize;
                let n = f.read(&mut buf[..want]).await.map_err(bad)?;
                ensure!(n > 0, "{} got shorter", e.path);
                hash.update(&buf[..n]);
                at += n as u64;
                self.note(&c.id, turn, |m| m.done += n as u64);
            }
            f.set_len(have).await.map_err(bad)?;
            f.seek(std::io::SeekFrom::Start(have)).await.map_err(bad)?;
            loop {
                let n = rx.read_u32().await?;
                if n == 0 {
                    break;
                }
                Self::go_on(n, rx).await?;
                let n = n as usize;
                if n > CHUNK || at + n as u64 > e.size {
                    return Err(stuck("more came than was approved"));
                }
                rx.read_exact(&mut buf[..n]).await.map_err(|x| anyhow!("{x}"))?;
                f.write_all(&buf[..n]).await.map_err(bad)?;
                hash.update(&buf[..n]);
                at += n as u64;
                self.note(&c.id, turn, |m| m.done += n as u64);
            }
            f.flush().await.map_err(bad)?;
            let mut theirs = [0u8; 32];
            rx.read_exact(&mut theirs).await.map_err(|x| anyhow!("{x}"))?;
            let f = f.into_std().await;
            if at != e.size || hash.finalize()[..] != theirs {
                drop(f);
                let _ = std::fs::remove_file(&path);
                // Next time it is fetched from its beginning.
                bail!(t!("{} 傳壞了，會重傳", "{} arrived damaged and is sent again", e.path));
            }
            if let Some(at) = UNIX_EPOCH.checked_add(Duration::from_secs(e.at)) {
                let _ = f.set_modified(at);
            }
            // Many small ones would take very long.
            if c.single || e.size > 1024 * 1024 {
                f.sync_all().map_err(bad)?;
            }
        }
        // All of it is here and right. Only now does it get its name.
        let _naming = self.naming.lock().await;
        let place = free_place(&inbox, &c.name, c.single).map_err(stuck)?;
        let whole = if c.single { safe_join(&part, &list[0].path).map_err(stuck)? } else { part.clone() };
        // On Windows a virus scanner may still have its hands on it.
        for n in 1.. {
            match std::fs::rename(&whole, &place) {
                Ok(()) => break,
                Err(e) if n == 20 => {
                    if c.single {
                        let _ = std::fs::remove_file(&place);
                    }
                    return Err(stuck(e));
                }
                Err(_) => tokio::time::sleep(Duration::from_millis(500)).await,
            }
        }
        if c.single {
            let _ = std::fs::remove_dir_all(&part);
        }
        self.record(TAKEN, |all| all.push((c.id.clone(), now(), plain(&place)))).map_err(stuck)?;
        Ok(plain(&place))
    }

    /// Reads the reason if no more comes.
    async fn go_on(n: u32, rx: &mut RecvStream) -> Result<()> {
        if n != NO_MORE {
            return Ok(());
        }
        match read_small::<FileSay>(rx).await? {
            FileSay::Error { message } => Err(stuck(message)),
            _ => bail!("unexpected reply"),
        }
    }

    // ---- At a control computer ----

    async fn on(self: &Arc<Self>, at: &HostAddr, ask: FileAsk) -> Result<FileSay> {
        if at.id == self.me() {
            return self.answer(&at.id, ask).await;
        }
        let away = || t!("連不上那台電腦", "that computer cannot be reached");
        let open = self.conns.lock().unwrap().get(&at.id).filter(|c| c.close_reason().is_none()).cloned();
        let conn = match open {
            Some(c) => c,
            None => {
                let c = timeout(Duration::from_secs(25), self.ep.connect(addr_of_text(at)?, ALPN_FILES)).await.ok().and_then(Result::ok).with_context(away)?;
                self.conns.lock().unwrap().insert(at.id.clone(), c.clone());
                c
            }
        };
        let said = timeout(Duration::from_secs(120), async {
            let (mut tx, mut rx) = conn.open_bi().await?;
            write_msg(&mut tx, &ask).await?;
            tx.shutdown().await?;
            read_msg::<FileSay>(&mut rx).await
        })
        .await;
        match said {
            Ok(Ok(FileSay::Error { message })) => bail!(message),
            Ok(Ok(s)) => Ok(s),
            broken => {
                // The next one connects anew.
                self.conns.lock().unwrap().remove(&at.id);
                match broken {
                    Ok(Err(e)) => bail!("{}: {e:#}", away()),
                    _ => bail!(away()),
                }
            }
        }
    }

    fn machine<'a>(&self, o: &'a Overview, id: &str) -> Result<&'a MachineView> {
        let m = o.machines.iter().find(|m| m.id == id).context("no such device")?;
        ensure!(m.online, t!("{} 現在離線", "{} is offline", m.name));
        ensure!(
            !m.resources.files.at.id.is_empty(),
            t!("{} 或主機要先更新，才能傳檔案", "{} or the host has to be updated before files can be sent", m.name)
        );
        ensure!(m.resources.files.at.id == m.id, "the host gave the address of another machine");
        Ok(m)
    }

    pub async fn look_at(self: &Arc<Self>, o: &Overview, machine: &str, path: &str) -> Result<Listing> {
        match self.on(&self.machine(o, machine)?.resources.files.at, FileAsk::Look { path: path.into() }).await? {
            FileSay::Listing { listing } => Ok(listing),
            _ => bail!("unexpected reply"),
        }
    }

    /// What would be sent, and whether it could be.
    pub async fn weigh(self: &Arc<Self>, o: &Overview, from: &str, to: &str, path: &str, along: Along) -> Result<Measured> {
        let (a, b) = (self.machine(o, from)?, self.machine(o, to)?);
        ensure!(from != to, t!("兩台是同一台電腦", "both are the same computer"));
        ensure!(
            b.resources.files.takes || to == self.me(),
            t!(
                "{} 還不收檔案。到它自己的頁面，在「檔案」選一個收件資料夾",
                "{} takes no files yet. Choose a folder for them on its own page, under Files",
                b.name
            )
        );
        let said = self.on(&a.resources.files.at, FileAsk::Measure { path: path.into(), anyway: along == Along::All, backups: along == Along::Backups }).await?;
        let FileSay::Measured { path, name, single, files, held, backups, left } = said else { bail!("unexpected reply") };
        // Counted here. What another machine says about its list is not taken over.
        ensure!(fine(&files, single) && can_go(&name) && !name.contains('/'), "that computer gave a list that cannot be right");
        ensure!(!path.chars().any(unseen), t!("路徑裡有看不見的字元，不能傳", "there are letters in the path that cannot be seen, so it is not sent"));
        let mut m = Measured { path, name, single, held, backups, left, ..Default::default() };
        m.sum_up(&files)?;
        ensure!(m.count > 0 || !m.held.is_empty(), t!("裡面沒有可以傳的檔案", "there are no files in it that could be sent"));
        Ok(m)
    }

    /// Signs and starts what the person has agreed to. `seen` names what they saw.
    pub async fn send(self: &Arc<Self>, o: &Overview, from: &str, to: &str, path: &str, along: Along, seen: &str) -> Result<String> {
        let m = self.weigh(o, from, to, path, along).await?;
        ensure!(m.seen == seen, t!("檔案剛改過，請再看一次", "the files have just changed; look at them again"));
        ensure!(m.count > 0, t!("裡面沒有可以傳的檔案", "there are no files in it that could be sent"));
        let id: String = (0..10).map(|_| rand::random_range(b'a'..=b'z') as char).collect();
        let along = along.only_if(from == self.me());
        let c = Carry {
            group: self.trust.get()?.group,
            id: id.clone(),
            from: from.into(),
            to: to.into(),
            path: m.path,
            name: m.name,
            single: m.single,
            count: m.count,
            bytes: m.bytes,
            list: m.list,
            anyway: along == Along::All,
            backups: along == Along::Backups,
            turn: 1,
            at: now(),
        };
        let note = Signed::new(&self.key, &c)?;
        self.start(o, &c, &note).await?;
        self.keep(|all| all.push(SentFiles { note, last: Moving::new(&c) }))?;
        Ok(id)
    }

    async fn start(self: &Arc<Self>, o: &Overview, c: &Carry, note: &Signed) -> Result<()> {
        let (caller, other) = self.caller(c, &note.by)?;
        let peer = self.machine(o, other)?.resources.files.at.clone();
        self.on(&self.machine(o, caller)?.resources.files.at, FileAsk::Start { note: note.clone(), peer }).await.map(drop)
    }

    fn keep<T>(&self, f: impl FnOnce(&mut Vec<SentFiles>) -> T) -> Result<T> {
        static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
        let _guard = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
        let mut all: Vec<SentFiles> = read_json(&self.home.path(SENT))?.unwrap_or_default();
        let before = serde_json::to_string(&all)?;
        let out = f(&mut all);
        let extra = all.len().saturating_sub(50);
        all.drain(..extra);
        if serde_json::to_string(&all)? != before {
            write_json(&self.home.path(SENT), &all)?;
        }
        Ok(out)
    }

    /// Goes on with one that failed or was stopped, as the person has just asked for that.
    pub async fn again(self: &Arc<Self>, o: &Overview, id: &str) -> Result<()> {
        let s = self.keep(|all| all.iter().find(|s| s.last.id == id).cloned())?.context("no such transfer")?;
        let c: Carry = s.note.open()?;
        let c = Carry { turn: c.turn + 1, at: now(), ..c };
        let note = Signed::new(&self.key, &c)?;
        self.start(o, &c, &note).await?;
        self.keep(|all| {
            for s in all.iter_mut().filter(|s| s.last.id == id) {
                *s = SentFiles { note: note.clone(), last: Moving::new(&c) };
            }
        })
    }

    pub async fn stop(self: &Arc<Self>, o: &Overview, id: &str) -> Result<()> {
        let s = self.keep(|all| all.iter().find(|s| s.last.id == id).cloned())?.context("no such transfer")?;
        let c: Carry = s.note.open()?;
        let (caller, other) = self.caller(&c, &s.note.by)?;
        // Both, so that neither can go on with it alone.
        // First the one that connects, or it would take the other's no for a failure. But
        // it may not be one that listens.
        let a = timeout(Duration::from_secs(5), self.tell_stop(o, caller, &c)).await.unwrap_or_else(|_| Err(anyhow!("no answer")));
        let b = self.tell_stop(o, other, &c).await;
        if a.is_err() && b.is_ok() {
            // Nobody is there to say how it ended.
            self.keep(|all| {
                for s in all.iter_mut().filter(|s| s.last.id == id && !s.last.over()) {
                    s.last.state = "stopped".into();
                }
            })?;
        }
        a.or(b)
    }

    async fn tell_stop(self: &Arc<Self>, o: &Overview, machine: &str, c: &Carry) -> Result<()> {
        self.on(&self.machine(o, machine)?.resources.files.at, FileAsk::Stop { id: c.id.clone(), turn: c.turn }).await.map(drop)
    }

    /// Those that were started here, and those that go on here for someone else.
    pub async fn all(self: &Arc<Self>, o: &Overview) -> Result<Vec<Moving>> {
        let mut sent = self.keep(|all| all.clone())?;
        let mut asked: HashMap<String, Option<Vec<Moving>>> = HashMap::new();
        for s in sent.iter_mut().filter(|s| !s.last.over()) {
            let c: Carry = s.note.open()?;
            let caller = self.caller(&c, &s.note.by)?.0.to_string();
            if !asked.contains_key(&caller) {
                let said = match self.machine(o, &caller) {
                    Ok(m) => timeout(Duration::from_secs(8), self.on(&m.resources.files.at, FileAsk::Progress)).await.ok().and_then(Result::ok),
                    Err(_) => None,
                };
                asked.insert(caller.clone(), said.and_then(|s| if let FileSay::Progress { all } = s { Some(all) } else { None }));
            }
            match asked.get(&caller).and_then(Option::as_ref) {
                None => s.last.state = "waiting".into(),
                Some(all) => match all.iter().find(|m| m.id == c.id) {
                    Some(m) => {
                        // Only how far it is. What it is about is known here.
                        let short = |t: &str| -> String { t.chars().map(|c| if unseen(c) { ' ' } else { c }).take(1000).collect() };
                        (s.last.state, s.last.done, s.last.error, s.last.place) = (m.state.clone(), m.done, short(&m.error), short(&m.place));
                    }
                    // It has started anew since.
                    None => (s.last.state, s.last.error) = ("failed".into(), t!("masterbrain 在傳到一半時關掉了", "masterbrain was closed half-way")),
                },
            }
        }
        self.keep(|all| {
            for a in all.iter_mut() {
                if let Some(s) = sent.iter().find(|s| s.last.id == a.last.id && s.last.at == a.last.at) {
                    a.last = s.last.clone();
                }
            }
        })?;
        let mut out: Vec<Moving> = sent.into_iter().map(|s| s.last).collect();
        for g in self.going.lock().unwrap().values() {
            if !out.iter().any(|m| m.id == g.now.id) {
                out.push(g.now.clone());
            }
        }
        out.sort_by_key(|m| std::cmp::Reverse(m.at));
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{temp, write};

    #[test]
    fn names_that_some_computer_could_not_have_stay_behind() {
        for n in ["a.txt", "報價/第 1 版.xlsx", ".gitignore", "console.log", "com10.txt"] {
            assert!(can_go(n), "{n}");
        }
        for n in ["", "a:b", "nul", "x/CON.txt", "com1", "a?.txt", "a/../b", "/a", "a.", "a ", "x/.git/hooks", "GIT~1/x", "a\\b", "a\nb", "a\u{202e}fdp.exe"] {
            assert!(!can_go(n), "{n:?}");
        }
    }

    #[test]
    fn a_free_place_is_beside_what_is_there() {
        let d = temp();
        for n in ["a.txt", "a (2).txt", ".env", "folder"] {
            write(d.path(), n, "x");
        }
        for (n, want) in [("a.txt", "a (3).txt"), ("b.txt", "b.txt"), (".env", ".env (2)"), ("folder", "folder (2)")] {
            assert_eq!(free_place(d.path(), n, false).unwrap(), d.path().join(want));
        }
        // For a file the place is taken at once.
        let two = [(); 2].map(|()| free_place(d.path(), "c.txt", true).unwrap());
        assert_eq!(two, ["c.txt", "c (2).txt"].map(|n| d.path().join(n)));
    }

    #[test]
    fn secrets_go_only_when_asked_for() {
        let d = temp();
        for n in ["a.txt", "db/erp.bak", ".ssh/config"] {
            write(d.path(), n, "x");
        }
        let root = std::fs::canonicalize(d.path()).unwrap();
        let (list, m) = walk(&root, Path::new("/none"), Along::Nothing).unwrap();
        assert_eq!((list.len(), m.count, m.held.len()), (1, 1, 2));
        assert_eq!(walk(&root, Path::new("/none"), Along::All).unwrap().1.count, 3);
        // Also when the folder itself is what was named, or one file.
        assert_eq!(walk(&root.join(".ssh"), Path::new("/none"), Along::Nothing).unwrap().1.count, 0);
        let one = walk(&root.join("a.txt"), Path::new("/none"), Along::Nothing).unwrap();
        assert!(one.1.single && one.0[0].path == "a.txt" && one.1.name == "a.txt");
    }

    #[test]
    fn only_what_is_a_backup_goes_as_one() {
        let d = temp();
        for (n, t) in [
            ("a.txt", "x"),
            ("db/erp.bak", "MSSQLBAK and more"),
            ("db/old.BAK", "TAPE and more"),
            ("db/pg.dump", "PGDMP and more"),
            // Called a backup, but not one of a database.
            ("web.config.bak", "password=1"),
            ("empty.bak", ""),
            // One of a database, but where or what it is called says more.
            (".ssh/erp.bak", "MSSQLBAK and more"),
            (".env.bak", "MSSQLBAK and more"),
            ("my.key", "MSSQLBAK and more"),
            // In use rather than a backup.
            ("db/erp.mdf", "x"),
        ] {
            write(d.path(), n, t);
        }
        let root = std::fs::canonicalize(d.path()).unwrap();
        let (list, mut m) = walk(&root, Path::new("/none"), Along::Backups).unwrap();
        assert_eq!(list.iter().map(|e| e.path.as_str()).collect::<Vec<_>>(), ["a.txt", "db/erp.bak", "db/old.BAK", "db/pg.dump"]);
        m.backups.sort();
        assert_eq!(m.backups, ["db/erp.bak", "db/old.BAK", "db/pg.dump"]);
        assert_eq!(m.held.len(), 6, "{:?}", m.held);
        // Not unless they are asked for, and all of them only on the page.
        let (list, m) = walk(&root, Path::new("/none"), Along::Nothing).unwrap();
        assert!(list.len() == 1 && m.backups.is_empty() && m.held.len() == 9);
        assert_eq!(walk(&root, Path::new("/none"), Along::All).unwrap().0.len(), 10);
    }

    #[test]
    fn sizes_are_short() {
        assert_eq!([500, 2048, 5 << 20, 3 << 30].map(size), ["500 B", "2 KB", "5.0 MB", "3.0 GB"]);
    }
}
