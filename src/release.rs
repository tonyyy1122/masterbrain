//! Versions of masterbrain itself: what one is made of, and how it is known to
//! come from the person who publishes the program.
//!
//! The download page only stores files. What counts is a signature made with a
//! key that is on no computer: the person keeps it as a line of text and puts it
//! in when a version is signed. Its public half is part of the program. There are
//! two such keys, so that losing one does not mean walking to every machine.

use crate::proto::Signed;
use crate::t;
use crate::trust::{Note, sha};
use anyhow::{Context, Result, anyhow, ensure};
use iroh::{EndpointId, SecretKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

/// Where versions are published. Only read, and nothing about this machine is sent.
#[cfg(not(feature = "drill"))]
pub const SOURCE: &str = "https://github.com/tonyyy1122/masterbrain/releases";
#[cfg(feature = "drill")]
pub const SOURCE: &str = env!("MB_DRILL_SOURCE");

#[cfg(not(feature = "drill"))]
const KEYS: &str = include_str!("../release-keys.txt");
#[cfg(feature = "drill")]
const KEYS: &str = env!("MB_DRILL_KEYS");

/// On the page while a version still waits to be signed.
pub const LIST: &str = "release.json";
/// The same with its signature.
pub const SIGNED: &str = "release.signed.json";
pub const MAX_LIST: usize = 128 * 1024;
const MAX_FILE: u64 = 500 * 1024 * 1024;

/// What one version is made of. This is what gets signed, so machines on an older
/// version have to be able to read it: fields may be added, never changed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Release {
    pub version: String,
    pub at: u64,
    /// Machines on anything older than this cannot go to it by themselves.
    #[serde(default)]
    pub oldest: String,
    /// What is new, for the person.
    pub zh: String,
    pub en: String,
    pub files: BTreeMap<String, Part>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Part {
    pub name: String,
    pub size: u64,
    pub sha256: String,
}

impl Note for Release {
    const KIND: &'static str = "masterbrain release 1";
}

/// Which file of a release is for this machine.
pub fn platform() -> String {
    // The Mac file holds both kinds.
    if cfg!(target_os = "macos") { "macos".into() } else { format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH) }
}

/// Three numbers and nothing else, so that there is one order and one spelling.
pub fn parse(v: &str) -> Option<[u32; 3]> {
    let n: Vec<u32> = v.split('.').map(|p| p.parse().ok().filter(|n: &u32| n.to_string() == p)).collect::<Option<_>>()?;
    n.try_into().ok()
}

pub fn newer(a: &str, than: &str) -> bool {
    matches!((parse(a), parse(than)), (Some(a), Some(b)) if a > b)
}

