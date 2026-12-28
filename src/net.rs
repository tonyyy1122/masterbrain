//! Reaching the host from anywhere.
//!
//! iroh finds a machine by its key, goes straight to it when the networks allow,
//! and otherwise passes through a relay that only sees encrypted traffic. All of
//! iroh is behind `Link`, so the rest of the program does not know about it.

use crate::blobs::Store;
use crate::hub::Hub;
use crate::proto::{ALPN_DESKTOP, ALPN_FILES, ALPN_MAIN, ALPN_OFFER, ALPN_PAIR, ALPN_PHONE, HostAddr, PairRequest, Reply, Request, Signed, now};
use crate::t;
use crate::trust::{Rules, sha};
use anyhow::{Context, Result, anyhow, bail, ensure};
use iroh::endpoint::{Connection, QuicTransportConfig, presets};
use iroh::{Endpoint, EndpointAddr, EndpointId, RelayMode, RelayProtocolVersion, RelayUrl, SecretKey, Watcher};
use serde::{Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::time::timeout;

pub type Tx = Box<dyn AsyncWrite + Send + Unpin>;
pub type Rx = Box<dyn AsyncRead + Send + Unpin>;

const MAX_MESSAGE: u32 = 64 * 1024 * 1024;

pub async fn write_msg<T: Serialize>(w: &mut (impl AsyncWrite + Unpin), msg: &T) -> Result<()> {
    let raw = serde_json::to_vec(msg)?;
    ensure!(raw.len() as u64 <= u64::from(MAX_MESSAGE), "message too large");
    w.write_u32(raw.len() as u32).await?;
    w.write_all(&raw).await?;
    w.flush().await?;
    Ok(())
}

pub async fn read_msg<T: DeserializeOwned>(r: &mut (impl AsyncRead + Unpin)) -> Result<T> {
    read_up_to(r, MAX_MESSAGE).await
}

/// From someone who is not known yet.
pub async fn read_small<T: DeserializeOwned>(r: &mut (impl AsyncRead + Unpin)) -> Result<T> {
    read_up_to(r, 8 * 1024).await
}

pub async fn read_up_to<T: DeserializeOwned>(r: &mut (impl AsyncRead + Unpin), max: u32) -> Result<T> {
    let n = r.read_u32().await?;
    ensure!(n <= max, "message too large");
    // Grow with what really arrives rather than trust the length.
    let mut raw = Vec::new();
    r.take(u64::from(n)).read_to_end(&mut raw).await?;
    ensure!(raw.len() == n as usize, "message cut short");
    Ok(serde_json::from_slice(&raw)?)
}

/// How this machine goes onto the network.
#[derive(Debug, Clone, Default)]
pub struct Setup {
    /// See `Config::relay`.
    pub relay: String,
    /// The port to listen on if it is free. The host keeps its own from one run to
    /// the next, or machines without a relay could not find it again.
    pub port: u16,
    #[cfg(test)]
    pub test_ca: bool,
    /// Pretend that no direct path exists, as between two strict networks.
    #[cfg(test)]
    pub relay_only: bool,
    /// Where the host is, for a code that only says who it is. Outside of tests
    /// that is looked up.
    #[cfg(test)]
    pub host_at: Vec<String>,
    /// Where to look for others on the local network, or 0 not to.
    #[cfg(test)]
    pub near: u16,
}

/// What a machine is on the network for.
#[derive(Clone, Copy, PartialEq)]
enum As {
    Host,
    Member,
    /// Only hands out a pairing code. See `near`.
    Desk,
}

pub async fn endpoint(key: SecretKey, setup: &Setup, host: bool) -> Result<Endpoint> {
    let host = if host { As::Host } else { As::Member };
    if setup.port != 0 {
        // The run before this one may need a moment to let go of it.
        for _ in 0..15 {
            if let Ok(ep) = bind(key.clone(), setup, host, setup.port).await {
                return Ok(ep);
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }
    bind(key, setup, host, 0).await
}

/// For being found by a short number instead of by this machine's own key.
pub async fn desk(key: SecretKey, setup: &Setup) -> Result<Endpoint> {
    bind(key, setup, As::Desk, 0).await
}

/// The port that machines on the same network reach this one at.
pub fn port(ep: &Endpoint) -> u16 {
    ep.bound_sockets().iter().find(|s| s.is_ipv4()).map_or(0, |s| s.port())
}

async fn bind(key: SecretKey, setup: &Setup, role: As, port: u16) -> Result<Endpoint> {
    let transport =
        QuicTransportConfig::builder().max_idle_timeout(Some(Duration::from_secs(30).try_into()?)).keep_alive_interval(Duration::from_secs(8)).build();
    let mut b = match setup.relay.as_str() {
        "" => {
            if role != As::Member {
                // The host is looked up by its key, so it has to publish where it is.
                Endpoint::builder(presets::N0)
            } else {
                // Members only look the host up. It tells the others where they are.
                Endpoint::builder(presets::Minimal)
                    .address_lookup(iroh::address_lookup::PkarrResolver::n0_dns())
                    .address_lookup(iroh::address_lookup::DnsAddressLookup::n0_dns())
                    .relay_mode(RelayMode::Default)
            }
        }
        "off" => Endpoint::builder(presets::Minimal).relay_mode(RelayMode::Disabled),
        url => Endpoint::builder(presets::Minimal).relay_mode(RelayMode::custom([parse_relay(url)?])),
    };
    if port != 0 {
        b = b.bind_addr((std::net::Ipv4Addr::UNSPECIFIED, port))?;
    }
    // A Mac in use asks its person about every new program that uses the network, and
    // the drill makes new ones each time. Within the machine nobody has to be asked.
    #[cfg(feature = "drill")]
    if std::env::var_os("DRILL_PLAIN").is_some() {
        b = b.clear_ip_transports().bind_addr((std::net::Ipv4Addr::LOCALHOST, port))?;
    }
    match role {
        As::Host => b = b.alpns(vec![ALPN_MAIN.to_vec(), ALPN_PAIR.to_vec(), ALPN_PHONE.to_vec(), ALPN_FILES.to_vec(), ALPN_DESKTOP.to_vec()]),
        As::Desk => b = b.alpns(vec![ALPN_OFFER.to_vec()]),
        As::Member => b = b.alpns(vec![ALPN_FILES.to_vec(), ALPN_DESKTOP.to_vec()]),
    }
    #[cfg(test)]
    {
        if setup.test_ca {
            b = b.ca_tls_config(iroh::tls::CaTlsConfig::insecure_skip_verify());
        }
        if setup.relay_only {
            b = b.clear_ip_transports();
        }
    }
    // Older versions let a dishonest relay use this machine's sign-in at another
    // relay and cut it off there.
    b = b.min_relay_protocol_version(RelayProtocolVersion::V3);
    b.secret_key(key).transport_config(transport).bind().await.map_err(|e| anyhow!("{e:#}"))
}

pub fn parse_relay(url: &str) -> Result<RelayUrl> {
    url.parse().map_err(|_| anyhow!("{}", t!("中繼站位址不對：{}", "not a relay address: {}", url)))
}

/// Says so if the relay is too old for this version.
pub fn relay_trouble(ep: &Endpoint) -> Option<String> {
    ep.home_relay_status().get().iter().any(|r| r.is_protocol_incompatible()).then(|| {
        t!(
            "中繼站的版本太舊，沒有使用它。自己架的話，請更新到 iroh-relay 1.6 以上。",
            "The relay is too old and is not used. If it is your own, update it to iroh-relay 1.6 or later."
        )
    })
}

/// Whether others can find this machine from another network just now.
pub fn reachable(ep: &Endpoint) -> bool {
    ep.home_relay_status().get().iter().any(|r| r.is_connected())
}

/// Compares without stopping at the first difference.
pub fn same_text(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0, |x, (a, b)| x | (a ^ b)) == 0
}

pub fn addr_of(ep: &Endpoint) -> HostAddr {
    let a = ep.addr();
    HostAddr { id: a.id.to_string(), relay: a.relay_urls().next().map(|r| r.to_string()), direct: a.ip_addrs().map(|s| s.to_string()).take(8).collect() }
}

pub fn addr_of_text(a: &HostAddr) -> Result<EndpointAddr> {
    let id: EndpointId = a.id.parse().map_err(|_| anyhow!("bad machine id"))?;
    let mut out = EndpointAddr::new(id);
    if let Some(r) = &a.relay {
        out = out.with_relay_url(parse_relay(r)?);
    }
    for d in &a.direct {
        if let Ok(s) = d.parse() {
            out = out.with_ip_addr(s);
        }
    }
    Ok(out)
}

// ---- Pairing codes ----

/// What a pairing code carries: whom to call, a one-time secret, and which rules
/// to believe. The control computer that makes it keeps the secret from the host.
#[derive(Debug, Clone, PartialEq)]
pub struct Code {
    pub host: HostAddr,
    pub secret: String,
    /// The hash of the latest rule when the code was made.
    pub rule: String,
}

impl Code {
    pub fn encode(&self) -> Result<String> {
        let id: EndpointId = self.host.id.parse().map_err(|_| anyhow!("bad machine id"))?;
        let mut raw = id.as_bytes().to_vec();
        raw.extend(data_encoding::HEXLOWER.decode(self.secret.as_bytes())?);
        raw.extend(data_encoding::HEXLOWER.decode(self.rule.as_bytes())?);
        ensure!(raw.len() == CODE_FIXED, "bad pairing code");
        let mut hints = vec![self.host.relay.clone().unwrap_or_default()];
        hints.extend(self.host.direct.iter().take(3).cloned());
        raw.extend(hints.join("\n").as_bytes());
        let sum = Sha256::digest(&raw);
        raw.extend(&sum[..3]);
        Ok(format!("MB2-{}", data_encoding::BASE32_NOPAD.encode(&raw)))
    }

    pub fn decode(text: &str) -> Result<Code> {
        let bad = || anyhow!("{}", t!("配對碼不完整或打錯了，請重新複製整串", "that pairing code is incomplete or mistyped; copy all of it again"));
        let clean: String = text.chars().filter(|c| !c.is_whitespace()).collect::<String>().to_uppercase();
        let raw = data_encoding::BASE32_NOPAD.decode(clean.strip_prefix("MB2-").ok_or_else(bad)?.as_bytes()).map_err(|_| bad())?;
        let (body, sum) = raw.split_at_checked(raw.len().saturating_sub(3)).ok_or_else(bad)?;
        if body.len() < CODE_FIXED || Sha256::digest(body)[..3] != *sum {
            return Err(bad());
        }
        let id = EndpointId::from_bytes(body[..32].try_into()?).map_err(|_| bad())?;
        let hints = std::str::from_utf8(&body[CODE_FIXED..])?;
        let mut hints = hints.split('\n').map(str::to_string);
        let relay = hints.next().filter(|r| !r.is_empty());
        let hex = |b: &[u8]| data_encoding::HEXLOWER.encode(b);
        Ok(Code { host: HostAddr { id: id.to_string(), relay, direct: hints.collect() }, secret: hex(&body[32..48]), rule: hex(&body[48..CODE_FIXED]) })
    }

    /// Names the code to the host without giving its secret away.
    pub fn gate(&self) -> String {
        sha(format!("masterbrain gate\n{}", self.secret))
    }
}

/// The host's key, the secret and the rule.
const CODE_FIXED: usize = 32 + 16 + 32;

pub fn nonce() -> String {
    data_encoding::HEXLOWER.encode(&rand::random::<[u8; 32]>())
}

/// Six digits shown on both screens. They only match if both machines hold the
/// same code and really are talking to each other.
///
/// The new machine commits to a random value before it sees the other side's, and
/// shows its own only afterwards. So nobody in between can try out values until
/// the numbers agree: they get one guess in a million, once per code.
pub fn check_number(code: &Code, joiner: &str, theirs: &str, joiners: &str) -> Result<String> {
    let d = Sha256::digest(format!("masterbrain check\n{}\n{joiner}\n{theirs}\n{joiners}", code.encode()?));
    let n = u32::from_be_bytes([d[0], d[1], d[2], d[3]]) % 1_000_000;
    Ok(format!("{:03} {:03}", n / 1000, n % 1000))
}

/// Asks to join, shows the check number, and waits for the person's yes on the
/// control computer. The rules that come back are checked against the code. `also` are
/// places on this network where the host may be too.
pub async fn join(ep: &Endpoint, code: &Code, also: &[String], name: &str, show: impl FnOnce(String)) -> Result<(String, Rules)> {
    let mut at = code.host.clone();
    at.direct.extend_from_slice(also);
    let conn = timeout(Duration::from_secs(40), ep.connect(addr_of_text(&at)?, ALPN_PAIR)).await.ok().and_then(Result::ok).context(t!(
        "連不到主機。請確認主機開著、masterbrain 正在執行，而且兩邊是同一個版本。",
        "could not reach the host. Check that it is on, that masterbrain is running there, and that both are the same version."
    ))?;
    let refused = || t!("對方沒有同意，或配對碼已經失效。", "the other side did not agree, or the code is no longer valid.");
    let me = ep.id().to_string();
    let talk = async {
        let (mut tx, mut rx) = conn.open_bi().await?;
        let mine = nonce();
        let req =
            PairRequest { gate: code.gate(), name: name.into(), os: std::env::consts::OS.into(), commit: sha(&mine), version: crate::proto::VERSION.into() };
        write_msg(&mut tx, &req).await?;
        let theirs = match timeout(Duration::from_secs(60), read_msg::<Reply>(&mut rx)).await {
            Ok(Ok(Reply::PairNonce { nonce })) => nonce,
            Ok(Ok(Reply::Error { message })) => bail!(message),
            _ => bail!(refused()),
        };
        write_msg(&mut tx, &mine).await?;
        tx.finish()?;
        show(check_number(code, &me, &theirs, &mine)?);
        match timeout(Duration::from_secs(11 * 60), read_msg::<Reply>(&mut rx)).await {
            Ok(Ok(Reply::Paired { host_name, rules })) => Ok((host_name, believe(code, &me, &rules)?)),
            Ok(Ok(Reply::Error { message })) => bail!(message),
            _ => bail!(refused()),
        }
    };
    let out = talk.await;
    conn.close(0u32.into(), b"done");
    out
}

/// The rules, if they are the ones that the code speaks of and let this machine in.
fn believe(code: &Code, me: &str, list: &[Signed]) -> Result<Rules> {
    let rules = Rules::read(list)?;
    let known = list.iter().any(|s| s.hash::<crate::proto::Rule>() == code.rule);
    ensure!(
        known && rules.host == code.host.id && rules.members.contains_key(me),
        t!("主機給的名單和配對碼對不上，沒有加入", "the host's list does not match the pairing code; this machine did not join")
    );
    Ok(rules)
}

// ---- Talking to the host ----

/// A way to send requests to the host: over the network, or straight in when
/// this machine is the host.
#[derive(Clone)]
pub struct Link(Arc<Inner>);

enum Inner {
    Local { hub: Arc<Hub>, me: String },
    Remote(Box<Remote>),
}

struct Remote {
    ep: Endpoint,
    host: Mutex<HostAddr>,
    conn: tokio::sync::Mutex<Option<Connection>>,
    status: Mutex<Status>,
}

/// Whether the host answered lately, for showing to the person.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Status {
    pub connected: bool,
    pub last_ok: u64,
    pub error: String,
    /// Whether traffic goes straight to the host or through a relay.
    pub relayed: bool,
}

impl Link {
    pub fn local(hub: Arc<Hub>) -> Link {
        let me = hub.id().to_string();
        Link(Arc::new(Inner::Local { hub, me }))
    }

    pub fn remote(ep: Endpoint, host: HostAddr) -> Link {
        Link(Arc::new(Inner::Remote(Box::new(Remote { ep, host: Mutex::new(host), conn: Default::default(), status: Default::default() }))))
    }

    pub fn status(&self) -> Status {
        match &*self.0 {
            Inner::Local { .. } => Status { connected: true, last_ok: now(), ..Default::default() },
            Inner::Remote(r) => r.status.lock().unwrap().clone(),
        }
    }

    pub fn set_host(&self, addr: HostAddr) {
        if let Inner::Remote(r) = &*self.0 {
            *r.host.lock().unwrap() = addr;
        }
    }

    async fn open(&self) -> Result<(Tx, Rx)> {
        match &*self.0 {
            Inner::Local { hub, me } => {
                let (a, b) = tokio::io::duplex(256 * 1024);
                let (hr, hw) = tokio::io::split(b);
                let (hub, me) = (hub.clone(), me.clone());
                tokio::spawn(async move { hub.serve(&me, Box::new(hw), Box::new(hr)).await });
                let (r, w) = tokio::io::split(a);
                Ok((Box::new(w), Box::new(r)))
            }
            Inner::Remote(r) => r.open().await,
        }
    }

    async fn begin(&self, req: &Request) -> Result<(Tx, Rx)> {
        let (mut tx, rx) = self.open().await?;
        write_msg(&mut tx, req).await?;
        Ok((tx, rx))
    }

    fn check(reply: Reply) -> Result<Reply> {
        match reply {
            Reply::Error { message } => bail!(message),
            r => Ok(r),
        }
    }

    pub async fn call(&self, req: &Request) -> Result<Reply> {
        let out = timeout(Duration::from_secs(45), async {
            let (mut tx, mut rx) = self.begin(req).await?;
            tx.shutdown().await?;
            read_msg(&mut rx).await
        })
        .await
        .map_err(|_| anyhow!("{}", unreachable()))
        .and_then(|r| r);
        self.note(out.as_ref().err());
        Self::check(out?)
    }

    fn note(&self, err: Option<&anyhow::Error>) {
        if let Inner::Remote(r) = &*self.0 {
            let mut s = r.status.lock().unwrap();
            s.connected = err.is_none();
            match err {
                None => {
                    s.last_ok = now();
                    s.error.clear();
                }
                Some(e) => s.error = e.to_string(),
            }
        }
    }

    /// Sends the files that the host does not have yet.
    pub async fn upload(&self, store: &Store, hashes: Vec<String>) -> Result<usize> {
        let Reply::Hashes { hashes } = self.call(&Request::MissingBlobs { hashes }).await? else { bail!("unexpected reply") };
        // In portions, so a dropped connection costs little.
        for part in hashes.chunks(200) {
            let (mut tx, mut rx) = self.begin(&Request::PutBlobs).await?;
            store.send(&mut tx, part).await?;
            tx.shutdown().await?;
            Self::check(read_msg(&mut rx).await?)?;
        }
        Ok(hashes.len())
    }

    /// Fetches files with a request whose reply is followed by their content.
    pub async fn download(&self, store: &Store, hashes: Vec<String>, req: impl Fn(Vec<String>) -> Request) -> Result<()> {
        for part in store.missing(hashes).chunks(200) {
            let (mut tx, mut rx) = self.begin(&req(part.to_vec())).await?;
            tx.shutdown().await?;
            Self::check(read_msg(&mut rx).await?)?;
            store.receive(&mut rx).await?;
        }
        Ok(())
    }
}

fn unreachable() -> String {
    t!("主機沒有回應，可能在休眠、關機或沒有網路", "the host is not answering; it may be asleep, off or without a network")
}

impl Remote {
    async fn open(&self) -> Result<(Tx, Rx)> {
        let mut slot = self.conn.lock().await;
        if let Some(c) = slot.as_ref().filter(|c| c.close_reason().is_none())
            && let Ok(Ok((tx, rx))) = timeout(Duration::from_secs(10), c.open_bi()).await
        {
            self.status.lock().unwrap().relayed = !c.paths().iter().any(|p| p.is_selected() && p.is_ip());
            return Ok((Box::new(tx), Box::new(rx)));
        }
        if let Some(old) = slot.take() {
            old.close(0u32.into(), b"reconnecting");
        }
        let addr = addr_of_text(&self.host.lock().unwrap().clone())?;
        let conn = match timeout(Duration::from_secs(25), self.ep.connect(addr, ALPN_MAIN)).await {
            Ok(Ok(c)) => c,
            _ => bail!(unreachable()),
        };
        let opened = conn.open_bi().await;
        if refused(&conn) {
            bail!(not_paired());
        }
        let (tx, rx) = opened?;
        *slot = Some(conn);
        Ok((Box::new(tx), Box::new(rx)))
    }
}

pub fn not_paired() -> String {
    t!("主機不認得這台電腦：還沒配對，或已經被移除", "the host does not know this machine: it was never paired, or has been removed")
}

fn refused(c: &Connection) -> bool {
    matches!(c.close_reason(), Some(iroh::endpoint::ConnectionError::ApplicationClosed(a)) if a.error_code == 403u32.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_code_survives_copying_and_notices_typos() {
        let code = Code {
            host: HostAddr {
                id: SecretKey::generate().public().to_string(),
                relay: Some("https://relay.example/".into()),
                direct: vec!["192.168.1.5:4433".into()],
            },
            secret: "00112233445566778899aabbccddeeff".into(),
            rule: "5a".repeat(32),
        };
        let text = code.encode().unwrap();
        assert_eq!(Code::decode(&text).unwrap(), code);
        // Wrapped by a mail program, and in lower case.
        let wrapped = format!(" {}\n{} ", &text[..30], &text[30..]).to_lowercase();
        assert_eq!(Code::decode(&wrapped).unwrap(), code);
        let mut typo: Vec<char> = text.chars().collect();
        typo[40] = if typo[40] == 'A' { 'B' } else { 'A' };
        assert!(Code::decode(&typo.iter().collect::<String>()).is_err());
        assert!(Code::decode("").is_err() && Code::decode("MB2-").is_err());
    }

    #[test]
    fn the_number_depends_on_everything_both_sides_saw() {
        let code = |s: &str| Code {
            host: HostAddr { id: SecretKey::from_bytes(&[7; 32]).public().to_string(), ..Default::default() },
            secret: s.repeat(16),
            rule: "5a".repeat(32),
        };
        let n = |c: &Code, j: &str, a: &str, b: &str| check_number(c, j, a, b).unwrap();
        let want = n(&code("00"), "pc", "a", "b");
        assert_eq!(want.len(), 7);
        for other in [n(&code("01"), "pc", "a", "b"), n(&code("00"), "pd", "a", "b"), n(&code("00"), "pc", "x", "b"), n(&code("00"), "pc", "a", "x")] {
            assert_ne!(want, other);
        }
    }

    #[test]
    fn a_host_cannot_make_up_the_rules_for_a_new_machine() {
        let (host, pc) = (SecretKey::generate(), SecretKey::generate().public().to_string());
        let device = |name: &str, id: &str| crate::proto::Change::Device {
            device: crate::proto::Device { id: id.into(), name: name.into(), os: String::new(), owner: false, submit: false, work: true, paired: 0 },
        };
        let list = |name: &str| {
            let mut l = vec![Rules::found(&host, name, "macos").unwrap()];
            let next = Rules::read(&l).unwrap().write(&host, device("pc", &pc)).unwrap();
            l.push(next);
            l
        };
        let (real, other) = (list("host"), list("other"));
        let code = Code {
            host: HostAddr { id: host.public().to_string(), ..Default::default() },
            secret: "00".repeat(16),
            rule: real[0].hash::<crate::proto::Rule>(),
        };
        assert!(believe(&code, &pc, &real).is_ok());
        assert!(believe(&code, &pc, &other).is_err(), "another list by the same host");
        assert!(believe(&code, &pc, &real[..1]).is_err(), "a list without this machine");
        assert!(believe(&code, &pc, &[]).is_err());
    }

    #[tokio::test]
    async fn a_huge_length_does_not_take_memory() {
        let mut wire = 0xffff_ffffu32.to_be_bytes().to_vec();
        wire.extend(b"{}");
        assert!(read_msg::<Reply>(&mut &wire[..]).await.is_err());
    }
}
