//! The types that machines exchange.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Normal traffic. Only paired machines are served.
pub const ALPN_MAIN: &[u8] = b"masterbrain/2";
/// Joining. Refused unless a pairing code is open.
pub const ALPN_PAIR: &[u8] = b"masterbrain-pair/2";

/// Joining with a phone's digits. Refused unless that was opened at the host.
pub const ALPN_PHONE: &[u8] = b"masterbrain-phone/1";

/// Fetching a pairing code by a short number. See `near`.
pub const ALPN_OFFER: &[u8] = b"masterbrain-offer/1";

/// Files from one machine straight to another. See `files`.
pub const ALPN_FILES: &[u8] = b"masterbrain-files/1";

/// The screen of one machine on another. See `desktop`.
pub const ALPN_DESKTOP: &[u8] = b"masterbrain-desktop/1";

#[cfg(not(feature = "drill"))]
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
#[cfg(feature = "drill")]
pub const VERSION: &str = env!("MB_DRILL_VERSION");

/// Names that the host gives to jobs and tasks. They become file names here, so
/// nothing else is taken for one.
pub fn valid_id(id: &str) -> bool {
    (1..=32).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
}

/// Seconds since 1970.
pub fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// Runs programs on the machine itself and brings files back.
    Build,
    /// Like build, but counted and shown as testing.
    Test,
    /// Reverts a test VM to its snapshot and runs programs inside it.
    VmTest,
    /// A Claude Code session that edits the task's copy of the code.
    Develop,
}

fn is_zero(n: &u64) -> bool {
    *n == 0
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Needs {
    /// windows, macos or linux; empty for any.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub os: String,
    #[serde(default)]
    pub memory_mb: u64,
    #[serde(default)]
    pub cpus: u32,
    #[serde(default)]
    pub disk_mb: u64,
    /// A graphics card from NVIDIA with this much memory free, which no other job uses
    /// meanwhile. Left out when not set, so that tasks approved before stay approved.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub gpu_mb: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<String>,
    /// Only this machine, by name.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub machine: String,
}

/// One program and its arguments. It never goes through a shell.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Step {
    pub name: String,
    pub run: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub dir: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Copy {
    pub from: String,
    pub to: String,
}

/// For vmtest tasks, whose steps run inside the VM.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VmOptions {
    /// A test VM by name; empty for any.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    /// Files from the job's folder, by pattern, into a folder in the VM.
    #[serde(default)]
    pub copy_in: Vec<Copy>,
    /// Single files from the VM into the job's folder.
    #[serde(default)]
    pub copy_out: Vec<Copy>,
    #[serde(default)]
    pub screenshot: bool,
    /// Run steps on the VM's desktop, for programs with windows.
    #[serde(default)]
    pub interactive: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DevelopOptions {
    #[serde(default)]
    pub max_turns: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_budget_usd: Option<f64>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub model: String,
}

/// Something a project may ask for. It has to be approved first.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Task {
    pub kind: Kind,
    #[serde(default)]
    pub needs: Needs,
    #[serde(default)]
    pub steps: Vec<Step>,
    /// Files to bring back, as patterns.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub outputs: Vec<String>,
    /// Folders to find again as the last job left them, as patterns, such as bin and obj.
    /// Left out when not set, so that tasks approved before stay approved.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reuse: Vec<String>,
    #[serde(default)]
    pub timeout_minutes: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vm: Option<VmOptions>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub develop: Option<DevelopOptions>,
}

/// One file in a set. `hash` is the SHA-256 of its content.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileRef {
    pub path: String,
    pub hash: String,
    pub size: u64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub exec: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    NeedsApproval,
    /// For the step before it.
    Waiting,
    Queued,
    Running,
    /// Finished, with the VM left on for the person.
    Kept,
    Succeeded,
    Failed,
    /// The machine went away; can be sent again.
    Interrupted,
    Cancelled,
}

impl State {
    pub fn done(self) -> bool {
        matches!(self, State::Succeeded | State::Failed | State::Interrupted | State::Cancelled)
    }
    /// Holds memory on a machine.
    pub fn active(self) -> bool {
        matches!(self, State::Running | State::Kept)
    }
}

