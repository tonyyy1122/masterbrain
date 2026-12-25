//! Finding each other without copying a long code.
//!
//! While a pairing code is open, the control computer that made it hands it out in two
//! ways: to anyone on the same network who asks, and to anyone who knows a short
//! number. So the code is no secret from strangers on that network. It only says
//! whom to call. What keeps a stranger out is the check number that both screens
//! show afterwards, see `net::check_number`: it covers the whole code, and someone
//! in between gets one guess in a million before a person looks.
//!
//! While no code is open, a machine that is set up neither listens here nor says
//! anything. One that is not set up asks around while its page is open.

use crate::hub::clean_name;
use crate::net::{self, Code, Setup};
use crate::proto::{ALPN_OFFER, now};
use crate::t;
use anyhow::{Context, Result, anyhow, ensure};
use iroh::{EndpointAddr, SecretKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::net::UdpSocket;
use tokio::time::{Instant, timeout};

/// Where masterbrain asks and answers on the local network.
pub const PORT: u16 = 47_101;
const ASK: &[u8] = b"masterbrain 1: who takes in a new computer?\n";
const HERE: &[u8] = b"masterbrain 1: here\n";
/// A question is at least as long as any answer, so that nobody can use this to
/// send a lot of traffic to someone else by asking in their name.
const ROOM: usize = 1100;
const EVERY: Duration = Duration::from_secs(2);
/// Not heard from for this long: no longer on the list.
const GONE_AFTER: Duration = Duration::from_secs(7);
/// The page has stopped asking what is around.
const NOBODY_LOOKS: Duration = Duration::from_secs(15);

/// What a new computer gets to know: whom to call, and what to show the person.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Offer {
    /// The computer in front of which someone waits to compare the number.
    pub by: String,
    pub host: String,
    /// See `net::Code`.
    pub code: String,
}

impl Offer {
    /// It comes from someone who is not known yet.
    fn checked(self) -> Result<Offer> {
        Code::decode(&self.code)?;
        Ok(Offer { by: clean_name(&self.by), host: clean_name(&self.host), code: self.code })
    }
}

/// Tasks that end when nobody needs them any more.
#[derive(Default)]
pub struct Tasks(pub Vec<tokio::task::JoinHandle<()>>);

impl Drop for Tasks {
    fn drop(&mut self) {
        self.0.iter().for_each(|t| t.abort());
    }
}

// ---- The same network ----

/// The address of everyone, on each network that this machine is on.
fn everyone() -> Vec<Ipv4Addr> {
    let nets = sysinfo::Networks::new_with_refreshed_list();
    let mut all = vec![Ipv4Addr::BROADCAST];
    for ip in nets.iter().flat_map(|(_, n)| n.ip_networks()) {
        if let (std::net::IpAddr::V4(a), 1..=30) = (ip.addr, ip.prefix)
            && !a.is_loopback()
        {
            all.push(Ipv4Addr::from(u32::from(a) | (u32::MAX >> ip.prefix)));
        }
    }
    all.sort();
    all.dedup();
    all
}

/// One socket for asking and for answering.
struct Air {
    socket: UdpSocket,
    /// Whether it got the usual port, where it hears those who do not know it yet.
    usual: bool,
    port: u16,
    to: Vec<Ipv4Addr>,
    looked: Instant,
}

impl Air {
    async fn open(port: u16) -> Result<Air> {
        // If the port is taken, the other side still hears this one and answers it.
        let (socket, usual) = match UdpSocket::bind((Ipv4Addr::UNSPECIFIED, port)).await {
            Ok(s) => (s, true),
            Err(_) => (UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).await?, false),
        };
        socket.set_broadcast(true)?;
        Ok(Air { socket, usual, port, to: Air::targets(port).await, looked: Instant::now() })
    }

    async fn targets(port: u16) -> Vec<Ipv4Addr> {
        // This machine too: someone else may be signed in on it.
        let mut to = vec![Ipv4Addr::LOCALHOST];
        // Tests stay on the machine.
        if port == PORT {
            to.extend(tokio::task::spawn_blocking(everyone).await.unwrap_or_default());
        }
        to
    }

    async fn shout(&mut self, what: &[u8]) {
        // Whoever had the port may be done with it.
        if !self.usual
            && let Ok(s) = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, self.port)).await
            && s.set_broadcast(true).is_ok()
        {
            (self.socket, self.usual) = (s, true);
        }
        if self.looked.elapsed() > Duration::from_secs(20) {
            (self.to, self.looked) = (Air::targets(self.port).await, Instant::now());
        }
        for a in &self.to {
            // One network that is down must not keep it from the others.
            let _ = self.socket.send_to(what, (*a, self.port)).await;
        }
    }

    async fn hear(&self, buf: &mut [u8]) -> Option<(usize, SocketAddr)> {
        match self.socket.recv_from(buf).await {
            Ok(got) => Some(got),
            Err(_) => {
                // Windows reports here that an earlier message found nobody.
                tokio::time::sleep(Duration::from_millis(50)).await;
                None
            }
        }
    }
}

