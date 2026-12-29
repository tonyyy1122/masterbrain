//! Setting up a host with only a phone in hand.
//!
//! At the host, an authenticator app scans a QR code, and the person takes a
//! picture of the host's code. Later, from anywhere, a laptop is given that code
//! and the app's six digits, and becomes a control computer.
//!
//! - The **code** says which host to call, by its key, and holds a random secret.
//!   Without that secret, nobody gets as far as trying digits.
//! - The **digits** show that the phone is there. They are never sent. Both sides
//!   prove that they know them (SPAKE2), so a wrong host learns nothing that it
//!   could use elsewhere, and cannot take a laptop in either.
//!
//! It is for the first laptop: it closes once that is in, after too many wrong
//! digits, and after some days. It can only be opened at the host itself.

use crate::config::{Home, read_json, write_json};
use crate::hub::clean_name;
use crate::net::{addr_of_text, read_small, read_up_to, same_text, write_msg};
use crate::proto::*;
use crate::trust::{Rules, sha};
use crate::{secret, t};
use anyhow::{Context, Result, anyhow, bail, ensure};
use hmac::{Hmac, Mac};
use iroh::endpoint::Connection;
use iroh::{Endpoint, EndpointId};
use serde::{Deserialize, Serialize};
use sha1::Sha1;
use sha2::{Digest, Sha256};
use spake2::{Ed25519Group, Identity, Password, Spake2};
use std::time::Duration;
use tokio::time::timeout;

/// Long enough to get home and find some time.
const LIFETIME: u64 = 14 * 24 * 3600;
/// Wrong digits in all, not at once: time does not give new guesses.
pub const TRIES: u32 = 10;
/// Seconds that one set of digits lasts, as in every authenticator app.
const STEP: u64 = 30;
/// The digits before, now and next, as clocks differ a little.
const SETS: usize = 3;
/// The host's list of rules at most, from a host that has not proven anything yet.
const WHOLE_LIST: u32 = 4 * 1024 * 1024;

// ---- The authenticator's digits (RFC 6238) ----

fn digits(key: &[u8], step: u64) -> String {
    let mut mac = Hmac::<Sha1>::new_from_slice(key).expect("any length will do");
    mac.update(&step.to_be_bytes());
    let h = mac.finalize().into_bytes();
    let at = usize::from(h[19] & 15);
    let n = u32::from_be_bytes([h[at] & 0x7f, h[at + 1], h[at + 2], h[at + 3]]);
    format!("{:06}", n % 1_000_000)
}

/// Six digits as typed.
pub fn six(typed: &str) -> Result<String> {
    clean(typed).filter(|d| d.len() == 6).with_context(|| t!("請輸入 Authenticator 上的 6 位數", "type the 6 digits that the authenticator shows"))
}

