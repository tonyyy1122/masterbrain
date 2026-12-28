//! The screen of one of the person's computers, on another one of them.
//!
//! Windows brings both ends of it, its own Remote Desktop, and asks for a Windows
//! account and password as always. What is here only carries the bytes: from a door
//! that a control computer opens to itself, over the encrypted connection between the
//! two, to Remote Desktop on the other. The host only says where that one is.
//!
//! A machine lets this in when it was opened on its own page, and only from a control
//! computer. It leads to Remote Desktop on that machine and nowhere else: the one that
//! asks cannot name a port or an address. Both are looked at again all the while, so
//! that closing it, or removing the other computer, also ends what is going on.

use crate::config::{Config, Home};
use crate::net::{addr_of_text, not_paired, read_small, write_msg};
use crate::powershell::system32;
use crate::proto::*;
use crate::trust::Trust;
use crate::{sys, t};
use anyhow::{Context, Result, bail, ensure};
use iroh::endpoint::{Connection, RecvStream, SendStream};
use iroh::{Endpoint, SecretKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncWriteExt, BufReader, copy_buf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use tokio::time::{sleep, timeout};

/// A door that nobody goes through is shut after this long. Until someone has found
/// their password, or the program has connected anew, it has to stay.
const QUIET: Duration = Duration::from_secs(10 * 60);
/// How often it is looked at whether this is still allowed.
const AGAIN: Duration = Duration::from_secs(2);
/// What one machine may have open here at a time.
const CONNECTIONS: usize = 4;
const STREAMS: u32 = 8;
const PIECE: usize = 64 * 1024;
/// For what is still on its way when one end has left.
const LAST: Duration = Duration::from_secs(5);

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum DesktopAsk {
    /// Whether it would work, before a window opens for it.
    Try,
    /// All that follows is between the two programs.
    Open,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "say", rename_all = "snake_case")]
pub enum DesktopSay {
    Ok,
    Error { message: String },
}

/// Something that is going on, from its start to its end.
struct Going {
    of: Arc<Desktop>,
    /// Whether the other machine came here, rather than this one going there.
    came: bool,
    who: String,
}

impl Drop for Going {
    fn drop(&mut self) {
        let mut all = self.of.going.lock().unwrap();
        if let Some(n) = all.iter().position(|(came, who)| *came == self.came && *who == self.who) {
            all.swap_remove(n);
        }
    }
}

struct Door {
    at: SocketAddr,
    to: HostAddr,
    /// When it was last given to the person or gone through.
    used: Instant,
}

pub struct Desktop {
    home: Home,
    trust: Arc<Trust>,
    me: String,
    ep: Endpoint,
    going: Mutex<Vec<(bool, String)>>,
    /// How many connections each machine has here.
    guests: Mutex<HashMap<String, usize>>,
    /// Connections from here to others.
    conns: Mutex<HashMap<String, Connection>>,
    doors: Mutex<HashMap<String, Door>>,
    stop: watch::Sender<bool>,
    /// Stands in for Remote Desktop, which only Windows has.
    #[cfg(test)]
    pub pretend: Mutex<Option<u16>>,
}

impl Desktop {
    pub fn new(home: Home, trust: Arc<Trust>, key: &SecretKey, ep: Endpoint) -> Arc<Desktop> {
        Arc::new(Desktop {
            home,
            trust,
            me: key.public().to_string(),
            ep,
            going: Default::default(),
            guests: Default::default(),
            conns: Default::default(),
            doors: Default::default(),
            stop: watch::channel(false).0,
            #[cfg(test)]
            pretend: Default::default(),
        })
    }

    pub fn idle(&self) -> bool {
        self.going.lock().unwrap().is_empty()
    }

    /// The machines that have this one's screen just now.
    pub fn watching(&self) -> Vec<String> {
        let who: HashSet<String> = self.going.lock().unwrap().iter().filter(|(came, _)| *came).map(|(_, who)| who.clone()).collect();
        who.into_iter().collect()
    }

    pub fn stop_all(&self) {
        self.stop.send_replace(true);
    }

    fn begin(self: &Arc<Self>, came: bool, who: &str) -> Going {
        self.going.lock().unwrap().push((came, who.to_string()));
        Going { of: self.clone(), came, who: who.to_string() }
    }

