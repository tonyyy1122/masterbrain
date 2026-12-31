//! Files, stored and sent by the hash of their content, so a file that the other
//! side already has is never sent twice.

use crate::proto::FileRef;
use anyhow::{Context, Result, bail, ensure};
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, SystemTime};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

const CHUNK: usize = 256 * 1024;

/// How old the mark of the last use may get. Far less than what `prune` is asked
/// for, and long enough that a project's thousands of files are not all written to
/// each time it is sent.
const MARK: Duration = Duration::from_secs(24 * 3600);

#[derive(Debug, Clone)]
pub struct Store(PathBuf);

fn valid_hash(h: &str) -> bool {
    h.len() == 64 && h.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn hex(b: &[u8]) -> String {
    data_encoding::HEXLOWER.encode(b)
}

/// A name the way a file system may take it: Mac ignores invisible characters,
/// and neither Mac nor Windows tells large letters from small.
pub fn seen_as(part: &str) -> String {
    let hidden = |c: &char| matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}');
    part.chars().filter(|c| !hidden(c)).collect::<String>().to_lowercase()
}

/// Whether this could be git's own folder. Windows has short names such as `git~1`.
fn is_dot_git(part: &str) -> bool {
    let seen = seen_as(part);
    seen == ".git" || seen.strip_prefix("git~").is_some_and(|n| n.bytes().all(|b| b.is_ascii_digit()))
}

/// Checks a path that came from another machine, and turns it into one inside
/// `root`. Anything that could step outside is refused.
pub fn safe_join(root: &Path, rel: &str) -> Result<PathBuf> {
    ensure!(!rel.is_empty() && rel.len() < 4096, "bad path {rel:?}");
    // On Windows a colon names a drive or a hidden stream, and a backslash is a separator.
    ensure!(!rel.contains(['\\', ':', '\0']), "bad path {rel:?}");
    let p = Path::new(rel);
    ensure!(p.components().all(|c| matches!(c, Component::Normal(_))), "bad path {rel:?}");
    for part in rel.split('/') {
        // Windows drops trailing dots and spaces, so ".git." would become ".git".
        ensure!(!part.is_empty() && !part.ends_with(['.', ' ']), "bad path {rel:?}");
        // What is in there decides which programs git starts.
        ensure!(!is_dot_git(part), "bad path {rel:?}");
    }
    let full = root.join(p);
    // Never write through a link that leads somewhere else.
    let mut at = root.to_path_buf();
    for c in p.components() {
        at.push(c);
        if let Ok(meta) = std::fs::symlink_metadata(&at) {
            ensure!(!meta.file_type().is_symlink(), "{rel:?} goes through a link");
        }
    }
    Ok(full)
}

/// The hash of what is in a file, as in a FileRef.
pub fn hash_file(path: &Path) -> Result<String> {
    Ok(hash_and_size(path)?.0)
}

fn hash_and_size(path: &Path) -> Result<(String, u64)> {
    let mut h = Sha256::new();
    let size = std::io::copy(&mut std::fs::File::open(path)?, &mut h)?;
    Ok((hex(&h.finalize()), size))
}

/// Identifies a whole set of files, whatever order it is in.
pub fn tree_hash(files: &[FileRef]) -> String {
    let mut lines: Vec<String> = files.iter().map(|f| format!("{}\0{}\n", f.path, f.hash)).collect();
    lines.sort();
    let mut h = Sha256::new();
    for l in lines {
        h.update(l.as_bytes());
    }
    hex(&h.finalize())
}

impl Store {
    pub fn at(dir: PathBuf) -> Result<Store> {
        std::fs::create_dir_all(&dir)?;
        Ok(Store(dir))
    }

    fn path(&self, hash: &str) -> Result<PathBuf> {
        ensure!(valid_hash(hash), "bad file hash");
        Ok(self.0.join(&hash[..2]).join(hash))
    }

    /// Whether the file is here. Asking also marks it as recently used.
    pub fn has(&self, hash: &str) -> bool {
        let Ok(p) = self.path(hash) else { return false };
        let Ok(meta) = p.metadata() else { return false };
        let old = meta.modified().ok().and_then(|m| m.elapsed().ok()).is_some_and(|e| e > MARK);
        if old && let Ok(f) = std::fs::File::options().write(true).open(&p) {
            let _ = f.set_modified(SystemTime::now());
        }
        true
    }

    pub fn missing(&self, hashes: impl IntoIterator<Item = String>) -> Vec<String> {
        let mut seen = std::collections::HashSet::new();
        hashes.into_iter().filter(|h| !self.has(h) && seen.insert(h.clone())).collect()
    }