/// What the app scans.
fn link(key: &[u8], name: &str) -> String {
    let name: String = name
        .bytes()
        .map(|b| if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_') { (b as char).to_string() } else { format!("%{b:02X}") })
        .collect();
    format!("otpauth://totp/masterbrain:{name}?secret={}&issuer=masterbrain", data_encoding::BASE32_NOPAD.encode(key))
}

// ---- The host's code ----

const LINES: usize = 8;
const DATA: usize = 5;
const CHECK_BITS: u32 = 13;

/// The host's key and the secret, as eight lines of sixteen digits.
///
/// Only digits, because a phone reads those best out of a picture and letters
/// that look like one can be put right. Each line has its own check, so the
/// person is told which line is wrong.
pub fn write_code(host: &str, secret: &[u8; 8]) -> Result<Vec<String>> {
    let id: EndpointId = host.parse().map_err(|_| anyhow!("bad machine id"))?;
    let mut raw = id.as_bytes().to_vec();
    raw.extend(secret);
    Ok(raw
        .chunks(DATA)
        .enumerate()
        .map(|(i, part)| {
            let n = part.iter().fold(0u64, |n, b| n << 8 | u64::from(*b)) << CHECK_BITS | line_check(i, part);
            let d = format!("{n:016}");
            format!("{} {} {} {}", &d[..4], &d[4..8], &d[8..12], &d[12..])
        })
        .collect())
}

fn line_check(i: usize, part: &[u8]) -> u64 {
    let d = Sha256::new().chain_update(b"masterbrain phone line\n").chain_update([i as u8]).chain_update(part).finalize();
    u64::from(u16::from_be_bytes([d[0], d[1]])) & ((1 << CHECK_BITS) - 1)
}

/// The digits of a line, with look-alikes put right. Nothing if it holds other text.
fn clean(line: &str) -> Option<String> {
    let mut real = 0;
    let mut out = String::new();
    for c in line.chars() {
        out.push(match c {
            '0'..='9' => {
                real += 1;
                c
            }
            '０'..='９' => {
                real += 1;
                char::from(b'0' + (c as u32 - '０' as u32) as u8)
            }
            'O' | 'o' | 'Q' | 'D' => '0',
            'I' | 'i' | 'l' | '|' | '!' => '1',
            'Z' | 'z' => '2',
            'A' => '4',
            'S' | 's' => '5',
            'G' | 'b' => '6',
            'B' => '8',
            'g' | 'q' => '9',
            c if c.is_whitespace() || matches!(c, '-' | '–' | '·' | '.' | ',') => continue,
            _ => return None,
        });
    }
    // A word made of look-alikes only is still a word.
    (real * 2 >= out.len()).then_some(out)
}

/// Whether someone gave a host's code rather than a pairing code.
pub fn is_code(text: &str) -> bool {
    !text.to_uppercase().contains("MB2-")
}

/// The host's key and the secret, out of whatever the phone read from the picture.
pub fn read_code(text: &str) -> Result<(String, [u8; 8])> {
    let lines: Vec<String> = text.lines().filter_map(clean).filter(|l| !l.is_empty()).collect();
    let all = lines.concat();
    if all.len() != LINES * 16 {
        if lines.len() == LINES
            && let Some(i) = lines.iter().position(|l| l.len() != 16)
        {
            bail!(t!("第 {} 行有 {} 個數字，應該是 16 個", "line {} has {} digits; it should have 16", i + 1, lines[i].len()));
        }
        bail!(t!(
            "這不是完整的身分碼：找到 {} 個數字，應該是 8 行、共 128 個",
            "that is not a whole host code: it has {} digits and should have 8 lines, 128 in all",
            all.len()
        ));
    }
    let (mut raw, mut wrong) = (vec![], vec![]);
    for i in 0..LINES {
        let n: u64 = all[i * 16..(i + 1) * 16].parse()?;
        let part = &(n >> CHECK_BITS).to_be_bytes()[8 - DATA..];
        if n >> 53 != 0 || line_check(i, part) != n & ((1 << CHECK_BITS) - 1) {
            wrong.push((i + 1).to_string());
        }
        raw.extend(part);
    }
    ensure!(
        wrong.is_empty(),
        t!("第 {} 行和主機畫面上的不一樣，請對照照片改過來", "line {} is not what the host showed; compare it with the picture", wrong.join(", "))
    );
    let id = EndpointId::from_bytes(raw[..32].try_into()?).map_err(|_| anyhow!("bad machine id"))?;
    Ok((id.to_string(), raw[32..].try_into()?))
}

/// Names the code to the host without giving its secret away.
fn gate(secret: &[u8]) -> String {
    sha([b"masterbrain phone gate\n", secret].concat())
}

// ---- Proving that both know the digits ----

struct Exchange(Spake2<Ed25519Group>);

/// One side's half for one set of digits: what to keep and what to send.
fn begin(laptop_side: bool, secret: &[u8], digits: &str, laptop: &str, host: &str) -> (Exchange, String) {
    let word = Password::new([b"masterbrain phone digits\n", secret, b"\n", digits.as_bytes()].concat());
    let (a, b) = (Identity::new(laptop.as_bytes()), Identity::new(host.as_bytes()));
    let (keep, send) = if laptop_side { Spake2::<Ed25519Group>::start_a(&word, &a, &b) } else { Spake2::<Ed25519Group>::start_b(&word, &a, &b) };
    (Exchange(keep), data_encoding::HEXLOWER.encode(&send))
}

/// What the laptop shows and what the host shows in return. The same on both
/// sides only if both used the same digits.
struct Proofs {
    laptop: String,
    host: String,
}

impl Exchange {
    fn end(self, theirs: &str) -> Result<Proofs> {
        let theirs = data_encoding::HEXLOWER.decode(theirs.as_bytes())?;
        let key = self.0.finish(&theirs).map_err(|_| anyhow!("bad exchange"))?;
        let of = |who: &str| sha([b"masterbrain phone proof\n", who.as_bytes(), b"\n", &key].concat());
        Ok(Proofs { laptop: of("laptop"), host: of("host") })
    }
}

// ---- The host's side ----

/// While it is open.
#[derive(Clone, Serialize, Deserialize)]
struct Open {
    /// The authenticator's key and the code's secret, both sealed.
    key: String,
    secret: String,
    gate: String,
    until: u64,
    wrong: u32,
    /// The step of the digits that were typed at the host. Those do not count again.
    after: u64,
    /// Control computers there were already.
    owners: Vec<String>,
    /// Set just before the rules change, so that stopping at any moment leaves
    /// either nothing or all of it.
    #[serde(default)]
    granted: Option<Granted>,
}

/// The machine that had the right digits, and what it is told. Kept, in case the
/// answer gets lost on the way: it can then ask again.
#[derive(Clone, Serialize, Deserialize)]
struct Granted {
    by: String,
    index: usize,
    proof: String,
}

/// How it ended. Holds nothing that lets anyone in.
#[derive(Clone, Serialize, Deserialize)]
struct Past {
    gate: String,
    why: Why,
    at: u64,
    /// The machine that came in.
    #[serde(default)]
    name: String,
    #[serde(default)]
    granted: Option<Granted>,
}

#[derive(Default, Serialize, Deserialize)]
struct Saved {
    open: Option<Open>,
    past: Option<Past>,
}

/// The way in for a phone, as the host keeps it.
pub struct Entry {
    home: Home,
    saved: Saved,
    /// Shown to the authenticator but not confirmed yet. Not kept on disk.
    draft: Option<[u8; 20]>,
}

/// One try, between the two halves of the exchange.
pub struct Try {
    gate: String,
    runs: Vec<Proofs>,
}

impl Try {
    /// What shows the laptop that the host knew the digits as well.
    pub fn proof(&self, index: usize) -> String {
        self.runs[index].host.clone()
    }
}

const FILE: &str = "phone.json";

impl Entry {
    pub fn load(home: &Home, rules: &Rules) -> Result<Entry> {
        let mut e = Entry { home: home.clone(), saved: read_json(&home.path(FILE))?.unwrap_or_default(), draft: None };
        // Stopped between letting the laptop in and noting it.
        let came = |o: &Open| rules.members.values().find(|m| m.owner && m.id != rules.host && !o.owners.contains(&m.id)).cloned();
        if let Some(d) = e.saved.open.as_ref().and_then(came) {
            e.close(Why::Used, Some(&d))?;
        } else if !rules.owner(&rules.host) {
            e.close(Why::Closed, None)?;
        }
        Ok(e)
    }

    fn save(&self) -> Result<()> {
        write_json(&self.home.path(FILE), &self.saved)
    }

    /// A new key for the authenticator, as rows of a QR code and as text.
    pub fn draft(&mut self, name: &str) -> Result<(Vec<String>, String)> {
        let key: [u8; 20] = rand::random();
        let qr = qrcodegen::QrCode::encode_text(&link(&key, name), qrcodegen::QrCodeEcc::Medium)?;
        let rows = (0..qr.size()).map(|y| (0..qr.size()).map(|x| if qr.get_module(x, y) { '1' } else { '0' }).collect()).collect();
        self.draft = Some(key);
        let text = data_encoding::BASE32_NOPAD.encode(&key);
        Ok((rows, text.as_bytes().chunks(4).map(|c| String::from_utf8_lossy(c)).collect::<Vec<_>>().join(" ")))
    }

    /// Opens, once the digits show that the app really has the key and that the
    /// two clocks agree. At home it would be too late to find out.
    pub fn confirm(&mut self, typed: &str, rules: &Rules, now: u64) -> Result<()> {
        let key = self.draft.with_context(|| t!("請從頭再來一次", "start again"))?;
        let (typed, step) = (six(typed)?, now / STEP);
        let is = |s: u64| same_text(&digits(&key, s), &typed);
        let Some(used) = (step - 1..=step + 1).find(|s| is(*s)) else {
            if let Some(far) = (2..=120).find(|d| is(step - d) || is(step + d)) {
                bail!(t!(
                    "手機和這台電腦的時間差了約 {} 分鐘。請在兩邊都打開「自動設定時間」，再試一次。",
                    "the clocks of the phone and this computer differ by about {} minutes; have both set the time automatically and try again",
                    far.div_ceil(2)
                ));
            }
            bail!(t!("數字不對。請等下一組數字出現再輸入一次。", "those digits are not right; wait for the next ones and try again"));
        };
        let secret: [u8; 8] = rand::random();
        self.saved.open = Some(Open {
            key: secret::seal(&key)?,
            secret: secret::seal(&secret)?,
            gate: gate(&secret),
            until: now + LIFETIME,
            wrong: 0,
            after: used,
            owners: rules.members.values().filter(|m| m.owner).map(|m| m.id.clone()).collect(),
            granted: None,
        });
        self.saved.past = None;
        self.save()?;
        self.draft = None;
        Ok(())
    }

    /// Closes for good and forgets the keys.
    pub fn close(&mut self, why: Why, by: Option<&Device>) -> Result<()> {
        self.draft = None;
        let Some(o) = self.saved.open.take() else { return Ok(()) };
        let granted = o.granted.filter(|g| by.is_some_and(|d| d.id == g.by));
        self.saved.past = Some(Past { gate: o.gate, why, at: now(), name: by.map(|d| d.name.clone()).unwrap_or_default(), granted });
        self.save()
    }

    fn expire(&mut self, now: u64) {
        let why = match &self.saved.open {
            Some(o) if o.wrong >= TRIES => Why::Locked,
            Some(o) if o.until <= now => Why::Expired,
            _ => return,
        };
        if let Err(e) = self.close(why, None) {
            eprintln!("{FILE}: {e:#}");
        }
    }

    /// Whether to listen to a stranger at all.
    pub fn listening(&mut self, now: u64) -> bool {
        self.expire(now);
        self.saved.open.is_some() || self.saved.past.as_ref().is_some_and(|p| now < p.at + LIFETIME)
    }

    /// The code to take a picture of.
    pub fn code(&mut self, host: &str, now: u64) -> Result<Vec<String>> {
        self.expire(now);
        let o = self.saved.open.as_ref().with_context(|| t!("手機入口沒有開", "setting up by phone is not open"))?;
        write_code(host, &secret::open(&o.secret)?.try_into().map_err(|_| anyhow!(FILE))?)
    }

    /// For the page. Nothing in it is secret.
    pub fn view(&mut self, now: u64) -> serde_json::Value {
        self.expire(now);
        let open = self.saved.open.as_ref().map(|o| serde_json::json!({ "until": o.until, "left": TRIES - o.wrong }));
        let past = self.saved.past.as_ref().map(|p| serde_json::json!({ "why": p.why, "at": p.at, "name": p.name }));
        serde_json::json!({ "open": open, "past": past })
    }

    /// Answers a laptop that names a code. One that this host never made, or that
    /// is long gone, gets no answer.
    pub fn greet(&mut self, gate: &str, who: &str, owner: bool, host_name: &str, now: u64) -> Result<Greeting> {
        self.expire(now);
        if let Some(o) = self.saved.open.as_ref().filter(|o| same_text(&o.gate, gate)) {
            return Ok(Greeting::Ready(PhoneSay::Ready { host_name: host_name.into(), time: now, left: TRIES - o.wrong }));
        }
        let p = self.saved.past.as_ref().filter(|p| same_text(&p.gate, gate)).context("unknown code")?;
        // Not once it has been removed again.
        if let Some(g) = p.granted.as_ref().filter(|g| owner && g.by == who) {
            return Ok(Greeting::Again { index: g.index, proof: g.proof.clone() });
        }
        Ok(Greeting::Over(PhoneSay::Closed { why: p.why, at: p.at, name: p.name.clone() }))
    }

    /// The host's halves, one for each set of digits that counts just now.
    pub fn begin(&mut self, gate: &str, who: &str, host: &str, theirs: &[String], now: u64) -> Result<(Try, Vec<String>)> {
        self.expire(now);
        ensure!(theirs.len() == SETS, "bad exchange");
        let o = self.saved.open.as_ref().filter(|o| same_text(&o.gate, gate)).context("not open")?;
        let (key, secret) = (secret::open(&o.key)?, secret::open(&o.secret)?);
        let (mut runs, mut ours) = (vec![], vec![]);
        for (step, theirs) in (now / STEP - 1..).zip(theirs) {
            // Digits that do not count any more are swapped for something nobody can type.
            let d = if step > o.after { digits(&key, step) } else { crate::net::nonce() };
            let (keep, send) = begin(false, &secret, &d, who, host);
            runs.push(keep.end(theirs)?);
            ours.push(send);
        }
        Ok((Try { gate: gate.into(), runs }, ours))
    }

    /// Which set of digits the laptop had, if any. Every call uses up a try, and
    /// that is on disk before anything is compared, so neither many calls at once
    /// nor cutting the power gives more of them.
    ///
    /// If they were right, the caller lets `who` in next.
    pub fn judge(&mut self, t: &Try, who: &str, proofs: &[String], now: u64) -> Result<Option<usize>> {
        self.expire(now);
        let o = self.saved.open.as_mut().filter(|o| o.gate == t.gate && o.wrong < TRIES).context("not open")?;
        o.wrong += 1;
        self.save()?;
        let hit = t.runs.iter().zip(proofs).position(|(mine, theirs)| same_text(&mine.laptop, theirs));
        match hit {
            None => self.expire(now),
            Some(index) => {
                let proof = t.runs[index].host.clone();
                if let Some(o) = &mut self.saved.open {
                    o.granted = Some(Granted { by: who.into(), index, proof });
                }
                self.save()?;
            }
        }
        Ok(hit)
    }

    /// Wrong digits, or closed because of them.
    pub fn wrong(&self) -> PhoneSay {
        match (&self.saved.open, &self.saved.past) {
            (Some(o), _) => PhoneSay::Wrong { left: TRIES - o.wrong, time: now() },
            (None, Some(p)) => PhoneSay::Closed { why: p.why, at: p.at, name: p.name.clone() },
            (None, None) => PhoneSay::Closed { why: Why::Closed, at: now(), name: String::new() },
        }
    }
}

pub enum Greeting {
    Ready(PhoneSay),
    Over(PhoneSay),
    /// This very machine has come in already.
    Again {
        index: usize,
        proof: String,
    },
}

// ---- The laptop's side ----

/// A laptop on the line with a host, before it belongs to it.
pub struct Caller<'a> {
    home: &'a Home,
    ep: &'a Endpoint,
    host: HostAddr,
    secret: [u8; 8],
    name: String,
    conn: Connection,
    pub host_name: String,
    sent: Sent,
}