    // ---- At the machine that is shown ----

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
        conn.set_max_concurrent_bi_streams(STREAMS.into());
        while self.owner(&who).is_ok() {
            let Ok((tx, rx)) = conn.accept_bi().await else { break };
            let (me, who) = (self.clone(), who.clone());
            tokio::spawn(async move { me.request(&who, tx, rx).await });
        }
        if self.owner(&who).is_err() {
            conn.close(403u32.into(), b"not allowed");
        }
        let mut guests = self.guests.lock().unwrap();
        if let Some(n) = guests.get_mut(&who) {
            *n -= 1;
            if *n == 0 {
                guests.remove(&who);
            }
        }
    }

    fn owner(&self, who: &str) -> Result<()> {
        let rules = self.trust.get()?;
        ensure!(rules.members.contains_key(who), not_paired());
        ensure!(rules.owner(who), t!("只有指揮電腦能做這件事", "only a control computer may do this"));
        Ok(())
    }

    /// Whether this machine may be seen from that one, as things are now.
    fn may(&self, who: &str) -> Result<()> {
        self.owner(who)?;
        ensure!(
            self.home.load()?.desktop,
            t!(
                "那台沒有開放遠端桌面。到它自己的頁面，在「電腦群」點它自己，打開「遠端桌面」",
                "that computer does not let its screen be opened. On its own page, choose it under Computers and turn on Remote Desktop"
            )
        );
        Ok(())
    }

    /// Ends when that is no longer so. Settings that cannot be read for a moment, while
    /// they are being written, are not yet a no.
    async fn still(&self, who: &str) {
        let mut unread = 0;
        while self.owner(who).is_ok() && unread < 3 {
            match self.home.load() {
                Ok(c) if !c.desktop => return,
                Ok(_) => unread = 0,
                Err(_) => unread += 1,
            }
            sleep(AGAIN).await;
        }
    }

    async fn request(self: Arc<Self>, who: &str, mut tx: SendStream, mut rx: RecvStream) {
        let Ok(Ok(ask)) = timeout(Duration::from_secs(30), read_small::<DesktopAsk>(&mut rx)).await else { return };
        // Asked again after this has been let in: what was opened may be closed meanwhile.
        let there = match self.may(who) {
            Ok(()) => self.reach().await,
            Err(e) => Err(e),
        };
        let say = match &there {
            Ok(_) => DesktopSay::Ok,
            Err(e) => DesktopSay::Error { message: format!("{e:#}") },
        };
        if write_msg(&mut tx, &say).await.is_err() {
            return;
        }
        match (ask, there) {
            (DesktopAsk::Open, Ok(near)) => {
                let _going = self.begin(true, who);
                self.carry(near, tx, rx, self.still(who)).await;
            }
            _ => {
                let _ = tx.shutdown().await;
                // The connection may be closed next, and that would lose what is on its way.
                let _ = timeout(Duration::from_secs(10), tx.stopped()).await;
            }
        }
    }

    /// Remote Desktop on this machine. Nothing that the other one says has a part in it.
    async fn reach(&self) -> Result<TcpStream> {
        #[cfg(test)]
        let pretend = *self.pretend.lock().unwrap();
        #[cfg(not(test))]
        let pretend: Option<u16> = None;
        let port = match pretend {
            Some(p) => p,
            None => {
                let found = tokio::task::spawn_blocking(look).await?;
                match found.state {
                    READY => found.port,
                    SHUT => bail!(shut()),
                    POLICY => bail!(t!("那台的 Windows 被原則設定成不准遠端桌面", "a policy on that computer forbids Remote Desktop")),
                    HOME => bail!(t!("那台是 Windows 家用版，沒有可以連入的遠端桌面", "that computer has a Home edition of Windows, which cannot be reached with Remote Desktop")),
                    _ => bail!(t!("只有 Windows 電腦可以這樣打開", "only a computer with Windows can be opened this way")),
                }
            }
        };
        let s = timeout(Duration::from_secs(10), TcpStream::connect((Ipv4Addr::LOCALHOST, port))).await.ok().and_then(std::result::Result::ok).with_context(shut)?;
        let _ = s.set_nodelay(true);
        Ok(s)
    }

    /// Until one end leaves, it is no longer allowed, or masterbrain ends.
    async fn carry(&self, near: TcpStream, mut tx: SendStream, rx: RecvStream, may: impl Future<Output = ()>) {
        let (from, mut to) = near.into_split();
        let there = async {
            let _ = copy_buf(&mut BufReader::with_capacity(PIECE, from), &mut tx).await;
            let _ = tx.shutdown().await;
        };
        let back = async {
            let _ = copy_buf(&mut BufReader::with_capacity(PIECE, rx), &mut to).await;
            let _ = to.shutdown().await;
        };
        // Remote Desktop has no use for half a connection. A program that does not notice
        // that the other end has gone must not keep this one going.
        let both = async {
            tokio::pin!(there, back);
            tokio::select! {
                _ = &mut there => drop(timeout(LAST, back).await),
                _ = &mut back => drop(timeout(LAST, there).await),
            }
        };
        let mut stop = self.stop.subscribe();
        let stopped = async move {
            let _ = stop.wait_for(|s| *s).await;
        };
        tokio::select! {
            _ = both => {}
            _ = may => {}
            _ = stopped => {}
        }
    }

    // ---- At a control computer ----

    /// Whether this one may still go to that one. It is asked here too: a machine that was
    /// removed is not told so, and would go on as before.
    fn mine(&self, id: &str) -> Result<()> {
        self.owner(&self.me)?;
        ensure!(self.trust.get()?.members.contains_key(id), t!("那台電腦不在名單上", "that computer is not on the list"));
        Ok(())
    }

    /// Asks another machine, and leaves the stream open for what follows.
    pub async fn knock(&self, at: &HostAddr, ask: &DesktopAsk) -> Result<(SendStream, RecvStream)> {
        let away = || t!("連不上那台電腦", "that computer cannot be reached");
        let old = self.conns.lock().unwrap().get(&at.id).filter(|c| c.close_reason().is_none()).cloned();
        let mut said = None;
        if let Some(c) = old {
            // One that has gone to sleep and come back does not know this connection any more.
            said = timeout(Duration::from_secs(15), through(&c, ask)).await.ok().and_then(std::result::Result::ok);
        }
        let (tx, rx, say) = match said {
            Some(s) => s,
            None => {
                let c = timeout(Duration::from_secs(25), self.ep.connect(addr_of_text(at)?, ALPN_DESKTOP)).await.ok().and_then(std::result::Result::ok).with_context(away)?;
                self.conns.lock().unwrap().insert(at.id.clone(), c.clone());
                timeout(Duration::from_secs(45), through(&c, ask)).await.ok().with_context(away)?.with_context(away)?
            }
        };
        match say {
            DesktopSay::Ok => Ok((tx, rx)),
            DesktopSay::Error { message } => bail!(message),
        }
    }

    /// Opens a door on this machine that leads to the screen of another one, and says
    /// where it is.
    pub async fn open(self: &Arc<Self>, o: &Overview, id: &str) -> Result<SocketAddr> {
        ensure!(id != self.me, t!("這就是你面前的電腦", "that is the computer in front of you"));
        self.mine(id)?;
        let m = o.machines.iter().find(|m| m.id == id).context("no such device")?;
        ensure!(m.online, t!("{} 現在離線", "{} is offline", m.name));
        let at = &m.resources.files.at;
        ensure!(
            m.resources.desktop.known && !at.id.is_empty(),
            t!("{} 或主機要先更新，才能打開遠端桌面", "{} or the host has to be updated before its screen can be opened", m.name)
        );
        ensure!(at.id == m.id, "the host gave the address of another machine");
        let (mut tx, _) = self.knock(at, &DesktopAsk::Try).await?;
        let _ = tx.shutdown().await;

        let door = |doors: &mut HashMap<String, Door>| {
            doors.get_mut(id).map(|d| {
                (d.used, d.to) = (Instant::now(), at.clone());
                d.at
            })
        };
        if let Some(there) = door(&mut self.doors.lock().unwrap()) {
            return Ok(there);
        }
        let l = match TcpListener::bind((own_place(id), 0)).await {
            Ok(l) => l,
            Err(_) => TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?,
        };
        let there = l.local_addr()?;
        let mut doors = self.doors.lock().unwrap();
        // Pressed twice, the first one counts.
        if let Some(there) = door(&mut doors) {
            return Ok(there);
        }
        doors.insert(id.to_string(), Door { at: there, to: at.clone(), used: Instant::now() });
        drop(doors);
        let (me, id) = (self.clone(), id.to_string());
        tokio::spawn(async move { me.wait(id, l).await });
        Ok(there)
    }

    /// Lets this machine's own programs through the door, until nobody comes any more.
    async fn wait(self: Arc<Self>, id: String, l: TcpListener) {
        let mut stop = self.stop.subscribe();
        loop {
            let came = tokio::select! {
                c = l.accept() => match c {
                    Ok((s, _)) => Some(s),
                    Err(_) => {
                        sleep(Duration::from_secs(1)).await;
                        None
                    }
                },
                _ = sleep(QUIET / 10) => None,
                _ = async { drop(stop.wait_for(|s| *s).await) } => break,
            };
            if self.mine(&id).is_err() {
                break;
            }
            let to = {
                let mut doors = self.doors.lock().unwrap();
                let Some(d) = doors.get_mut(&id) else { break };
                if came.is_some() || self.going.lock().unwrap().iter().any(|(came, who)| !came && *who == id) {
                    d.used = Instant::now();
                }
                if d.used.elapsed() > QUIET {
                    // At once, so that nobody is sent to a door that is about to go.
                    doors.remove(&id);
                    return;
                }
                d.to.clone()
            };
            let Some(near) = came else { continue };
            let me = self.clone();
            tokio::spawn(async move {
                let _going = me.begin(false, &to.id);
                let _ = near.set_nodelay(true);
                // What went wrong was said when the door was opened. Later, the window of
                // Remote Desktop says that the connection is gone.
                if let Ok((tx, rx)) = me.knock(&to, &DesktopAsk::Open).await {
                    let may = async {
                        while me.mine(&to.id).is_ok() {
                            sleep(AGAIN).await;
                        }
                    };
                    me.carry(near, tx, rx, may).await;
                }
            });
        }
        self.doors.lock().unwrap().remove(&id);
    }
}

