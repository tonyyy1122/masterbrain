//! Settings, and where they live on this machine.

use crate::proto::{Grants, HostAddr};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    /// Not set up yet.
    #[default]
    New,
    /// The machine that keeps the list and hands out work.
    Host,
    /// Joined to a host.
    Member,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub name: String,
    pub role: Role,
    /// "zh", "en" or empty for the system's language.
    pub lang: String,
    /// For a member: how to reach the host.
    pub host: HostAddr,
    /// Empty: iroh's free public relays, meant for trying things out.
    /// An address: your own relay, and nothing of iroh's is used.
    /// "off": the local network only.
    pub relay: String,
    /// At the host: the port it was last reached at.
    pub port: u16,
    pub grants: Grants,
    /// Where jobs run. A short path helps old Windows build tools.
    pub work_dir: String,
    /// Where jobs ran before, to be cleaned at the next start.
    pub old_work_dirs: Vec<String>,
    /// Extra build tools by name, or a different path for a known one.
    pub tools: BTreeMap<String, String>,
    pub vmrun: String,
    pub test_vms: Vec<TestVm>,
    pub projects: BTreeMap<String, String>,
    /// At the host: do not let this machine fall asleep while masterbrain runs.
    pub keep_awake: bool,
    /// At any other machine: the same, but only while it is on power. The person there
    /// chooses it.
    pub awake_on_power: bool,
    /// Take new versions that a control computer agrees to, and on a control computer,
    /// look for them.
    pub updates: bool,
    /// Say so when work that was sent from here is over. See `notify`.
    pub notify: bool,
    /// Control computers may change what this machine may do. See `remote`.
    pub remote: bool,
    /// The person here publishes masterbrain, and signs new versions.
    pub publisher: bool,
    /// Folders that control computers may take files from. See `files`.
    pub share: Vec<String>,
    /// Where files from other machines go. Empty: this one takes none.
    pub inbox: String,
    /// Control computers may open this machine's screen. See `desktop`.
    pub desktop: bool,
}

/// A VM that the person marked as safe to revert.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TestVm {
    pub name: String,
    pub vmx: String,
    pub snapshot: String,
    pub user: String,
    /// Stored with `secret::seal`. Never leaves this machine.
    pub password: String,
    /// For encrypted VMs, such as Windows 11 ones.
    #[serde(default)]
    pub vm_password: String,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            name: default_name(),
            role: Role::New,
            lang: String::new(),
            host: HostAddr::default(),
            relay: String::new(),
            port: 0,
            grants: Grants::default(),
            work_dir: String::new(),
            old_work_dirs: vec![],
            tools: BTreeMap::new(),
            vmrun: String::new(),
            test_vms: vec![],
            projects: BTreeMap::new(),
            keep_awake: true,
            awake_on_power: false,
            updates: true,
            notify: true,
            remote: false,
            publisher: false,
            share: vec![],
            inbox: String::new(),
            desktop: false,
        }
    }
}

fn default_name() -> String {
    sysinfo::System::host_name().map(|h| h.trim_end_matches(".local").to_string()).filter(|h| !h.is_empty()).unwrap_or_else(|| "my-computer".into())
}

/// The folder that holds everything masterbrain keeps on this machine.
#[derive(Debug, Clone)]
pub struct Home(pub PathBuf);

impl Home {
    pub fn find() -> Result<Home> {
        if let Some(p) = std::env::var_os("MASTERBRAIN_HOME") {
            return Home::at(PathBuf::from(p));
        }
        let var = |k: &str| std::env::var_os(k).map(PathBuf::from).with_context(|| format!("{k} is not set"));
        let base = if cfg!(windows) {
            // Not the roaming folder: keys belong to one machine.
            var("LOCALAPPDATA")?
        } else if cfg!(target_os = "macos") {
            var("HOME")?.join("Library/Application Support")
        } else {
            var("XDG_DATA_HOME").or_else(|_| var("HOME").map(|h| h.join(".local/share")))?
        };
        Home::at(base.join("masterbrain"))
    }

    pub fn at(dir: PathBuf) -> Result<Home> {
        std::fs::create_dir_all(&dir).with_context(|| format!("{}", dir.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
        }
        Ok(Home(dir))
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    pub fn load(&self) -> Result<Config> {
        Ok(read_json(&self.path("config.json"))?.unwrap_or_default())
    }

    /// Reads the settings, changes them and saves them, one change at a time.
    pub fn update<T>(&self, change: impl FnOnce(&mut Config) -> Result<T>) -> Result<T> {
        static ONE_AT_A_TIME: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _guard = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
        let mut config = self.load()?;
        let out = change(&mut config)?;
        write_json(&self.path("config.json"), &config)?;
        Ok(out)
    }

    pub fn work_dir(&self, config: &Config) -> PathBuf {
        if config.work_dir.is_empty() { self.path("work") } else { PathBuf::from(&config.work_dir) }
    }
}

pub fn read_json<T: DeserializeOwned>(path: &Path) -> Result<Option<T>> {
    match std::fs::read(path) {
        Ok(raw) => Ok(Some(serde_json::from_slice(&raw).with_context(|| format!("{}", path.display()))?)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("{}", path.display())),
    }
}

/// Writes the whole file or nothing, readable by this user only.
pub fn write_json<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    write_private(path, &serde_json::to_vec_pretty(value)?)
}

pub fn write_private(path: &Path, data: &[u8]) -> Result<()> {
    use std::io::Write;
    let tmp = path.with_extension(format!("tmp{:x}", rand::random::<u32>()));
    let mut open = std::fs::OpenOptions::new();
    open.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        open.mode(0o600);
    }
    let mut f = open.open(&tmp).with_context(|| format!("{}", tmp.display()))?;
    f.write_all(data)?;
    f.sync_all()?;
    drop(f);
    std::fs::rename(&tmp, path).with_context(|| format!("{}", path.display()))
}