    /// Copies a file in, unless it is here already, and returns its hash and size.
    pub fn add(&self, src: &Path) -> Result<(String, u64)> {
        // Nearly every file of a project that is sent again is here. Writing each one
        // just to throw it away took minutes, as virus scanners look at every new file.
        let (hash, size) = hash_and_size(src)?;
        if self.has(&hash) {
            return Ok((hash, size));
        }
        // It may have changed since, so what counts is the hash of the copy.
        let (mut input, mut new) = (std::fs::File::open(src)?, self.start()?);
        let mut buf = vec![0u8; CHUNK];
        loop {
            let n = input.read(&mut buf)?;
            if n == 0 {
                break;
            }
            new.write(&buf[..n])?;
        }
        let size = new.size;
        Ok((new.finish(None)?, size))
    }

    fn start(&self) -> Result<NewBlob<'_>> {
        let tmp = self.0.join(format!("new-{:016x}", rand::random::<u64>()));
        Ok(NewBlob { store: self, file: Some(std::fs::File::create(&tmp)?), tmp, hash: Sha256::new(), size: 0 })
    }

    /// Puts the files into `root`.
    pub fn lay_out(&self, files: &[FileRef], root: &Path) -> Result<()> {
        for f in files {
            let to = safe_join(root, &f.path)?;
            std::fs::create_dir_all(to.parent().unwrap_or(root))?;
            std::fs::copy(self.path(&f.hash)?, &to).with_context(|| f.path.clone())?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&to, std::fs::Permissions::from_mode(if f.exec { 0o755 } else { 0o644 }))?;
            }
        }
        Ok(())
    }

    /// Forgets files that nothing has asked for in a while.
    pub fn prune(&self, older: Duration) -> Result<()> {
        for dir in std::fs::read_dir(&self.0)?.flatten() {
            let list: Vec<_> = if dir.path().is_dir() { std::fs::read_dir(dir.path())?.flatten().collect() } else { vec![dir] };
            for f in list {
                if f.metadata().and_then(|m| m.modified()).is_ok_and(|m| m.elapsed().is_ok_and(|e| e > older)) {
                    let _ = std::fs::remove_file(f.path());
                }
            }
        }
        Ok(())
    }

    /// Sends files, compressed, ending with a marker.
    pub async fn send<W: AsyncWrite + Unpin>(&self, w: &mut W, hashes: &[String]) -> Result<()> {
        for h in hashes {
            let mut f = tokio::fs::File::open(self.path(h)?).await.with_context(|| format!("file {h} is no longer stored"))?;
            w.write_u8(1).await?;
            w.write_all(h.as_bytes()).await?;
            let mut buf = vec![0u8; CHUNK];
            loop {
                let n = f.read(&mut buf).await?;
                w.write_u32(n as u32).await?;
                if n == 0 {
                    break;
                }
                let mut z = flate2::write::ZlibEncoder::new(Vec::with_capacity(n / 2), flate2::Compression::fast());
                z.write_all(&buf[..n])?;
                let z = z.finish()?;
                w.write_u32(z.len() as u32).await?;
                w.write_all(&z).await?;
            }
        }
        w.write_u8(0).await?;
        Ok(())
    }

    /// Receives what `send` sent. Each file is kept only if its content matches its hash.
    pub async fn receive<R: AsyncRead + Unpin>(&self, r: &mut R) -> Result<()> {
        while r.read_u8().await? == 1 {
            let mut hash = [0u8; 64];
            r.read_exact(&mut hash).await?;
            let hash = std::str::from_utf8(&hash)?.to_string();
            ensure!(valid_hash(&hash), "bad file hash");
            let mut new = self.start()?;
            loop {
                let n = r.read_u32().await? as usize;
                if n == 0 {
                    break;
                }
                let zn = r.read_u32().await? as usize;
                ensure!(n <= CHUNK && zn <= CHUNK + 4096, "bad chunk size");
                let mut z = vec![0u8; zn];
                r.read_exact(&mut z).await?;
                let mut raw = Vec::with_capacity(n);
                flate2::read::ZlibDecoder::new(&z[..]).take(n as u64 + 1).read_to_end(&mut raw)?;
                ensure!(raw.len() == n, "bad chunk");
                new.write(&raw)?;
            }
            new.finish(Some(&hash))?;
        }
        Ok(())
    }
}

struct NewBlob<'a> {
    store: &'a Store,
    file: Option<std::fs::File>,
    tmp: PathBuf,
    hash: Sha256,
    size: u64,
}

impl NewBlob<'_> {
    fn write(&mut self, data: &[u8]) -> Result<()> {
        self.hash.update(data);
        self.size += data.len() as u64;
        self.file.as_mut().context("closed")?.write_all(data)?;
        Ok(())
    }
    fn finish(mut self, want: Option<&str>) -> Result<String> {
        drop(self.file.take());
        let hash = hex(&std::mem::take(&mut self.hash).finalize());
        if want.is_some_and(|w| w != hash) {
            bail!("a file arrived damaged");
        }
        let to = self.store.path(&hash)?;
        std::fs::create_dir_all(to.parent().context("no parent")?)?;
        if !to.exists() {
            std::fs::rename(&self.tmp, &to)?;
        }
        Ok(hash)
    }
}