/// Says that this machine is taking in a new one, and answers those who ask.
pub async fn announce(port: u16, offer: Offer) {
    let Ok(body) = serde_json::to_vec(&offer) else { return };
    let say = [HERE, &body].concat();
    if say.len() > ROOM {
        return;
    }
    let mut air = loop {
        match Air::open(port).await {
            Ok(a) => break a,
            Err(_) => tokio::time::sleep(EVERY).await,
        }
    };
    let mut buf = vec![0; 2048];
    let mut tick = tokio::time::interval(EVERY);
    let mut answers = 0;
    loop {
        tokio::select! {
            _ = tick.tick() => {
                answers = 0;
                air.shout(&say).await;
            }
            got = air.hear(&mut buf) => {
                if let Some((n, from)) = got && n >= ROOM && buf[..n].starts_with(ASK) && answers < 100 {
                    answers += 1;
                    let _ = air.socket.send_to(&say, from).await;
                }
            }
        }
    }
}

struct Heard {
    offer: Offer,
    from: SocketAddr,
    at: Instant,
}

/// On a computer that is not set up: who around here is taking in a new one.
#[derive(Default)]
pub struct Looking {
    heard: Mutex<Vec<Heard>>,
    /// When the page last wanted to know, and whether someone is looking.
    wanted: Mutex<(Option<Instant>, bool)>,
}

impl Looking {
    /// What has been found so far. Goes on looking for as long as this is asked.
    pub fn look(self: &Arc<Self>, port: u16) -> Vec<Offer> {
        let start = {
            let mut w = self.wanted.lock().unwrap();
            w.0 = Some(Instant::now());
            !std::mem::replace(&mut w.1, true)
        };
        if start {
            let me = self.clone();
            tokio::spawn(async move { me.run(port).await });
        }
        let mut heard = self.heard.lock().unwrap();
        heard.retain(|h| h.at.elapsed() < GONE_AFTER);
        heard.iter().map(|h| h.offer.clone()).collect()
    }

    /// This machine belongs somewhere now.
    pub fn enough(&self) {
        self.wanted.lock().unwrap().0 = None;
        self.heard.lock().unwrap().clear();
    }

    fn over(&self) -> bool {
        let mut w = self.wanted.lock().unwrap();
        w.1 = w.0.is_some_and(|t| t.elapsed() < NOBODY_LOOKS);
        !w.1
    }

    async fn run(&self, port: u16) {
        let mut question = ASK.to_vec();
        question.resize(ROOM, b' ');
        let mut buf = vec![0; 2048];
        let mut air = None;
        while !self.over() {
            if air.is_none() {
                air = Air::open(port).await.ok();
            }
            let Some(a) = &mut air else {
                tokio::time::sleep(EVERY).await;
                continue;
            };
            a.shout(&question).await;
            let end = Instant::now() + EVERY;
            while let Ok(got) = tokio::time::timeout_at(end, a.hear(&mut buf)).await {
                if let Some((n, from)) = got {
                    self.note(&buf[..n], from);
                }
            }
        }
    }

    fn note(&self, raw: &[u8], from: SocketAddr) {
        let Some(offer) = raw.strip_prefix(HERE).and_then(|b| serde_json::from_slice::<Offer>(b).ok()?.checked().ok()) else { return };
        let mut heard = self.heard.lock().unwrap();
        heard.retain(|h| h.at.elapsed() < GONE_AFTER);
        let (at, room) = (Instant::now(), heard.len() < 12);
        match heard.iter_mut().find(|h| h.offer == offer) {
            // Of two ways to the same machine, keep the one that works from here.
            Some(h) if h.from.ip().is_loopback() || !from.ip().is_loopback() => (h.from, h.at) = (from, at),
            Some(h) => h.at = at,
            // Someone could fill the page with made-up ones.
            None if room => heard.push(Heard { offer, from, at }),
            None => {}
        }
    }

