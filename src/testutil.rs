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

/// A download page: files by their path, and ways for it to misbehave.
#[derive(Default)]
pub struct Page {
    pub files: std::sync::Mutex<std::collections::HashMap<String, Vec<u8>>>,
    /// Ends the next answers after this many bytes.
    pub cut: std::sync::Mutex<Vec<usize>>,
    /// Every request, as it came.
    pub asked: std::sync::Mutex<Vec<String>>,
}

impl Page {
    pub async fn open() -> (std::sync::Arc<Page>, String) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let page = std::sync::Arc::new(Page::default());
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", l.local_addr().unwrap());
        let p = page.clone();
        tokio::spawn(async move {
            while let Ok((mut s, _)) = l.accept().await {
                let p = p.clone();
                tokio::spawn(async move {
                    let mut raw = vec![0; 8192];
                    let n = s.read(&mut raw).await.unwrap_or(0);
                    let head = String::from_utf8_lossy(&raw[..n]).into_owned();
                    let path = head.split(' ').nth(1).unwrap_or("").to_string();
                    let from: usize =
                        head.to_lowercase().split("range: bytes=").nth(1).and_then(|r| r.split('-').next()?.parse().ok()).unwrap_or(0);
                    p.asked.lock().unwrap().push(head);
                    let found = p.files.lock().unwrap().get(&path).cloned();
                    let (code, body) = match found {
                        None => ("404 Not Found", vec![]),
                        Some(b) if from > 0 => ("206 Partial Content", b[from.min(b.len())..].to_vec()),
                        Some(b) => ("200 OK", b),
                    };
                    let cut = if path.contains("/download/v") { p.cut.lock().unwrap().pop() } else { None };
                    let _ = s.write_all(format!("HTTP/1.1 {code}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).as_bytes()).await;
                    let _ = s.write_all(&body[..cut.unwrap_or(body.len()).min(body.len())]).await;
                });
            }
        });
        (page, url)
    }
    pub fn put(&self, path: &str, body: impl Into<Vec<u8>>) {
        self.files.lock().unwrap().insert(path.into(), body.into());
    }
}