/// The host's proofs for every set of digits that was tried. On disk before the
/// host can say yes, so that a laptop that stops at that moment is not left outside.
#[derive(Default, Serialize, Deserialize)]
struct Sent {
    host: String,
    proofs: Vec<Vec<String>>,
}

const SENT: &str = "phone-sent.json";

/// Once this machine belongs to the host.
pub fn forget_sent(home: &Home) {
    let _ = std::fs::remove_file(home.path(SENT));
}

pub enum Reached {
    Ready {
        left: u32,
        time: u64,
    },
    /// It had been let in before, and only had not heard of it.
    In(Box<Joined>),
}

pub enum Answer {
    In(Box<Joined>),
    Wrong {
        left: u32,
        /// The host's clock.
        time: u64,
    },
    /// The line was cut before the host had said yes.
    Lost {
        left: u32,
    },
}

pub struct Joined {
    pub host_name: String,
    pub addr: HostAddr,
    pub rules: Rules,
}

impl<'a> Caller<'a> {
    /// Reaches the host. Nothing about the digits is needed or sent yet, so if the
    /// host is asleep, no try is used up.
    pub async fn reach(home: &'a Home, ep: &'a Endpoint, host: HostAddr, secret: [u8; 8], name: &str) -> Result<(Caller<'a>, Reached)> {
        let (conn, say) = Self::dial(ep, &host, &secret).await?;
        let sent = read_json::<Sent>(&home.path(SENT)).ok().flatten().filter(|s| s.host == host.id);
        let sent = sent.unwrap_or_else(|| Sent { host: host.id.clone(), proofs: vec![] });
        let mut c = Caller { home, ep, host, secret, name: name.into(), conn, host_name: String::new(), sent };
        if let PhoneSay::Ready { host_name, time, left } = say {
            c.host_name = clean_name(&host_name);
            return Ok((c, Reached::Ready { left, time }));
        }
        match c.judge(say)? {
            Answer::In(j) => Ok((c, Reached::In(j))),
            _ => bail!("unexpected reply"),
        }
    }