    /// Who handed this code out, and where on this network the host may be besides
    /// what the code says: a machine with many network cards does not know which of
    /// them the others can reach.
    pub fn known(&self, text: &str) -> Option<(Offer, Vec<String>)> {
        let heard = self.heard.lock().unwrap();
        let h = heard.iter().find(|h| h.offer.code == text)?;
        let mut ports: Vec<u16> =
            Code::decode(text).ok()?.host.direct.iter().filter_map(|d| d.parse::<SocketAddr>().ok()).filter(SocketAddr::is_ipv4).map(|s| s.port()).collect();
        ports.dedup();
        Some((h.offer.clone(), ports.into_iter().map(|p| SocketAddr::new(h.from.ip(), p).to_string()).collect()))
    }
}

// ---- Another network ----

/// Nine digits, which are easy to read out and to type on any keyboard.
pub fn new_number() -> String {
    grouped(rand::random_range(0..1_000_000_000))
}

fn grouped(n: u32) -> String {
    format!("{:03} {:03} {:03}", n / 1_000_000, n / 1000 % 1000, n % 1000)
}

/// The number in what the person typed, if that is what it is. The digits from a
/// picture of a host's code are many more.
pub fn read_number(text: &str) -> Result<Option<String>> {
    let digits: String = text.chars().filter(|c| !c.is_whitespace() && *c != '-').map(|c| wide(c).unwrap_or(c)).collect();
    if !(1..=15).contains(&digits.len()) || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return Ok(None);
    }
    ensure!(digits.len() == 9, t!("這個數字要有 9 位，現在有 {} 位", "that number has to have 9 digits, not {}", digits.len()));
    Ok(Some(grouped(digits.parse()?)))
}

/// Chinese and Japanese keyboards can type digits that are as wide as a character.
fn wide(c: char) -> Option<char> {
    char::from_digit(u32::from(c).checked_sub(0xFF10).filter(|n| *n < 10)?, 10)
}

/// The key that a number stands for. Whoever has the number can find the machine
/// that shows it. Slow on purpose: the public half of the key goes to the lookup
/// service, which could otherwise try all numbers until one fits.
fn key_of(number: &str) -> SecretKey {
    let mut d: [u8; 32] = Sha256::digest(format!("masterbrain number 1\n{number}")).into();
    for _ in 0..1 << 19 {
        d = Sha256::new().chain_update(d).chain_update(number).finalize().into();
    }
    SecretKey::from_bytes(&d)
}

/// Can be found by that number, and hands the code to whoever comes. Says so once
/// it can be reached.
pub async fn stand_by(number: String, setup: Setup, offer: Offer, ready: impl FnOnce()) {
    let Ok(key) = tokio::task::spawn_blocking(move || key_of(&number)).await else { return };
    let Ok(ep) = net::desk(key, &setup).await else { return };
    ep.online().await;
    ready();
    // Aborted from outside, and then the endpoint goes with it.
    let slots = Arc::new(tokio::sync::Semaphore::new(8));
    while let Some(incoming) = ep.accept().await {
        let Ok(slot) = slots.clone().try_acquire_owned() else {
            incoming.refuse();
            continue;
        };
        let offer = offer.clone();
        tokio::spawn(async move {
            let _slot = slot;
            let _ = timeout(Duration::from_secs(20), async {
                let conn = incoming.await?;
                let mut tx = conn.open_uni().await?;
                net::write_msg(&mut tx, &offer).await?;
                tx.finish()?;
                conn.closed().await;
                anyhow::Ok(())
            })
            .await;
        });
    }
}

