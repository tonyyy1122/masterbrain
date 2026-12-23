//! The types that machines exchange.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Normal traffic. Only paired machines are served.
pub const ALPN_MAIN: &[u8] = b"masterbrain/1";
/// Joining. Refused unless a pairing code is open.
pub const ALPN_PAIR: &[u8] = b"masterbrain-pair/1";

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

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
    pub max_sessions: u32,
}

impl Default for Grants {
    fn default() -> Self {
        Grants { build: false, test: false, vmtest: false, develop: false, memory_percent: 70, cpu_percent: 70, max_sessions: 1 }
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
    /// What VMware said when it could not be used.
    #[serde(default)]
    pub problem: String,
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
    pub disk_free_mb: u64,
    pub tools: BTreeMap<String, String>,
    #[serde(default)]
    pub vmware: Option<VmwareInfo>,
    #[serde(default)]
    pub vms: Vec<Vm>,
    pub grants: Grants,
    pub version: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Assignment {
    pub id: String,
    pub project: String,
    pub name: String,
    pub task: Task,
    pub vm: String,
    pub instruction: String,
    pub keep: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SyncReply {
    pub start: Vec<Assignment>,
    pub cancel: Vec<String>,
    pub keep: Vec<String>,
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
    pub outputs: Vec<FileRef>,
    /// Files that a develop session removed.
    pub deleted: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChainItem {
    pub name: String,
    pub task: Task,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Submit {
    /// An existing work to run another round for; empty to make a new one.
    pub work: String,
    pub title: String,
    pub project: String,
    pub branch: String,
    /// Run one after another. Files made by one are there for the next.
    pub chain: Vec<ChainItem>,
    pub files: Vec<FileRef>,
    pub instruction: String,
    pub keep: bool,
    pub full: bool,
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
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Device {
    pub id: String,
    pub name: String,
    pub os: String,
    /// May pair and remove machines and approve tasks.
    pub owner: bool,
    /// May send work, not only do it.
    pub submit: bool,
    pub paired: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Approval {
    pub key: String,
    pub project: String,
    pub name: String,
    pub task: Task,
    /// Zero while it waits for the person.
    pub approved: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PairRequest {
    pub secret: String,
    pub name: String,
    pub os: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PendingPair {
    pub id: String,
    pub name: String,
    pub os: String,
    /// Both screens show this number.
    pub check: String,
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
    MissingBlobs { hashes: Vec<String> },
    PutBlobs,
    StartWork { title: String, project: String, branch: String },
    Submit(Submit),
    Cancel { id: String },
    Retry { id: String },
    Keep { id: String },
    Log { id: String, offset: u64 },
    Outputs { id: String },
    GetOutputs { id: String, hashes: Vec<String> },
    Merged { id: String, commit: String },
    Note { id: String, note: String },
    // Doing work.
    Sync { resources: Box<Resources>, active: Vec<String> },
    Source { id: String },
    GetSource { id: String, hashes: Vec<String> },
    Progress { id: String, progress: Progress },
    Finish { id: String, finish: Finish },
    // Only the host itself and owner devices.
    PairOpen,
    PairPending,
    PairAnswer { id: String, yes: bool, owner: bool },
    Devices,
    RemoveDevice { id: String },
    SetDevice { id: String, owner: bool, submit: bool },
    Approvals,
    Approve { key: String },
    Unapprove { key: String },
    StopAll,
    Resume,
    Audit { last: usize },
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
    Files {
        files: Vec<FileRef>,
        deleted: Vec<String>,
    },
    Sync(SyncReply),
    PairCode {
        code: String,
        expires: u64,
    },
    Pending {
        pending: Vec<PendingPair>,
    },
    Paired {
        host_name: String,
    },
    Devices {
        devices: Vec<Device>,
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