/// One run of one task on one machine.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Job {
    pub id: String,
    pub work: String,
    pub project: String,
    pub name: String,
    pub task: Task,
    pub approval: String,
    pub submitter: String,
    /// Which step of its order it is.
    #[serde(default)]
    pub index: usize,
    #[serde(default)]
    pub after: Option<String>,
    #[serde(default)]
    pub instruction: String,
    pub state: State,
    /// Why it is not running yet.
    #[serde(default)]
    pub reason: String,
    /// The same, machine by machine.
    #[serde(default)]
    pub why: Vec<String>,
    #[serde(default)]
    pub machine: String,
    #[serde(default)]
    pub machine_name: String,
    #[serde(default)]
    pub vm: String,
    #[serde(default)]
    pub keep: bool,
    #[serde(default)]
    pub cancelling: bool,
    /// The machine has said that it has the job.
    #[serde(default)]
    pub delivered: bool,
    /// The machine has not been heard from lately.
    #[serde(default)]
    pub lost: bool,
    #[serde(default)]
    pub reserved_mb: u64,
    #[serde(default)]
    pub reserved_cpus: u32,
    /// The graphics card that it has to itself, if it asked for one.
    #[serde(default)]
    pub gpu: String,
    #[serde(default)]
    pub mem_mb: u64,
    #[serde(default)]
    pub peak_mb: u64,
    #[serde(default)]
    pub step: String,
    #[serde(default)]
    pub step_index: u32,
    #[serde(default)]
    pub step_total: u32,
    #[serde(default)]
    pub last_line: String,
    pub created: u64,
    #[serde(default)]
    pub started: u64,
    #[serde(default)]
    pub finished: u64,
    #[serde(default)]
    pub exit_code: i32,
    #[serde(default)]
    pub error: String,
    #[serde(default)]
    pub summary: Vec<String>,
    #[serde(default)]
    pub outputs: usize,
    #[serde(default)]
    pub advice: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    Waiting,
    Developing,
    Building,
    Testing,
    ReadyToMerge,
    Merged,
    Done,
    Failed,
    Interrupted,
    Cancelled,
}

/// What the person thinks of as a task: a goal, its branch, and the jobs run for it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Work {
    pub id: String,
    pub title: String,
    pub project: String,
    /// Empty when the work is a one-off run with nothing to merge.
    #[serde(default)]
    pub branch: String,
    pub submitter: String,
    #[serde(default)]
    pub submitter_name: String,
    pub created: u64,
    /// The latest round of jobs, in order.
    #[serde(default)]
    pub jobs: Vec<String>,
    #[serde(default)]
    pub merged: Option<String>,
    #[serde(default)]
    pub dropped: bool,
    /// Identifies the exact code that the latest round ran on.
    #[serde(default)]
    pub tree: String,
    /// Whether that round covered everything the project wants before a merge.
    #[serde(default)]
    pub full: bool,
    #[serde(default)]
    pub note: String,
    /// Filled in for display.
    #[serde(default)]
    pub stage: Option<Stage>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Vm {
    pub name: String,
    pub memory_mb: u64,
    pub cpus: u32,
    pub guest_os: String,
    pub running: bool,
    /// The person marked it as a test VM, which may be reverted.
    pub test: bool,
    /// It is one of Hyper-V's, and not VMware's.
    #[serde(default)]
    pub hyperv: bool,
}

/// What the person lets a machine do. Everything is off until chosen.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Grants {
    pub build: bool,
    pub test: bool,
    pub vmtest: bool,
    pub develop: bool,
    /// Highest share of the machine's memory in use, by everything on it.
    pub memory_percent: u8,
    pub cpu_percent: u8,
    /// Highest share of a graphics card's memory. 0: jobs do not get one.
    pub gpu_percent: u8,
    pub max_sessions: u32,
}

impl Default for Grants {
    fn default() -> Self {
        Grants { build: false, test: false, vmtest: false, develop: false, memory_percent: 70, cpu_percent: 70, gpu_percent: 90, max_sessions: 1 }
    }
}