/// Asks the machine that shows this number for its code.
pub async fn fetch(number: &str, setup: &Setup) -> Result<Offer> {
    let not_there = || {
        t!(
            "找不到顯示這個數字的電腦。看一下有沒有打錯，還有那台電腦的「加一台電腦」是不是還開著。",
            "No computer that shows this number was found. Check the digits, and that “Add a computer” is still open there."
        )
    };
    let n = number.to_string();
    let id = tokio::task::spawn_blocking(move || key_of(&n)).await?.public();
    let mut at = EndpointAddr::new(id);
    if !setup.relay.is_empty() && setup.relay != "off" {
        at = at.with_relay_url(net::parse_relay(&setup.relay)?);
    }
    // Under a throwaway key: this machine shows its own only to the host.
    let ep = net::endpoint(SecretKey::generate(), setup, false).await?;
    let got = timeout(Duration::from_secs(30), async {
        let start = now();
        let conn = loop {
            match ep.connect(at.clone(), ALPN_OFFER).await {
                Ok(c) => break c,
                // It may have been put up only a moment ago.
                Err(e) if now() - start > 12 => return Err(anyhow!("{e:#}")),
                Err(_) => tokio::time::sleep(Duration::from_secs(2)).await,
            }
        };
        let offer: Offer = net::read_small(&mut conn.accept_uni().await?).await?;
        conn.close(0u32.into(), b"done");
        offer.checked()
    })
    .await;
    ep.close().await;
    let offer = got.map_err(|_| anyhow!("timeout")).and_then(|r| r).with_context(not_there)?;
    ensure!(!offer.code.is_empty(), not_there());
    Ok(offer)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proto::HostAddr;

    fn offer() -> Offer {
        let host = HostAddr { id: SecretKey::generate().public().to_string(), relay: None, direct: vec!["10.0.0.1:4242".into(), "[::1]:9".into()] };
        let code = Code { host, secret: "11".repeat(16), rule: "22".repeat(32) }.encode().unwrap();
        Offer { by: "laptop".into(), host: "mac".into(), code }
    }

    fn free_port() -> u16 {
        std::net::UdpSocket::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
    }

    #[test]
    fn a_number_is_read_however_it_is_typed() {
        for good in ["482 913 057", "482913057", " 482-913-057\n", "４８２ ９１３ ０５７"] {
            assert_eq!(read_number(good).unwrap().as_deref(), Some("482 913 057"), "{good}");
        }
        assert_eq!(read_number("000000007").unwrap().as_deref(), Some("000 000 007"));
        for short in ["482 913", "482 913 0577"] {
            assert!(read_number(short).is_err(), "{short}");
        }
        for other in ["", "MB2-ABCDEFGHI", "48291305x", "1234 5678 9012 3456\n1234 5678 9012 3456"] {
            assert!(read_number(other).unwrap().is_none(), "{other}");
        }
        assert_eq!(read_number(&new_number()).unwrap().unwrap().len(), 11);
        assert_eq!(key_of("482 913 057").public(), key_of("482 913 057").public());
        assert_ne!(key_of("482 913 057").public(), key_of("482 913 058").public());
    }

    #[test]
    fn everyone_is_the_last_address_of_a_network() {
        assert!(everyone().contains(&Ipv4Addr::BROADCAST));
        assert!(everyone().iter().all(|a| !a.is_loopback()));
    }

    async fn found(l: &Arc<Looking>, port: u16, want: usize) -> Vec<Offer> {
        for _ in 0..100 {
            let v = l.look(port);
            if v.len() == want {
                return v;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("{} instead of {want}", l.look(port).len())
    }

    #[tokio::test]
    async fn machines_on_one_network_find_each_other_whoever_came_first() {
        for looks_first in [true, false] {
            let (port, o, looking) = (free_port(), offer(), Arc::new(Looking::default()));
            if looks_first {
                assert!(looking.look(port).is_empty());
                tokio::time::sleep(Duration::from_millis(300)).await;
            }
            let here = Tasks(vec![tokio::spawn(announce(port, o.clone()))]);
            tokio::time::sleep(Duration::from_millis(200)).await;
            assert_eq!(found(&looking, port, 1).await, [o.clone()]);
            let (who, at) = looking.known(&o.code).unwrap();
            assert_eq!((who, at), (o.clone(), vec!["127.0.0.1:4242".to_string()]));
            assert!(looking.known("MB2-X").is_none());
            // Once the code is closed, it is gone from the list.
            drop(here);
            found(&looking, port, 0).await;
        }
    }

    #[tokio::test]
    async fn only_a_long_question_is_answered_and_only_a_real_code_is_listed() {
        let port = free_port();
        let _here = Tasks(vec![tokio::spawn(announce(port, offer()))]);
        tokio::time::sleep(Duration::from_millis(300)).await;
        let s = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let mut buf = vec![0; 2048];
        s.send_to(ASK, ("127.0.0.1", port)).await.unwrap();
        s.send_to(&[b' '; ROOM], ("127.0.0.1", port)).await.unwrap();
        assert!(timeout(Duration::from_secs(1), s.recv_from(&mut buf)).await.is_err());
        let mut q = ASK.to_vec();
        q.resize(ROOM, b' ');
        s.send_to(&q, ("127.0.0.1", port)).await.unwrap();
        let (n, _) = timeout(Duration::from_secs(2), s.recv_from(&mut buf)).await.unwrap().unwrap();
        assert!(n <= ROOM);

        let (l, from) = (Looking::default(), "192.168.1.9:47101".parse().unwrap());
        let say = |o: &Offer| [HERE, &serde_json::to_vec(o).unwrap()].concat();
        l.note(b"noise", from);
        l.note(&say(&Offer { code: "MB2-NOTACODE".into(), ..offer() }), from);
        assert!(l.heard.lock().unwrap().is_empty());
        for _ in 0..50 {
            l.note(&say(&offer()), from);
        }
        assert_eq!(l.heard.lock().unwrap().len(), 12);
    }
}