async fn through(c: &Connection, ask: &DesktopAsk) -> Result<(SendStream, RecvStream, DesktopSay)> {
    let (mut tx, mut rx) = c.open_bi().await?;
    write_msg(&mut tx, ask).await?;
    let say = read_small(&mut rx).await?;
    Ok((tx, rx, say))
}

/// Windows remembers names and certificates by address, so that each computer gets one
/// of its own. All of these lead back to this machine; elsewhere there is only the one.
fn own_place(id: &str) -> Ipv4Addr {
    let h = Sha256::digest(id);
    if cfg!(windows) { Ipv4Addr::new(127, 77, h[0], h[1] % 254 + 1) } else { Ipv4Addr::LOCALHOST }
}

/// Opens Windows' own program for this. False where there is none.
pub fn show(at: SocketAddr) -> Result<bool> {
    if !cfg!(windows) || cfg!(test) {
        return Ok(false);
    }
    sys::quiet(system32().join("mstsc.exe")).arg(format!("/v:{at}")).spawn().context("mstsc.exe")?;
    Ok(true)
}

fn shut() -> String {
    t!(
        "那台的 Windows 還沒打開遠端桌面。它自己的頁面寫了怎麼打開",
        "Remote Desktop is off in Windows on that computer. Its own page says how to turn it on"
    )
}