impl Grants {
    pub fn allows(&self, kind: Kind) -> bool {
        match kind {
            Kind::Build => self.build,
            Kind::Test => self.test,
            Kind::VmTest => self.vmtest,
            Kind::Develop => self.develop,
        }
    }
    #[cfg(test)]
    pub fn any(&self) -> bool {
        self.build || self.test || self.vmtest || self.develop
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct VmwareInfo {
    pub product: String,
    pub version: String,
    pub ready: bool,
    /// What VMware or Hyper-V said when it could not be used.
    #[serde(default)]
    pub problem: String,
    /// The account that may not use Hyper-V yet.
    #[serde(default)]
    pub account: String,
    /// It has not answered yet since masterbrain started.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub looking: bool,
}

/// A graphics card from NVIDIA. See `gpu`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Gpu {
    /// NVIDIA's own, which stays the same wherever the card is plugged in.
    pub id: String,
    pub name: String,
    pub total_mb: u64,
    pub used_mb: u64,
    /// 0 to 1.
    pub busy: f32,
}

/// One disk, without its name, which people choose for themselves.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DiskInfo {
    pub path: String,
    pub total_mb: u64,
    pub free_mb: u64,
    /// Jobs run on this one.
    pub work: bool,
    /// Jobs cannot run on it. Why is on the machine's own page.
    pub no: bool,
}

/// Changes to what a machine may do. Only what is named here changes: whoever
/// sends it knows the rest from the host alone, which might not say it right.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Set {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub build: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub test: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vmtest: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub develop: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub memory_percent: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cpu_percent: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gpu_percent: Option<u8>,
    /// By its path in the machine's own list of disks.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub work_disk: Option<String>,
    /// A tool to put on the machine, by its name in the list that `install` has there.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub install: Option<String>,
}

impl Set {
    pub fn check(&self) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.memory_percent.is_none_or(|p| (10..=95).contains(&p)) && self.cpu_percent.is_none_or(|p| (10..=100).contains(&p)),
            crate::t!("上限要在 10% 到 95% 之間", "the limit must be between 10% and 95%")
        );
        anyhow::ensure!(
            self.gpu_percent.is_none_or(|p| p == 0 || (10..=100).contains(&p)),
            crate::t!("顯示卡的上限要是 0，或在 10% 到 100% 之間", "the limit for graphics cards must be 0, or between 10% and 100%")
        );
        Ok(())
    }

    pub fn put_on(&self, g: &mut Grants) {
        g.build = self.build.unwrap_or(g.build);
        g.test = self.test.unwrap_or(g.test);
        g.vmtest = self.vmtest.unwrap_or(g.vmtest);
        g.develop = self.develop.unwrap_or(g.develop);
        g.memory_percent = self.memory_percent.unwrap_or(g.memory_percent);
        g.cpu_percent = self.cpu_percent.unwrap_or(g.cpu_percent);
        g.gpu_percent = self.gpu_percent.unwrap_or(g.gpu_percent);
    }

    /// These changes on top of earlier ones.
    pub fn over(self, before: Set) -> Set {
        Set {
            build: self.build.or(before.build),
            test: self.test.or(before.test),
            vmtest: self.vmtest.or(before.vmtest),
            develop: self.develop.or(before.develop),
            memory_percent: self.memory_percent.or(before.memory_percent),
            cpu_percent: self.cpu_percent.or(before.cpu_percent),
            gpu_percent: self.gpu_percent.or(before.gpu_percent),
            work_disk: self.work_disk.or(before.work_disk),
            install: self.install.or(before.install),
        }
    }
}

/// What a control computer sets on another machine, as signed by it. See `remote`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Settings {
    /// The group of machines it is meant for.
    pub group: String,
    /// The machine it is for.
    pub to: String,
    /// Only grows, so that an older one cannot be put back.
    pub seq: u64,
    pub at: u64,
    pub set: Set,
}

/// A build tool that can be installed. See `install`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct KitView {
    pub name: String,
    pub title: String,
    pub terms: String,
    /// Windows asks at the machine before it goes in.
    pub asks: bool,
}

/// How the last installation goes.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct InstallView {
    pub name: String,
    /// "loading", "asking" (waits for the person at the machine), "installing",
    /// "done" or "failed". Empty if there was none.
    pub state: String,
    pub error: String,
}

/// What a machine says about being set up from elsewhere.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RemoteView {
    /// The person there allows it.
    pub on: bool,
    /// Names the last `Settings` that it has looked at.
    pub seen: String,
    /// Why it did not go by that.
    pub error: String,
}

