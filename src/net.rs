//! Reaching the host from anywhere.
//!
//! iroh finds a machine by its key, goes straight to it when the networks allow,
//! and otherwise passes through a relay that only sees encrypted traffic. All of
//! iroh is behind `Link`, so the rest of the program does not know about it.

use crate::blobs::Store;
use crate::hub::Hub;
use crate::proto::{ALPN_MAIN, ALPN_PAIR, HostAddr, PairRequest, Reply, Request, now};
use crate::t;
use anyhow::{Context, Result, anyhow, bail, ensure};
use iroh::endpoint::{Connection, QuicTransportConfig, presets};
use iroh::{Endpoint, EndpointAddr, EndpointId, RelayMode, RelayUrl, SecretKey};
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
    let n = r.read_u32().await?;
    ensure!(n <= MAX_MESSAGE, "message too large");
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
    #[cfg(test)]
    pub test_ca: bool,
    /// Pretend that no direct path exists, as between two strict networks.
    #[cfg(test)]
    pub relay_only: bool,
}

pub async fn endpoint(key: SecretKey, setup: &Setup, host: bool) -> Result<Endpoint> {
    let transport =
        QuicTransportConfig::builder().max_idle_timeout(Some(Duration::from_secs(30).try_into()?)).keep_alive_interval(Duration::from_secs(8)).build();
    let mut b = match setup.relay.as_str() {
        "" => {
            if host {
                // The host is looked up by its key, so it has to publish where it is.
                Endpoint::builder(presets::N0)
            } else {
                // Members only look the host up. Nobody needs to find them.
                Endpoint::builder(presets::Minimal)
                    .address_lookup(iroh::address_lookup::PkarrResolver::n0_dns())
                    .address_lookup(iroh::address_lookup::DnsAddressLookup::n0_dns())
                    .relay_mode(RelayMode::Default)
            }
        }
        "off" => Endpoint::builder(presets::Minimal).relay_mode(RelayMode::Disabled),
        url => Endpoint::builder(presets::Minimal).relay_mode(RelayMode::custom([parse_relay(url)?])),
    };
    if host {
        b = b.alpns(vec![ALPN_MAIN.to_vec(), ALPN_PAIR.to_vec()]);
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
    b.secret_key(key).transport_config(transport).bind().await.map_err(|e| anyhow!("{e:#}"))
}

pub fn parse_relay(url: &str) -> Result<RelayUrl> {
    url.parse().map_err(|_| anyhow!("{}", t!("中转点地址不对：{}", "not a relay address: {}", url)))
}

pub fn addr_of(ep: &Endpoint) -> HostAddr {
    let a = ep.addr();
    HostAddr { id: a.id.to_string(), relay: a.relay_urls().next().map(|r| r.to_string()), direct: a.ip_addrs().map(|s| s.to_string()).take(8).collect() }
}

fn to_iroh(a: &HostAddr) -> Result<EndpointAddr> {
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

/// What a pairing code carries: whom to call, and a one-time secret.
#[derive(Debug, Clone, PartialEq)]
pub struct Code {
    pub host: HostAddr,
    pub secret: String,
}

impl Code {
    pub fn encode(&self) -> Result<String> {
        let id: EndpointId = self.host.id.parse().map_err(|_| anyhow!("bad machine id"))?;
        let mut raw = id.as_bytes().to_vec();
        raw.extend(data_encoding::HEXLOWER.decode(self.secret.as_bytes())?);
        let mut hints = vec![self.host.relay.clone().unwrap_or_default()];
        hints.extend(self.host.direct.iter().take(3).cloned());
        raw.extend(hints.join("\n").as_bytes());
        let sum = Sha256::digest(&raw);
        raw.extend(&sum[..3]);
        Ok(format!("MB1-{}", data_encoding::BASE32_NOPAD.encode(&raw)))
    }

    pub fn decode(text: &str) -> Result<Code> {
        let bad = || anyhow!("{}", t!("配对码不完整或打错了，请重新复制整串", "that pairing code is incomplete or mistyped; copy all of it again"));
        let clean: String = text.chars().filter(|c| !c.is_whitespace()).collect::<String>().to_uppercase();
        let raw = data_encoding::BASE32_NOPAD.decode(clean.strip_prefix("MB1-").ok_or_else(bad)?.as_bytes()).map_err(|_| bad())?;
        let (body, sum) = raw.split_at_checked(raw.len().saturating_sub(3)).ok_or_else(bad)?;
        if body.len() < 48 || Sha256::digest(body)[..3] != *sum {
            return Err(bad());
        }
        let id = EndpointId::from_bytes(body[..32].try_into()?).map_err(|_| bad())?;
        let hints = std::str::from_utf8(&body[48..])?;
        let mut hints = hints.split('\n').map(str::to_string);
        let relay = hints.next().filter(|r| !r.is_empty());
        Ok(Code { host: HostAddr { id: id.to_string(), relay, direct: hints.collect() }, secret: data_encoding::HEXLOWER.encode(&body[32..48]) })
    }
}

/// Six digits shown on both screens. They only match if both machines hold the
/// same code and really are talking to each other.
pub fn check_number(secret: &str, host: &str, joiner: &str) -> String {
    let d = Sha256::digest(format!("{secret}|{host}|{joiner}"));
    let n = u32::from_be_bytes([d[0], d[1], d[2], d[3]]) % 1_000_000;
    format!("{:03} {:03}", n / 1000, n % 1000)
}

/// Asks the host to let this machine join, and waits for the person's yes there.
pub async fn join(ep: &Endpoint, code: &Code, name: &str) -> Result<String> {
    let conn = timeout(Duration::from_secs(40), ep.connect(to_iroh(&code.host)?, ALPN_PAIR)).await.ok().and_then(Result::ok).context(t!(
        "连不到主机。请确认主机开着、masterbrain 正在执行，而且配对码还没过期。",
        "could not reach the host. Check that it is on, that masterbrain is running there, and that the code has not expired."
    ))?;
    let (mut tx, mut rx) = conn.open_bi().await?;
    let req = PairRequest { secret: code.secret.clone(), name: name.into(), os: std::env::consts::OS.into() };
    write_msg(&mut tx, &req).await?;
    tx.finish()?;
    let reply = timeout(Duration::from_secs(11 * 60), read_msg::<Reply>(&mut rx)).await;
    conn.close(0u32.into(), b"done");
    match reply {
        Ok(Ok(Reply::Paired { host_name })) => Ok(host_name),
        Ok(Ok(Reply::Error { message })) => bail!(message),
        _ => bail!(t!("主机没有同意，或配对码已经失效。", "the host did not agree, or the code is no longer valid.")),
    }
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
    t!("主机没有回应，可能在休眠、关机或没有网络", "the host is not answering; it may be asleep, off or without a network")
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
        let addr = to_iroh(&self.host.lock().unwrap().clone())?;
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
    t!("主机不认得这台电脑：还没配对，或已经被移除", "the host does not know this machine: it was never paired, or has been removed")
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
        };
        let text = code.encode().unwrap();
        assert_eq!(Code::decode(&text).unwrap(), code);
        // Wrapped by a mail program, and in lower case.
        let wrapped = format!(" {}\n{} ", &text[..30], &text[30..]).to_lowercase();
        assert_eq!(Code::decode(&wrapped).unwrap(), code);
        let mut typo: Vec<char> = text.chars().collect();
        typo[40] = if typo[40] == 'A' { 'B' } else { 'A' };
        assert!(Code::decode(&typo.iter().collect::<String>()).is_err());
        assert!(Code::decode("").is_err() && Code::decode("MB1-").is_err());
    }

    #[tokio::test]
    async fn a_huge_length_does_not_take_memory() {
        let mut wire = 0xffff_ffffu32.to_be_bytes().to_vec();
        wire.extend(b"{}");
        assert!(read_msg::<Reply>(&mut &wire[..]).await.is_err());
    }
}
