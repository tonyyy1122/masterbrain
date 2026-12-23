//! Keeps this machine's key and VM passwords on disk.
//!
//! On Windows they are sealed with the system's data protection, which ties them
//! to the Windows account. Elsewhere they rely on the file being readable by this
//! user only.

use crate::config::{Home, write_private};
use anyhow::{Context, Result, bail};
use base64::{Engine, engine::general_purpose::STANDARD as B64};
use iroh::SecretKey;

pub fn seal(plain: &[u8]) -> Result<String> {
    #[cfg(windows)]
    return Ok(format!("win:{}", B64.encode(dpapi(plain, true)?)));
    #[cfg(not(windows))]
    Ok(format!("raw:{}", B64.encode(plain)))
}

pub fn open(sealed: &str) -> Result<Vec<u8>> {
    if let Some(s) = sealed.strip_prefix("raw:") {
        return Ok(B64.decode(s)?);
    }
    #[cfg(windows)]
    if let Some(s) = sealed.strip_prefix("win:") {
        return dpapi(&B64.decode(s)?, false);
    }
    bail!("this secret was saved on another kind of system")
}

pub fn open_text(sealed: &str) -> Result<String> {
    if sealed.is_empty() {
        return Ok(String::new());
    }
    Ok(String::from_utf8(open(sealed)?)?)
}

#[cfg(windows)]
fn dpapi(data: &[u8], seal: bool) -> Result<Vec<u8>> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData};
    let input = CRYPT_INTEGER_BLOB { cbData: data.len() as u32, pbData: data.as_ptr() as *mut u8 };
    let mut out = CRYPT_INTEGER_BLOB { cbData: 0, pbData: std::ptr::null_mut() };
    let null = std::ptr::null();
    // SAFETY: `input` points at `data` for the whole call, and `out` is filled in
    // by the system and freed once below.
    let ok = unsafe {
        if seal {
            CryptProtectData(&input, null, null as _, null as _, null as _, CRYPTPROTECT_UI_FORBIDDEN, &mut out)
        } else {
            CryptUnprotectData(&input, std::ptr::null_mut(), null as _, null as _, null as _, CRYPTPROTECT_UI_FORBIDDEN, &mut out)
        }
    };
    if ok == 0 {
        return Err(std::io::Error::last_os_error()).context("Windows data protection");
    }
    // SAFETY: on success `out` describes a buffer that the system allocated.
    unsafe {
        let v = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
        LocalFree(out.pbData as _);
        Ok(v)
    }
}

/// This machine's key, made on first use. Its public half is the machine's name
/// to every other machine, wherever it is on the network.
pub fn machine_key(home: &Home) -> Result<SecretKey> {
    let path = home.path("machine.key");
    if path.exists() {
        let raw = open(std::fs::read_to_string(&path)?.trim()).context("machine.key")?;
        let bytes: [u8; 32] = raw.try_into().ok().context("machine.key has the wrong length")?;
        return Ok(SecretKey::from_bytes(&bytes));
    }
    let key = SecretKey::generate();
    write_private(&path, seal(&key.to_bytes())?.as_bytes())?;
    Ok(key)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sealed_secret_opens_again() {
        let s = seal("密码 p@ss".as_bytes()).unwrap();
        assert!(!s.contains("p@ss"));
        assert_eq!(open_text(&s).unwrap(), "密码 p@ss");
    }

    #[test]
    fn the_key_stays_the_same() {
        let dir = crate::testutil::temp();
        let home = Home::at(dir.path().to_path_buf()).unwrap();
        assert_eq!(machine_key(&home).unwrap().public(), machine_key(&home).unwrap().public());
    }
}