    async fn dial(ep: &Endpoint, host: &HostAddr, secret: &[u8]) -> Result<(Connection, PhoneSay)> {
        let conn = timeout(Duration::from_secs(40), ep.connect(addr_of_text(host)?, ALPN_PHONE)).await.ok().and_then(Result::ok).with_context(|| {
            t!(
                "連不到主機。它可能在休眠、關機或沒有網路，也要是 0.3 以上的版本。這次不算輸錯，晚點可以再試。",
                "could not reach the host. It may be asleep, off or without a network, and it has to be version 0.3 or later. This does not count as a wrong try; you can try again later."
            )
        })?;
        let talk = async {
            let (mut tx, mut rx) = conn.open_bi().await?;
            write_msg(&mut tx, &PhoneHello { gate: gate(secret) }).await?;
            tx.finish()?;
            anyhow::Ok(timeout(Duration::from_secs(30), read_up_to::<PhoneSay>(&mut rx, WHOLE_LIST)).await??)
        };
        match talk.await {
            Ok(say) => Ok((conn, say)),
            Err(_) => bail!(t!(
                "主機不認得這個身分碼。它可能是舊的：主機上重新開過手機入口的話，要用新的那一張照片。",
                "the host does not know that code. It may be an old one: if setting up by phone was opened again at the host, use the newer picture."
            )),
        }
    }

