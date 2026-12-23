//! The program speaks Chinese and English. `t!` picks one.

use std::sync::atomic::{AtomicU8, Ordering};

static LANG: AtomicU8 = AtomicU8::new(0); // 0 unknown, 1 Chinese, 2 English

/// Sets the language: "zh", "en", or anything else to guess from the system.
pub fn set(lang: &str) {
    let v = match lang {
        "zh" => 1,
        "en" => 2,
        _ => guess(),
    };
    LANG.store(v, Ordering::Relaxed);
}

pub fn chinese() -> bool {
    match LANG.load(Ordering::Relaxed) {
        0 => {
            set(&std::env::var("MASTERBRAIN_LANG").unwrap_or_default());
            chinese()
        }
        v => v == 1,
    }
}

fn guess() -> u8 {
    for key in ["LC_ALL", "LC_MESSAGES", "LANG"] {
        if let Ok(v) = std::env::var(key)
            && !v.is_empty()
        {
            return if v.to_lowercase().starts_with("zh") { 1 } else { 2 };
        }
    }
    if system_is_chinese() { 1 } else { 2 }
}

#[cfg(windows)]
fn system_is_chinese() -> bool {
    // The low ten bits are the language; 4 is Chinese in any region.
    let id = unsafe { windows_sys::Win32::Globalization::GetUserDefaultUILanguage() };
    id & 0x3ff == 0x04
}

#[cfg(target_os = "macos")]
fn system_is_chinese() -> bool {
    std::process::Command::new("defaults").args(["read", "-g", "AppleLocale"]).output().is_ok_and(|o| o.stdout.starts_with(b"zh"))
}

#[cfg(not(any(windows, target_os = "macos")))]
fn system_is_chinese() -> bool {
    false
}

/// `t!("中文", "English")`, both taking the same `format!` arguments.
#[macro_export]
macro_rules! t {
    ($zh:literal, $en:literal $(, $($arg:tt)*)?) => {
        if $crate::lang::chinese() { format!($zh $(, $($arg)*)?) } else { format!($en $(, $($arg)*)?) }
    };
}