// ---- What Windows here says ----

const READY: &str = "ready";
const SHUT: &str = "shut";
const POLICY: &str = "policy";
const HOME: &str = "home";
const NONE: &str = "none";

#[derive(Clone, Copy)]
struct Found {
    state: &'static str,
    port: u16,
}

static SEEN: Mutex<Option<(Instant, Found)>> = Mutex::new(None);

/// For the page and the other machines. Not looked up each time that it is told.
pub fn view(c: &Config) -> DesktopView {
    let mut seen = SEEN.lock().unwrap();
    let found = match *seen {
        Some((at, f)) if at.elapsed() < Duration::from_secs(60) => f,
        _ => {
            let f = look();
            *seen = Some((Instant::now(), f));
            f
        }
    };
    DesktopView { known: true, on: c.desktop, state: found.state.into() }
}

pub fn recheck() {
    *SEEN.lock().unwrap() = None;
}

fn look() -> Found {
    if !cfg!(windows) {
        return Found { state: NONE, port: 0 };
    }
    const SERVER: &str = r"HKLM\SYSTEM\CurrentControlSet\Control\Terminal Server";
    let ask = |key: &str, name: &str| {
        let out = sys::quiet(system32().join("reg.exe")).args(["query", key, "/v", name]).output().ok()?;
        value(&String::from_utf8_lossy(&out.stdout), name)
    };
    let service = sys::quiet(system32().join("sc.exe")).args(["query", "TermService"]).output();
    judge(
        ask(r"HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion", "EditionID"),
        ask(r"HKLM\SOFTWARE\Policies\Microsoft\Windows NT\Terminal Services", "fDenyTSConnections"),
        ask(SERVER, "fDenyTSConnections"),
        service.is_ok_and(|o| String::from_utf8_lossy(&o.stdout).contains("RUNNING")),
        ask(&format!(r"{SERVER}\WinStations\RDP-Tcp"), "PortNumber"),
    )
}