    /// Tries one set of digits.
    pub async fn attempt(&mut self, typed: &str) -> Result<Answer> {
        let typed = six(typed)?;
        match self.exchange(&typed).await {
            Ok(say) => self.judge(say),
            // Not sent yet, or sent and the answer lost: the host knows which.
            Err(_) => self.redial().await,
        }
    }

    async fn exchange(&mut self, typed: &str) -> Result<PhoneSay> {
        let me = self.ep.id().to_string();
        let (mut tx, mut rx) = timeout(Duration::from_secs(10), self.conn.open_bi()).await??;
        let (keep, xs): (Vec<_>, Vec<_>) = (0..SETS).map(|_| begin(true, &self.secret, typed, &me, &self.host.id)).unzip();
        write_msg(&mut tx, &PhoneTry { halves: xs, name: self.name.clone(), os: std::env::consts::OS.into() }).await?;
        let ys = match timeout(Duration::from_secs(20), read_small::<PhoneSay>(&mut rx)).await?? {
            PhoneSay::Halves { halves } if halves.len() == SETS => halves,
            other => return Ok(other),
        };
        let runs = keep.into_iter().zip(&ys).map(|(k, y)| k.end(y)).collect::<Result<Vec<_>>>()?;
        let (mine, theirs): (Vec<_>, Vec<_>) = runs.into_iter().map(|p| (p.laptop, p.host)).unzip();
        self.sent.proofs.push(theirs);
        write_json(&self.home.path(SENT), &self.sent)?;
        write_msg(&mut tx, &mine).await?;
        tx.finish()?;
        timeout(Duration::from_secs(30), read_up_to(&mut rx, WHOLE_LIST)).await?
    }