impl Drop for NewBlob<'_> {
    fn drop(&mut self) {
        drop(self.file.take());
        let _ = std::fs::remove_file(&self.tmp);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{temp, write};

    #[test]
    fn paths_cannot_leave_the_folder() {
        let d = temp();
        for bad in [
            "../x",
            "a/../../x",
            "/etc/passwd",
            "C:/x",
            "a\\..\\b",
            "a:stream",
            "",
            "a//b",
            ".git./config",
            "x /y",
            "a/.",
            ".git",
            ".GIT/config",
            "sub/.git/hooks/x",
            "GIT~1",
            ".g\u{200c}it/config",
        ] {
            assert!(safe_join(d.path(), bad).is_err(), "{bad:?}");
        }
        for good in ["src/主程式/a.cs", ".gitignore", ".gitattributes", "git~notes", "my.git/x"] {
            assert!(safe_join(d.path(), good).is_ok(), "{good:?}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn files_are_never_written_through_a_link() {
        let (d, outside) = (temp(), temp());
        std::os::unix::fs::symlink(outside.path(), d.path().join("link")).unwrap();
        assert!(safe_join(d.path(), "link/evil").is_err());
    }

    #[tokio::test]
    async fn files_travel_and_damage_is_noticed() {
        let d = temp();
        write(d.path(), "a.txt", &"hello ".repeat(100_000));
        write(d.path(), "empty", "");
        let from = Store::at(d.path().join("s1")).unwrap();
        let to = Store::at(d.path().join("s2")).unwrap();
        let (a, _) = from.add(&d.path().join("a.txt")).unwrap();
        let (e, _) = from.add(&d.path().join("empty")).unwrap();
        let mut wire = vec![];
        from.send(&mut wire, &[a.clone(), e.clone()]).await.unwrap();
        assert!(wire.len() < 100_000, "it is compressed");
        to.receive(&mut &wire[..]).await.unwrap();
        assert!(to.has(&a) && to.has(&e));

        // The same bytes under another name are refused.
        let mut lie = wire.clone();
        lie[1] = if lie[1] == b'0' { b'1' } else { b'0' };
        let empty = Store::at(d.path().join("s3")).unwrap();
        assert!(empty.receive(&mut &lie[..]).await.is_err());
        assert_eq!(empty.missing([a.clone()]), vec![a]);
    }

    #[test]
    fn a_file_that_is_here_is_not_copied_again() {
        let d = temp();
        let (s, at) = (Store::at(d.path().join("s")).unwrap(), d.path().join("a.txt"));
        write(d.path(), "a.txt", "one");
        let one = s.add(&at).unwrap();
        assert_eq!(one, (hash_file(&at).unwrap(), 3));
        // The copy keeps its age: a new one in its place would be from now.
        let (blob, age) = (s.path(&one.0).unwrap(), Duration::from_secs(3 * 3600));
        std::fs::File::options().write(true).open(&blob).unwrap().set_modified(SystemTime::now() - age).unwrap();
        // Nor is anything written next to it for a moment, which would show in the folder.
        #[cfg(unix)]
        let before = s.0.metadata().unwrap().modified().unwrap();
        #[cfg(unix)]
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(s.add(&at).unwrap(), one);
        #[cfg(unix)]
        assert_eq!(s.0.metadata().unwrap().modified().unwrap(), before);
        assert!(blob.metadata().unwrap().modified().unwrap().elapsed().unwrap() > age - Duration::from_secs(60));
        // What has changed is stored as well, and both stay.
        write(d.path(), "a.txt", "three");
        let three = s.add(&at).unwrap();
        assert!(three != one && three.1 == 5 && s.has(&one.0) && s.has(&three.0));
        // Something that is still in use is not cleared away.
        std::fs::File::options().write(true).open(&blob).unwrap().set_modified(SystemTime::now() - MARK * 13).unwrap();
        write(d.path(), "a.txt", "one");
        s.add(&at).unwrap();
        s.prune(MARK * 12).unwrap();
        assert!(s.has(&one.0));
    }

    #[tokio::test]
    async fn a_chunk_cannot_blow_up() {
        let d = temp();
        let s = Store::at(d.path().into()).unwrap();
        let mut z = flate2::write::ZlibEncoder::new(vec![], flate2::Compression::best());
        z.write_all(&vec![0u8; 50_000_000]).unwrap();
        let z = z.finish().unwrap();
        let mut wire = vec![1u8];
        wire.extend([b'0'; 64]);
        wire.extend(1000u32.to_be_bytes());
        wire.extend((z.len() as u32).to_be_bytes());
        wire.extend(&z);
        assert!(s.receive(&mut &wire[..]).await.is_err());
    }
}