/// `runs`: allowed is not enough, its service has to run as well.
fn judge(edition: Option<String>, policy: Option<String>, deny: Option<String>, runs: bool, port: Option<String>) -> Found {
    let number = |v: Option<String>| v.and_then(|v| u32::from_str_radix(v.strip_prefix("0x")?, 16).ok());
    // What a company has laid down goes before what was chosen here.
    let state = match (edition, number(policy), number(deny)) {
        // Home is called Core, with some letters after it in some countries.
        (Some(e), ..) if e.starts_with("Core") => HOME,
        (_, Some(1..), _) => POLICY,
        (_, Some(0), _) | (_, None, Some(0)) if runs => READY,
        _ => SHUT,
    };
    Found { state, port: number(port).and_then(|p| u16::try_from(p).ok()).filter(|p| *p != 0).unwrap_or(3389) }
}

/// One value out of what reg.exe says: its name, its type and what it is.
fn value(said: &str, name: &str) -> Option<String> {
    said.lines().find_map(|l| {
        let mut words = l.split_whitespace();
        (words.next()?.eq_ignore_ascii_case(name) && words.next()?.starts_with("REG_")).then(|| words.next().unwrap_or_default().to_string())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_windows_says_is_understood() {
        let said = "\r\nHKEY_LOCAL_MACHINE\\SYSTEM\\CurrentControlSet\\Control\\Terminal Server\r\n    fDenyTSConnections    REG_DWORD    0x1\r\n\r\n";
        assert_eq!(value(said, "fDenyTSConnections").as_deref(), Some("0x1"));
        assert_eq!(value(said, "PortNumber"), None);
        let judged = |e: &str, d: Option<&str>, p: Option<&str>| {
            let f = judge(Some(e.into()), None, d.map(Into::into), true, p.map(Into::into));
            (f.state, f.port)
        };
        let by_policy = |p: &str, d: &str, runs| judge(Some("Professional".into()), Some(p.into()), Some(d.into()), runs, None).state;
        assert_eq!((by_policy("0x1", "0x0", true), by_policy("0x0", "0x1", true)), (POLICY, READY));
        // Allowed, but its service is not there to answer.
        assert_eq!(by_policy("0x0", "0x0", false), SHUT);
        assert_eq!(judged("Professional", Some("0x0"), Some("0xd3d")), (READY, 3389));
        assert_eq!(judged("Professional", Some("0x0"), Some("0xd3e")), (READY, 3390));
        assert_eq!(judged("Professional", Some("0x1"), None), (SHUT, 3389));
        // What cannot be read counts as shut.
        assert_eq!(judged("Enterprise", None, Some("?")), (SHUT, 3389));
        assert_eq!(judged("CoreSingleLanguage", Some("0x0"), None), (HOME, 3389));
    }
}