    /// Asks again after the line was cut. If the host has let this machine in, it
    /// says so once more.
    async fn redial(&mut self) -> Result<Answer> {
        let mut last = anyhow!("no answer");
        for wait in [0, 2, 5, 10, 20] {
            tokio::time::sleep(Duration::from_secs(wait)).await;
            match Self::dial(self.ep, &self.host, &self.secret).await {
                Ok((conn, PhoneSay::Ready { left, .. })) => {
                    self.conn = conn;
                    return Ok(Answer::Lost { left });
                }
                Ok((conn, say)) => {
                    self.conn = conn;
                    return self.judge(say);
                }
                Err(e) => last = e,
            }
        }
        Err(last)
    }

    /// Believes the host only if it knew the digits too.
    fn judge(&self, say: PhoneSay) -> Result<Answer> {
        match say {
            PhoneSay::Wrong { left, time } => Ok(Answer::Wrong { left, time }),
            PhoneSay::Closed { why, at, name } => bail!(closed(why, at, &clean_name(&name))),
            PhoneSay::In { index, proof, host_name, addr, rules } => {
                let me = self.ep.id().to_string();
                let known = self.sent.proofs.iter().any(|p| p.get(index).is_some_and(|p| same_text(p, &proof)));
                let rules = known.then(|| Rules::read(&rules).ok()).flatten();
                let rules = rules.filter(|r| r.host == self.host.id && r.owner(&me) && addr.id == self.host.id).with_context(|| {
                    t!(
                        "這台主機證明不了它認得你的手機，沒有加入。請確認身分碼是從你自己的主機拍的。",
                        "this host could not prove that it knows your phone, so this computer did not join. Check that the code is from your own host."
                    )
                })?;
                Ok(Answer::In(Box::new(Joined { host_name: clean_name(&host_name), addr, rules })))
            }
            _ => bail!("unexpected reply"),
        }
    }
}

