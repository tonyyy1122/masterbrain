//! Small helpers for tests.

use std::path::{Path, PathBuf};

pub struct Temp(PathBuf);

impl Temp {
    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub fn temp() -> Temp {
    let p = std::env::temp_dir().join(format!("mb-test-{:016x}", rand::random::<u64>()));
    std::fs::create_dir_all(&p).unwrap();
    Temp(p)
}

pub fn write(dir: &Path, name: &str, text: &str) {
    let p = dir.join(name);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}