impl Release {
    pub fn check(&self) -> Result<()> {
        ensure!(parse(&self.version).is_some(), "not a version: {}", self.version);
        ensure!(self.oldest.is_empty() || parse(&self.oldest).is_some(), "not a version: {}", self.oldest);
        ensure!(self.zh.len() + self.en.len() <= 32 * 1024 && self.files.len() <= 20, "too much at once");
        for f in self.files.values() {
            let plain = |b: u8| b.is_ascii_alphanumeric() || b"-_.".contains(&b);
            ensure!((1..=80).contains(&f.name.len()) && f.name.bytes().all(plain) && !f.name.starts_with('.'), "bad file name");
            ensure!(f.sha256.len() == 64 && f.sha256.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')), "bad hash");
            ensure!((1..=MAX_FILE).contains(&f.size), "bad size");
        }
        Ok(())
    }

    /// The content, if one of these keys has signed it.
    pub fn open(s: &Signed, keys: &[String]) -> Result<Release> {
        ensure!(
            keys.contains(&s.by),
            t!("这个版本不是用发布钥匙签的，不能安装", "this version is not signed with the publisher's key and cannot be installed")
        );
        let r: Release = s.open()?;
        r.check()?;
        Ok(r)
    }

    /// For signing: nothing in it may be left that this version does not know, as
    /// the person could not be shown it.
    pub fn read_all(text: &str) -> Result<Release> {
        let r: Release = serde_json::from_str(text).context("the download page is not as expected")?;
        r.check()?;
        ensure!(
            serde_json::to_value(&r)? == serde_json::from_str::<serde_json::Value>(text)?,
            t!("清单里有这个版本不认得的内容，不能签名", "the list holds something that this version does not know, so it cannot be signed")
        );
        Ok(r)
    }

    pub fn part(&self) -> Result<&Part> {
        self.files.get(&platform()).with_context(|| t!("新版没有给这种系统用的文件", "the new version has no file for this kind of system"))
    }

    pub fn address(&self, source: &str, part: &Part) -> String {
        format!("{source}/download/v{}/{}", self.version, part.name)
    }
}

/// Puts together what gets signed, from the finished files.
pub fn describe(version: &str, oldest: &str, zh: &str, en: &str, at: u64, files: &[(&str, &std::path::Path)]) -> Result<Release> {
    let mut out = Release { version: version.into(), at, oldest: oldest.into(), zh: zh.trim().into(), en: en.trim().into(), files: BTreeMap::new() };
    for (platform, path) in files {
        let raw = std::fs::read(path).with_context(|| path.display().to_string())?;
        let name = path.file_name().context("no name")?.to_string_lossy().into_owned();
        out.files.insert((*platform).into(), Part { name, size: raw.len() as u64, sha256: sha(&raw) });
    }
    out.check()?;
    Ok(out)
}

/// Digits that stand for exactly this content, to compare with someone who knows
/// what was published. Enough of them that nobody can make other content to fit.
pub fn number(body: &str) -> String {
    let d = Sha256::digest(format!("masterbrain release number\n{body}"));
    let n = u128::from_be_bytes(std::array::from_fn(|i| d[i])) % 10u128.pow(24);
    let text = format!("{n:024}");
    (0..6).map(|i| &text[i * 4..i * 4 + 4]).collect::<Vec<_>>().join(" ")
}

// ---- Keys ----

/// The public halves that this program believes. Empty in a build that nobody
/// has made keys for yet: such a build never updates itself.
pub fn keys() -> Vec<String> {
    #[cfg(test)]
    return [7, 8].map(|n| SecretKey::from_bytes(&[n; 32]).public().to_string()).into();
    #[cfg(not(test))]
    read_keys(KEYS)
}

fn read_keys(text: &str) -> Vec<String> {
    let line = |l: &str| l.split('#').next().unwrap_or("").trim().to_string();
    text.lines().map(line).filter(|l| l.parse::<EndpointId>().is_ok_and(|i| i.to_string() == *l)).collect()
}

const SECRET: &str = "MBKEY-";

/// How a key is written down: with a check, so that a slip is noticed.
pub fn write_secret(key: &SecretKey) -> String {
    let mut raw = key.to_bytes().to_vec();
    let sum = Sha256::digest([b"masterbrain key\n", &raw[..]].concat());
    raw.extend(&sum[..3]);
    let text = data_encoding::BASE32_NOPAD.encode(&raw);
    let groups: Vec<&str> = text.as_bytes().chunks(4).map(|c| std::str::from_utf8(c).unwrap_or("")).collect();
    format!("{SECRET}{}", groups.join("-"))
}

pub fn read_secret(text: &str) -> Result<SecretKey> {
    let bad = || anyhow!("{}", t!("这不是完整的发布钥匙，请重新复制整串", "that is not a whole publishing key; copy all of it again"));
    let clean: String = text.to_uppercase().chars().filter(|c| c.is_ascii_alphanumeric()).collect();
    let raw = data_encoding::BASE32_NOPAD.decode(clean.strip_prefix("MBKEY").ok_or_else(bad)?.as_bytes()).map_err(|_| bad())?;
    let (key, sum) = raw.split_at_checked(32).ok_or_else(bad)?;
    if Sha256::digest([b"masterbrain key\n", key].concat())[..3] != *sum {
        return Err(bad());
    }
    Ok(SecretKey::from_bytes(key.try_into()?))
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::proto::now;

    pub fn key() -> SecretKey {
        SecretKey::from_bytes(&[7; 32])
    }

    pub fn release(version: &str, content: &[u8]) -> Release {
        let part = Part { name: "masterbrain-test".into(), size: content.len() as u64, sha256: sha(content) };
        Release {
            version: version.into(),
            at: now(),
            oldest: String::new(),
            zh: "新".into(),
            en: "new".into(),
            files: [(platform(), part)].into(),
        }
    }

    #[test]
    fn versions_have_one_order() {
        assert!(newer("0.10.0", "0.9.9") && newer("1.0.0", "0.99.99") && !newer("0.4.0", "0.4.0") && !newer("0.4.0", "0.4.1"));
        for bad in ["", "1", "1.2", "1.2.3.4", "01.2.3", "1.2.3-beta", "1.2.+3", " 1.2.3", "v1.2.3", "1.2.99999999999"] {
            assert!(parse(bad).is_none() && !newer(bad, "0.0.0") && !newer("9.9.9", bad), "{bad}");
        }
    }

    #[test]
    fn only_the_publishers_signature_counts() {
        let r = release("9.0.0", b"x");
        let good = Signed::new(&key(), &r).unwrap();
        assert_eq!(Release::open(&good, &keys()).unwrap(), r);
        // The spare one does as well.
        assert!(Release::open(&Signed::new(&SecretKey::from_bytes(&[8; 32]), &r).unwrap(), &keys()).is_ok());
        let other = Signed::new(&SecretKey::generate(), &r).unwrap();
        assert!(Release::open(&other, &keys()).is_err());
        assert!(Release::open(&good, &[]).is_err(), "a build without keys");
        let mut lie = other.clone();
        lie.by = good.by.clone();
        assert!(Release::open(&lie, &keys()).is_err());
        let mut changed = good.clone();
        changed.body = changed.body.replace("9.0.0", "9.0.1");
        assert!(changed.body != good.body && Release::open(&changed, &keys()).is_err());
        // Signed, but as something else.
        let rule = crate::trust::Rules::found(&key(), "x", "linux").unwrap();
        assert!(Release::open(&rule, &keys()).is_err());
    }

    #[test]
    fn a_file_name_cannot_lead_elsewhere() {
        for bad in ["", "../x", "a/b", "a\\b", "a?b", "a#b", ".x", "a b", "a%2e"] {
            let mut r = release("9.0.0", b"x");
            r.files.values_mut().for_each(|f| f.name = bad.into());
            assert!(r.check().is_err(), "{bad}");
        }
    }

    #[test]
    fn a_key_survives_copying_and_notices_slips() {
        let k = SecretKey::generate();
        let text = write_secret(&k);
        assert_eq!(read_secret(&text).unwrap().to_bytes(), k.to_bytes());
        assert_eq!(read_secret(&format!(" {}\n", text.to_lowercase().replace('-', " "))).unwrap().to_bytes(), k.to_bytes());
        let mut slip: Vec<char> = text.chars().collect();
        slip[10] = if slip[10] == 'A' { 'B' } else { 'A' };
        assert!(read_secret(&slip.iter().collect::<String>()).is_err());
        assert!(read_secret("").is_err() && read_secret("MBKEY-").is_err() && read_secret(&text[..40]).is_err());
    }

    /// What is in the file has to be usable, or a build would silently have no keys.
    #[test]
    fn the_key_file_holds_no_slips() {
        let lines = KEYS.lines().map(|l| l.split('#').next().unwrap_or("").trim()).filter(|l| !l.is_empty()).count();
        let keys = read_keys(KEYS);
        assert_eq!(lines, keys.len(), "a line in release-keys.txt is not a key");
        assert!(keys.is_empty() || (keys.len() == 2 && keys[0] != keys[1]), "a main and a spare one belong there");
    }
}