fn closed(why: Why, at: u64, name: &str) -> String {
    let ago = now().saturating_sub(at) / 60;
    match why {
        Why::Used => t!(
            "這個入口已經用過了：{} 在 {} 分鐘前加入。如果那不是你的電腦，請盡快到主機的頁面移除它。",
            "this code has been used: {} joined {} minutes ago. If that is not your computer, remove it on the host's page as soon as you can.",
            name,
            ago
        ),
        Why::Locked => {
            t!("輸錯太多次，入口已經關掉。要到主機上重新開一次。", "there were too many wrong digits, so this is closed; it has to be opened again at the host")
        }
        Why::Expired => t!("身分碼過期了。要到主機上重新開一次。", "the code has expired; it has to be opened again at the host"),
        Why::Closed => t!("主機上已經關掉這個入口。", "this was closed at the host"),
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::testutil::temp;
    use iroh::SecretKey;

    /// What a phone would show, given the key text from the host's screen.
    pub fn app(key: &str, time: u64) -> String {
        let key = data_encoding::BASE32_NOPAD.decode(key.replace(' ', "").as_bytes()).unwrap();
        digits(&key, time / STEP)
    }

    #[test]
    fn digits_are_those_of_the_standard() {
        // The examples in RFC 6238, appendix B, cut to six digits.
        for (time, want) in [
            (59, "287082"),
            (1_111_111_109, "081804"),
            (1_111_111_111, "050471"),
            (1_234_567_890, "005924"),
            (2_000_000_000, "279037"),
            (20_000_000_000, "353130"),
        ] {
            assert_eq!(digits(b"12345678901234567890", time / STEP), want);
        }
        assert_eq!(link(&[0; 20], "我的 Mac"), format!("otpauth://totp/masterbrain:%E6%88%91%E7%9A%84%20Mac?secret={}&issuer=masterbrain", "A".repeat(32)));
    }

    #[test]
    fn a_code_survives_a_picture() {
        let id = SecretKey::generate().public().to_string();
        let secret = [0, 1, 2, 3, 250, 251, 252, 255];
        let lines = write_code(&id, &secret).unwrap();
        assert!(lines.len() == 8 && lines.iter().all(|l| l.len() == 19));
        let want = (id, secret);
        let text = lines.join("\n");
        assert_eq!(read_code(&text).unwrap(), want);
        // All in one line, with no gaps, or each group by itself.
        assert_eq!(read_code(&text.replace('\n', " ")).unwrap(), want);
        assert_eq!(read_code(&text.replace(' ', "")).unwrap(), want);
        assert_eq!(read_code(&text.replace(' ', "\r\n")).unwrap(), want);
        // With what stood around it on the screen, and typical misreadings.
        let read = format!("masterbrain\n主機的身分碼\n10:42\n{}\nLOCK", text.replace('0', "O").replace("11", "l1").replace('5', "S"));
        if lines.iter().all(|l| clean(&l.replace('0', "O").replace("11", "l1").replace('5', "S")).is_some()) {
            assert_eq!(read_code(&read).unwrap(), want);
        }
        assert_eq!(read_code(&text.chars().map(|c| c.to_digit(10).map_or(c, |d| char::from_u32('０' as u32 + d).unwrap())).collect::<String>()).unwrap(), want);
    }

    #[test]
    fn a_mistake_in_a_code_is_found_and_named() {
        crate::lang::set("en");
        for _ in 0..50 {
            let lines = write_code(&SecretKey::generate().public().to_string(), &rand::random()).unwrap();
            for (line, at) in [(0, 0), (2, 7), (7, 18)] {
                let mut l = lines.clone();
                let old = l[line].as_bytes()[at];
                let new = if old == b'9' { '0' } else { char::from(old + 1) };
                l[line].replace_range(at..=at, &new.to_string());
                // One in 8192 of these passes the check of its line. It leads to no host,
                // and mostly it is not even the key of one, which is refused without a line.
                if let Err(e) = read_code(&l.join("\n")) {
                    let e = e.to_string();
                    assert!(e.contains(&format!("line {} ", line + 1)) || e == "bad machine id", "{e}");
                }
            }
            let mut l = lines.clone();
            l.swap(1, 4);
            // Each of the two passes its own check once in 8192 times, so one of them
            // may go unnamed. The code is refused all the same.
            let e = read_code(&l.join("\n")).expect_err("swapped lines").to_string();
            assert!(["line 2, 5 is", "line 2 is", "line 5 is"].iter().any(|t| e.contains(t)), "{e}");
            let mut l = lines.clone();
            l[3].pop();
            assert!(read_code(&l.join("\n")).unwrap_err().to_string().starts_with("line 4 has 15"));
            assert!(read_code(&lines[..7].join("\n")).is_err());
        }
        assert!(read_code("").is_err() && read_code("hello").is_err());
    }

    struct Host {
        _dir: crate::testutil::Temp,
        id: String,
        rules: Rules,
        e: Entry,
        key: String,
        secret: [u8; 8],
    }
    const LAPTOP: &str = "laptop";
    const T0: u64 = 1_800_000_000;

    impl Host {
        fn new() -> Host {
            let dir = temp();
            let home = Home::at(dir.path().into()).unwrap();
            let k = SecretKey::generate();
            let rules = Rules::read(&[Rules::found(&k, "host", "macos").unwrap()]).unwrap();
            let mut e = Entry::load(&home, &rules).unwrap();
            let (_, key) = e.draft("host").unwrap();
            e.confirm(&app(&key, T0), &rules, T0).unwrap();
            let id = k.public().to_string();
            let secret = read_code(&e.code(&id, T0).unwrap().join("\n")).unwrap().1;
            Host { _dir: dir, id, rules, e, key, secret }
        }
        /// One try with these digits, sent at `now`.
        fn attempt(&mut self, typed: &str, secret: &[u8; 8], now: u64) -> Result<Option<usize>> {
            let (keep, xs): (Vec<_>, Vec<_>) = (0..SETS).map(|_| begin(true, secret, typed, LAPTOP, &self.id)).unzip();
            let (t, ys) = self.e.begin(&gate(&self.secret), LAPTOP, &self.id, &xs, now)?;
            let runs: Vec<Proofs> = keep.into_iter().zip(&ys).map(|(k, y)| k.end(y).unwrap()).collect();
            let hit = self.e.judge(&t, LAPTOP, &runs.iter().map(|r| r.laptop.clone()).collect::<Vec<_>>(), now)?;
            if let Some(i) = hit {
                assert_eq!(runs[i].host, t.runs[i].host, "the host proves it too");
            }
            Ok(hit)
        }
    }

    #[test]
    fn digits_count_when_right_and_recent() {
        let mut h = Host::new();
        let (now, secret, key) = (T0 + 3600, h.secret, h.key.clone());
        let ok = |h: &mut Host, typed: &str, secret: &[u8; 8]| h.attempt(typed, secret, now).unwrap().is_some();
        assert!(ok(&mut h, &app(&key, now), &secret));
        assert!(ok(&mut h, &app(&key, now - STEP), &secret) && ok(&mut h, &app(&key, now + STEP), &secret));
        assert!(!ok(&mut h, &app(&key, now - 3 * STEP), &secret) && !ok(&mut h, &app(&key, now + 3 * STEP), &secret));
        // The right digits do not help without the secret from the code.
        assert!(!ok(&mut h, &app(&key, now), &[0; 8]));
        // Digits seen while they were typed at the host are used up.
        let mut h = Host::new();
        let (typed, secret) = (app(&h.key, T0), h.secret);
        assert!(h.attempt(&typed, &secret, T0 + 5).unwrap().is_none());
    }

    #[test]
    fn guesses_run_out_and_a_restart_gives_none_back() {
        let mut h = Host::new();
        let (now, secret) = (T0 + 3600, h.secret);
        for n in 1..=TRIES {
            assert!(h.attempt("000000", &secret, now).unwrap().is_none());
            if n == 5 {
                h.e = Entry::load(&h.e.home, &h.rules).unwrap();
                assert_eq!(h.e.view(now)["open"]["left"], TRIES - 5);
            }
        }
        let right = app(&h.key, now);
        assert!(h.attempt(&right, &secret, now).is_err(), "the right digits after too many wrong ones");
        assert_eq!(h.e.view(now)["past"]["why"], "locked");
        // The keys are gone from the disk.
        let file = std::fs::read_to_string(h.e.home.path(FILE)).unwrap();
        assert!(!file.contains("\"key\"") && !file.contains("\"secret\""), "{file}");
    }

    /// Killed between any two of its writes, the host still knows whom it let in.
    #[test]
    fn a_host_that_stops_half_way_does_not_forget_who_came_in() {
        let mut h = Host::new();
        let (now, secret, right, g) = (T0 + 3600, h.secret, app(&h.key, T0 + 3600), gate(&h.secret));
        assert!(h.attempt(&right, &secret, now).unwrap().is_some());
        // Before the rules changed: nobody is in, and it is still open.
        h.e = Entry::load(&h.e.home, &h.rules).unwrap();
        assert!(matches!(h.e.greet(&g, LAPTOP, false, "host", now).unwrap(), Greeting::Ready(_)));
        assert!(h.attempt(&right, &secret, now).unwrap().is_some());
        // After they changed, but before it was closed.
        let d = Device { id: LAPTOP.into(), name: LAPTOP.into(), os: String::new(), owner: true, submit: true, work: true, paired: 0 };
        h.rules.members.insert(LAPTOP.into(), d);
        h.e = Entry::load(&h.e.home, &h.rules).unwrap();
        assert!(matches!(h.e.greet(&g, LAPTOP, true, "host", now).unwrap(), Greeting::Again { .. }));
        // Others, and that one after it was removed, are only told that it is over.
        assert!(matches!(h.e.greet(&g, "other", true, "host", now).unwrap(), Greeting::Over(_)));
        assert!(matches!(h.e.greet(&g, LAPTOP, false, "host", now).unwrap(), Greeting::Over(_)));
    }

    #[test]
    fn tries_made_at_once_do_not_give_more_guesses() {
        let mut h = Host::new();
        let (now, secret) = (T0 + 3600, h.secret);
        let mut open = vec![];
        for _ in 0..40 {
            let xs: Vec<_> = (0..SETS).map(|_| begin(true, &secret, "000000", LAPTOP, &h.id).1).collect();
            open.push(h.e.begin(&gate(&secret), LAPTOP, &h.id, &xs, now).unwrap().0);
        }
        let judged = open.iter().filter(|t| h.e.judge(t, LAPTOP, &["x".into(), "y".into(), "z".into()], now).is_ok()).count();
        assert_eq!(judged as u32, TRIES);
    }

    #[test]
    fn it_ends_by_itself_and_opening_again_makes_the_old_code_useless() {
        let mut h = Host::new();
        let (secret, late) = (h.secret, T0 + LIFETIME);
        assert!(h.attempt(&app(&h.key.clone(), late), &secret, late).is_err());
        assert_eq!(h.e.view(late)["past"]["why"], "expired");

        let mut h = Host::new();
        let (old, rules) = (gate(&h.secret), h.rules.clone());
        let (_, key) = h.e.draft("host").unwrap();
        // Until the new one is confirmed, the old one stays.
        assert!(h.e.greet(&old, LAPTOP, false, "host", T0).is_ok());
        h.e.confirm(&app(&key, T0), &rules, T0).unwrap();
        assert!(h.e.greet(&old, LAPTOP, false, "host", T0).is_err());
        assert!(h.e.greet(&gate(&[0; 8]), LAPTOP, false, "host", T0).is_err());
    }

    #[test]
    fn a_clock_that_is_off_is_noticed_at_the_host() {
        crate::lang::set("en");
        let dir = temp();
        let k = SecretKey::generate();
        let rules = Rules::read(&[Rules::found(&k, "host", "macos").unwrap()]).unwrap();
        let mut e = Entry::load(&Home::at(dir.path().into()).unwrap(), &rules).unwrap();
        assert!(e.confirm("123456", &rules, T0).is_err(), "nothing was scanned");
        let (rows, key) = e.draft("host").unwrap();
        assert!(rows.len() >= 21 && rows.iter().all(|r| r.len() == rows.len()));
        let err = |e: &mut Entry, d: &str| e.confirm(d, &rules, T0).unwrap_err().to_string();
        assert!(err(&mut e, &app(&key, T0 + 600)).contains("10 minutes"));
        assert!(err(&mut e, "12345").contains("6 digits"));
        assert!(!dir.path().join(FILE).exists(), "nothing is open or kept before the digits are right");
        e.confirm(&app(&key, T0 + STEP), &rules, T0).unwrap();
        let file = std::fs::read_to_string(dir.path().join(FILE)).unwrap();
        assert!(!file.contains(&key.replace(' ', "")));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(dir.path().join(FILE)).unwrap().permissions().mode() & 0o777, 0o600);
        }
    }
}