/// What a machine reports about itself.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Resources {
    pub os: String,
    pub os_version: String,
    pub arch: String,
    pub total_mb: u64,
    pub free_mb: u64,
    pub cpus: u32,
    /// Average over about half a minute, 0 to 1.
    pub cpu_busy: f32,
    /// Where the work goes.
    pub disk_free_mb: u64,
    #[serde(default)]
    pub disks: Vec<DiskInfo>,
    /// Graphics cards that jobs can use.
    #[serde(default)]
    pub gpus: Vec<Gpu>,
    pub tools: BTreeMap<String, String>,
    #[serde(default)]
    pub vmware: Option<VmwareInfo>,
    #[serde(default)]
    pub hyperv: Option<VmwareInfo>,
    #[serde(default)]
    pub vms: Vec<Vm>,
    pub grants: Grants,
    pub version: String,
    #[serde(default)]
    pub update: UpdateView,
    #[serde(default)]
    pub remote: RemoteView,
    /// Tools that are missing and could be put there.
    #[serde(default)]
    pub kits: Vec<KitView>,
    #[serde(default)]
    pub install: InstallView,
    #[serde(default)]
    pub files: FilesView,
    #[serde(default)]
    pub desktop: DesktopView,
}

/// Whether the screen of a machine can be opened from a control computer. It is reached
/// where its files are.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DesktopView {
    /// Not so for a version that cannot do this yet.
    pub known: bool,
    /// The person has opened it, on the machine's own page.
    pub on: bool,
    /// What Windows there says. "ready", "shut" (Remote Desktop is off), "policy"
    /// (someone laid down that it stays off), "home" (an edition without it), "none"
    /// (not Windows).
    pub state: String,
}

/// What the others have to know to exchange files with a machine.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FilesView {
    /// Where it can be reached. Empty for a version that cannot do this yet.
    pub at: HostAddr,
    /// Control computers may take something from it.
    pub gives: bool,
    /// It has a folder for what they send.
    pub takes: bool,
}

/// How far a machine is with a new version. Words rather than kinds, because an
/// older host has to be able to read what a newer machine says.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct UpdateView {
    /// Empty when there is nothing to do. "off": the person does not want updates
    /// here. "no_keys": this build cannot. "loading", "jobs" (waits for work to
    /// end), "others" (waits for its turn), "installing", "trying" (runs, but has
    /// not shown yet that it works), "failed".
    pub state: String,
    /// The version that it is about.
    pub to: String,
    pub percent: u8,
    pub error: String,
}

/// What a control computer has decided about versions. Each takes the place of the
/// one before. It is not one of the rules, because machines on 0.3 and earlier
/// could not read those any more.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Wanted {
    /// The group of machines it is meant for.
    pub group: String,
    /// Only grows, so that an older one cannot be put back.
    pub seq: u64,
    pub at: u64,
    /// The version to go to, with the publisher's signature. None: stay.
    pub release: Option<Signed>,
}

/// A note and who signed it. See `trust`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Signed {
    pub by: String,
    /// The exact text that was signed.
    pub body: String,
    pub sig: String,
}

/// One change to who belongs and what is approved.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Rule {
    pub seq: u64,
    /// The hash of the rule before.
    pub prev: String,
    pub at: u64,
    pub change: Change,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "do", rename_all = "snake_case")]
pub enum Change {
    /// The first rule: this machine is the host.
    Start {
        name: String,
        os: String,
    },
    /// A machine joins, or what it may do changes.
    Device {
        device: Device,
    },
    Remove {
        id: String,
    },
    Approve {
        key: String,
        project: String,
        name: String,
    },
    Unapprove {
        key: String,
    },
}

/// Work to do, as signed by the machine that sends it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Order {
    /// The group of machines it is meant for.
    pub group: String,
    pub at: u64,
    pub nonce: String,
    pub project: String,
    /// Run one after another. Files made by one are there for the next.
    pub chain: Vec<ChainItem>,
    /// Identifies the files that it starts from.
    pub files: String,
    pub instruction: String,
    /// Whether it covers everything the project wants before a merge.
    pub full: bool,
}

/// What came out of one step, as signed by the machine that did it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Outcome {
    pub order: String,
    pub index: usize,
    pub ok: bool,
    pub outputs: Vec<FileRef>,
    /// Files that a develop session removed.
    pub deleted: Vec<String>,
}

/// The latest rule that a machine knows, as signed by it. Until a control computer
/// has seen this, an old rule may still count there.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Heard {
    pub group: String,
    pub seq: u64,
    /// Names the last `Settings` that it has gone by.
    #[serde(default)]
    pub set: String,
    /// What it runs. Empty before 0.5.
    #[serde(default)]
    pub version: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Approved {
    pub at: u64,
    pub by: String,
    pub project: String,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Assignment {
    pub id: String,
    pub order: Signed,
    /// Which step of the order.
    pub index: usize,
    pub vm: String,
    #[serde(default)]
    pub gpu: String,
    pub keep: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SyncReply {
    /// The number of the latest rule.
    pub rules: u64,
    pub start: Vec<Assignment>,
    pub cancel: Vec<String>,
    pub keep: Vec<String>,
    /// Names the latest `Wanted`, if there is one.
    #[serde(default)]
    pub wanted: String,
    /// What a control computer has set for this machine, until it has seen that.
    #[serde(default)]
    pub settings: Option<Signed>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Progress {
    pub step: String,
    pub step_index: u32,
    pub step_total: u32,
    pub mem_mb: u64,
    pub peak_mb: u64,
    pub kept: bool,
    pub log_offset: u64,
    pub log: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Finish {
    pub ok: bool,
    pub cancelled: bool,
    pub exit_code: i32,
    pub error: String,
    pub summary: Vec<String>,
    pub peak_mb: u64,
    /// These two travel in the signed `Outcome` instead.
    #[serde(skip)]
    pub outputs: Vec<FileRef>,
    #[serde(skip)]
    pub deleted: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChainItem {
    pub name: String,
    pub task: Task,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Submit {
    /// An existing work to run another round for; empty to make a new one.
    pub work: String,
    pub title: String,
    pub order: Signed,
    pub files: Vec<FileRef>,
    pub keep: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MachineView {
    pub id: String,
    pub name: String,
    pub online: bool,
    pub last_seen: u64,
    pub resources: Resources,
    pub limit_mb: u64,
    pub available_mb: u64,
    pub vms_mb: u64,
    pub jobs_mb: u64,
    pub free_cpus: f32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Overview {
    pub host_name: String,
    pub stopped: bool,
    pub machines: Vec<MachineView>,
    pub works: Vec<Work>,
    pub jobs: Vec<Job>,
    /// The asking machine may pair others and approve tasks.
    pub owner: bool,
    /// The number of the latest rule.
    pub rules: u64,
    /// What each machine last said that it knows.
    pub heard: Vec<Signed>,
    /// The latest `Settings` for each machine. For control computers only.
    #[serde(default)]
    pub settings: Vec<Signed>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Device {
    pub id: String,
    pub name: String,
    pub os: String,
    /// May pair and remove machines and approve tasks.
    pub owner: bool,
    /// May send work, not only do it.
    pub submit: bool,
    /// May do work, so its results are believed. Taken from a host that is only
    /// to pass things on.
    pub work: bool,
    pub paired: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Approval {
    pub key: String,
    pub project: String,
    pub name: String,
    pub task: Task,
    /// Zero while it waits for the person.
    #[serde(default)]
    pub approved: u64,
}

/// The new machine's first message. It does not hold the code's secret, so the
/// host cannot take the code over.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PairRequest {
    /// Says which code this is about.
    pub gate: String,
    pub name: String,
    pub os: String,
    /// The hash of a random value that is shown later. See `net::check_number`.
    pub commit: String,
    /// What it runs. Empty before 0.5.
    #[serde(default)]
    pub version: String,
}

/// A machine that wants to join, as the host passes it on to the control computer
/// that made the code.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PendingPair {
    pub id: String,
    pub name: String,
    pub os: String,
    pub gate: String,
    pub commit: String,
    #[serde(default)]
    pub reveal: String,
    #[serde(default)]
    pub version: String,
}

/// How setting up by phone ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Why {
    /// A laptop has come in.
    Used,
    /// Too many wrong digits.
    Locked,
    Expired,
    /// By the person, or because the host may not decide any more.
    Closed,
}

/// Says which code this is about, without its secret.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PhoneHello {
    pub gate: String,
}

/// The laptop's halves of the exchange. See `phone`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PhoneTry {
    pub halves: Vec<String>,
    pub name: String,
    pub os: String,
}

/// What the host says to a laptop that comes in with a phone's digits.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "re", rename_all = "snake_case")]
pub enum PhoneSay {
    Ready {
        host_name: String,
        /// The host's clock, so that a wrong one can be named.
        time: u64,
        left: u32,
    },
    Closed {
        why: Why,
        at: u64,
        name: String,
    },
    Halves {
        halves: Vec<String>,
    },
    Wrong {
        left: u32,
        time: u64,
    },
    In {
        index: usize,
        proof: String,
        host_name: String,
        addr: HostAddr,
        rules: Vec<Signed>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuditEntry {
    pub at: u64,
    pub who: String,
    pub action: String,
    pub detail: String,
}

/// Every request a machine can make of the host.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Request {
    Hello,
    Overview,
    // Sending work.
    MissingBlobs {
        hashes: Vec<String>,
    },
    PutBlobs,
    StartWork {
        title: String,
        project: String,
        branch: String,
    },
    Submit(Submit),
    Cancel {
        id: String,
    },
    Retry {
        id: String,
    },
    Keep {
        id: String,
    },
    Log {
        id: String,
        offset: u64,
    },
    /// The signed result of a job, with the order it belongs to.
    Outputs {
        id: String,
    },
    GetOutputs {
        id: String,
        hashes: Vec<String>,
    },
    Merged {
        id: String,
        commit: String,
    },
    Note {
        id: String,
        note: String,
    },
    // Doing work.
    Sync {
        resources: Box<Resources>,
        active: Vec<String>,
        heard: Signed,
    },
    Source {
        id: String,
    },
    GetSource {
        id: String,
        hashes: Vec<String>,
    },
    Progress {
        id: String,
        progress: Progress,
    },
    Finish {
        id: String,
        finish: Finish,
        outcome: Signed,
    },
    /// Rules newer than this one.
    Rules {
        after: u64,
    },
    /// Which version to be on.
    Wanted,
    // Only control computers.
    Change {
        rule: Signed,
    },
    Want {
        note: Signed,
    },
    /// Settings for one machine.
    Set {
        note: Signed,
    },
    PairOpen {
        gate: String,
    },
    PairPending,
    PairNonce {
        id: String,
        nonce: String,
    },
    PairRefuse {
        id: String,
    },
    Approvals,
    /// Takes a task that was never approved off the list.
    Dismiss {
        key: String,
    },
    StopAll,
    Resume,
    Audit {
        last: usize,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "re", rename_all = "snake_case")]
pub enum Reply {
    Ok,
    Error {
        message: String,
    },
    /// Where the host can be reached now, so a machine finds it again later.
    Hello {
        host_name: String,
        addr: HostAddr,
    },
    Overview(Box<Overview>),
    Hashes {
        hashes: Vec<String>,
    },
    Submitted {
        work: String,
        jobs: Vec<String>,
        needs_approval: bool,
    },
    Log {
        text: String,
        next: u64,
    },
    /// The files that the order starts from, and the results of the steps before.
    Source {
        files: Vec<FileRef>,
        results: Vec<Signed>,
    },
    Outcome {
        order: Signed,
        index: usize,
        outcome: Signed,
    },
    Sync(SyncReply),
    Rules {
        rules: Vec<Signed>,
        /// The number of the latest one.
        seq: u64,
    },
    Wanted {
        note: Option<Signed>,
    },
    /// Someone else changed the rules first; look again.
    Behind,
    Pending {
        pending: Vec<PendingPair>,
    },
    PairNonce {
        nonce: String,
    },
    Paired {
        host_name: String,
        rules: Vec<Signed>,
    },
    Approvals {
        approvals: Vec<Approval>,
    },
    Audit {
        entries: Vec<AuditEntry>,
    },
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct HostAddr {
    pub id: String,
    #[serde(default)]
    pub relay: Option<String>,
    #[serde(default)]
    pub direct: Vec<String>,
}
