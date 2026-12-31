//! The memory book, and choosing a machine for a job.
//!
//! A machine and the VMs on it share one book. The person sets how much of the
//! machine may be in use in total (70% unless changed), and a job is only sent
//! where it fits under that line.

use crate::proto::{Gpu, Kind, Resources, Task, Vm, VmwareInfo};
use crate::t;
use std::collections::HashSet;

/// What one active job holds on a machine.
#[derive(Debug, Clone, Default)]
pub struct Load {
    pub kind: Option<Kind>,
    pub reserved_mb: u64,
    pub used_mb: u64,
    pub cpus: u32,
    /// The test VM it uses, if any. The VM's memory is what is reserved.
    pub vm: String,
    /// The graphics card that it has to itself, if any.
    pub gpu: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Book {
    pub limit_mb: u64,
    pub available_mb: u64,
    pub vms_mb: u64,
    pub jobs_mb: u64,
    pub limit_cpus: f32,
    pub free_cpus: f32,
}

pub struct Machine<'a> {
    pub id: &'a str,
    pub name: &'a str,
    pub online: bool,
    pub res: &'a Resources,
    pub loads: &'a [Load],
    /// Whether it already has this project's files.
    pub has_files: bool,
    /// Why this job cannot go here, whatever the machine itself says.
    pub no: Option<String>,
}

pub fn book(res: &Resources, loads: &[Load]) -> Book {
    let claimed: HashSet<&str> = loads.iter().map(|l| l.vm.as_str()).filter(|v| !v.is_empty()).collect();
    // A VM is counted once: because it is on, or because a job is about to turn it on.
    let vms_mb: u64 = res.vms.iter().filter(|v| v.running || claimed.contains(v.name.as_str())).map(|v| v.memory_mb).sum();
    let not_on_yet: u64 = res.vms.iter().filter(|v| !v.running && claimed.contains(v.name.as_str())).map(|v| v.memory_mb).sum();
    let plain = || loads.iter().filter(|l| l.vm.is_empty());
    let jobs_mb: u64 = plain().map(|l| l.reserved_mb).sum();
    // A job that has just started has not used its share yet, so the machine
    // looks emptier than it is about to be.
    let unfilled: u64 = plain().map(|l| l.reserved_mb.saturating_sub(l.used_mb)).sum();

    let limit_mb = res.total_mb * u64::from(res.grants.memory_percent.min(100)) / 100;
    let in_use = res.total_mb.saturating_sub(res.free_mb);
    // Either what is in use plus what is promised, or the promises alone if the
    // system has not caught up with them. The larger one is the safe one.
    let spoken_for = (in_use + unfilled + not_on_yet).max(vms_mb + jobs_mb);

    let limit_cpus = res.cpus as f32 * f32::from(res.grants.cpu_percent.min(100)) / 100.0;
    let busy = res.cpu_busy * res.cpus as f32;
    let promised: u32 = loads.iter().map(|l| l.cpus).sum();
    Book {
        limit_mb,
        available_mb: limit_mb.saturating_sub(spoken_for),
        vms_mb,
        jobs_mb,
        limit_cpus,
        free_cpus: (limit_cpus - busy.max(promised as f32)).max(0.0),
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Place {
    pub machine: String,
    pub vm: String,
    pub gpu: String,
    pub reserve_mb: u64,
    pub cpus: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Fit {
    Yes(Place),
    /// Full now, but it would fit with less going on.
    Later(String),
    /// Not without the person changing something.
    No(String),
}

fn gb(mb: u64) -> String {
    format!("{:.1} GB", mb as f64 / 1024.0)
}

pub fn os_name(os: &str) -> &str {
    match os {
        "windows" => "Windows",
        "macos" => "Mac",
        "linux" => "Linux",
        o => o,
    }
}

fn kind_name(kind: Kind) -> String {
    match kind {
        Kind::Build => t!("編譯", "builds"),
        Kind::Test => t!("測試", "tests"),
        Kind::VmTest => t!("虛擬機測試", "VM tests"),
        Kind::Develop => t!("開發", "development"),
    }
}

/// Whether it takes no new work, because a new version is about to take over.
pub fn resting(res: &Resources) -> bool {
    matches!(res.update.state.as_str(), "jobs" | "installing")
}

/// Whether this machine can take the job, and if not, why, in plain words.
pub fn fit(m: &Machine, task: &Task) -> Fit {
    let res = m.res;
    let needs = &task.needs;
    if let Some(no) = &m.no {
        return Fit::No(no.clone());
    }
    if !needs.machine.is_empty() && needs.machine != m.name {
        return Fit::No(t!("這個任務指定在 {} 上跑", "this task is set to run on {}", needs.machine));
    }
    if !m.online {
        return Fit::Later(t!("沒有連線，可能在休眠或關機", "offline, perhaps asleep or switched off"));
    }
    if resting(res) {
        return Fit::Later(t!("正在換成新版", "changing to a new version"));
    }
    if !res.grants.allows(task.kind) {
        return Fit::No(t!("你還沒有允許它做{}", "you have not allowed it to do {}", kind_name(task.kind)));
    }
    // For a VM test the system that matters is the one inside the VM.
    if task.kind != Kind::VmTest && !needs.os.is_empty() && needs.os != res.os {
        return Fit::No(t!("需要 {}，它是 {}", "needs {}, but it runs {}", os_name(&needs.os), os_name(&res.os)));
    }
    let missing: Vec<&str> = needs.tools.iter().map(String::as_str).filter(|t| !res.tools.contains_key(*t)).collect();
    if !missing.is_empty() {
        return Fit::No(t!("沒有裝 {}", "{} is not installed", missing.join(", ")));
    }
    if !res.disks.is_empty() && !res.disks.iter().any(|d| d.work) && res.disk_free_mb == 0 {
        return Fit::No(t!("放工作的硬碟不見了", "the disk for work is gone"));
    }
    if res.disk_free_mb < needs.disk_mb.max(2048) {
        return Fit::No(t!("硬碟只剩 {}", "only {} of disk space left", gb(res.disk_free_mb)));
    }
    if task.kind == Kind::Develop {
        let sessions = m.loads.iter().filter(|l| l.kind == Some(Kind::Develop)).count();
        if sessions >= res.grants.max_sessions as usize {
            return Fit::Later(t!("已經在跑 {} 個開發工作，到上限了", "already running {} development sessions, the most allowed", sessions));
        }
    }

    let gpu = match needs.gpu_mb {
        0 => String::new(),
        mb => match pick_gpu(m, mb) {
            Ok(g) => g.id.clone(),
            Err(f) => return f,
        },
    };

    let b = book(res, m.loads);
    let (vm, need_mb, need_cpus) = if task.kind == Kind::VmTest {
        match pick_vm(m, task) {
            Ok(vm) => (vm.name.clone(), vm.memory_mb, vm.cpus.max(1)),
            Err(f) => return f,
        }
    } else {
        (String::new(), needs.memory_mb, needs.cpus.max(1))
    };

    if need_mb > b.limit_mb {
        return Fit::No(t!(
            "需要 {}，但它最多只能用 {}（總記憶體的 {}%）",
            "needs {}, but at most {} may be used ({}% of its memory)",
            gb(need_mb),
            gb(b.limit_mb),
            res.grants.memory_percent
        ));
    }
    if need_mb > b.available_mb {
        return Fit::Later(t!(
            "記憶體不夠：需要 {}，在 {}% 上限內只剩 {}",
            "not enough memory: needs {}, and under the {}% limit only {} is left",
            gb(need_mb),
            res.grants.memory_percent,
            gb(b.available_mb)
        ));
    }
    // CPU is a soft limit. When no other job is on the machine and it is not busy,
    // one may start even if it wants a little more than is free, or it could wait
    // for ever on a machine that is never perfectly idle.
    if need_cpus as f32 > b.free_cpus {
        let alone = m.loads.is_empty() && res.cpu_busy * 100.0 < f32::from(res.grants.cpu_percent);
        if !alone {
            return Fit::Later(t!(
                "處理器正忙：需要 {} 核心，在 {}% 上限內只剩 {:.1} 核心",
                "processor busy: needs {} cores, and under the {}% limit only {:.1} are free",
                need_cpus,
                res.grants.cpu_percent,
                b.free_cpus
            ));
        }
    }
    Fit::Yes(Place { machine: m.id.to_string(), vm, gpu, reserve_mb: need_mb, cpus: need_cpus })
}

/// A card goes to one job at a time. Two would only slow each other down, and how much
/// of a card's memory each of them has taken cannot be told on Windows.
fn pick_gpu<'a>(m: &'a Machine, need_mb: u64) -> Result<&'a Gpu, Fit> {
    let (all, percent) = (&m.res.gpus, u64::from(m.res.grants.gpu_percent.min(100)));
    if all.is_empty() {
        return Err(Fit::No(t!("沒有找到 NVIDIA 顯示卡", "no graphics card from NVIDIA was found")));
    }
    if percent == 0 {
        return Err(Fit::No(t!("你還沒有允許用它的顯示卡", "you have not allowed jobs to use its graphics card")));
    }
    let limit = |g: &Gpu| g.total_mb * percent / 100;
    let room = |g: &Gpu| limit(g).saturating_sub(g.used_mb);
    let most = all.iter().map(limit).max().unwrap_or(0);
    if need_mb > most {
        return Err(Fit::No(t!(
            "需要 {} 顯示記憶體，但它最多只能用 {}（上限 {}%）",
            "needs {} of graphics memory, but at most {} may be used (limit {}%)",
            gb(need_mb),
            gb(most),
            percent
        )));
    }
    let free: Vec<&Gpu> = all.iter().filter(|g| m.loads.iter().all(|l| l.gpu != g.id)).collect();
    // The smallest one that will do, so that the larger ones stay free.
    if let Some(g) = free.iter().copied().filter(|g| room(g) >= need_mb).min_by_key(|g| g.total_mb) {
        return Ok(g);
    }
    Err(Fit::Later(match free.iter().map(|g| room(g)).max() {
        None => t!("顯示卡正在做別的工作", "the graphics card is taken by another job"),
        Some(left) => t!(
            "顯示記憶體不夠：需要 {}，在 {}% 上限內只剩 {}",
            "not enough graphics memory: needs {}, and under the {}% limit only {} is left",
            gb(need_mb),
            percent,
            gb(left)
        ),
    }))
}

fn pick_vm<'a>(m: &'a Machine, task: &Task) -> Result<&'a Vm, Fit> {
    let broken = |v: &Option<VmwareInfo>| v.as_ref().filter(|v| !v.ready).map(|v| v.problem.clone());
    let wanted = task.vm.as_ref().map(|v| v.name.as_str()).unwrap_or("");
    let os = if task.needs.os.is_empty() { "windows" } else { &task.needs.os };
    let fits = m.res.vms.iter().filter(|v| v.test && (wanted.is_empty() || v.name == wanted) && v.guest_os == os);
    // Which of its VMs are on is not known while a program cannot be asked.
    let fits: Vec<&Vm> = fits.filter(|v| broken(if v.hyperv { &m.res.hyperv } else { &m.res.vmware }).is_none()).collect();
    if fits.is_empty() {
        if m.res.hyperv.as_ref().is_some_and(|h| h.looking) {
            return Err(Fit::Later(t!("還在看它有哪些虛擬機", "still looking which VMs it has")));
        }
        if let Some(why) = broken(&m.res.vmware) {
            return Err(Fit::No(t!("VMware 不能用：{}", "VMware cannot be used: {}", why)));
        }
        if let Some(why) = broken(&m.res.hyperv) {
            return Err(Fit::No(t!("Hyper-V 不能用：{}", "Hyper-V cannot be used: {}", why)));
        }
        return Err(Fit::No(t!("沒有符合的測試虛擬機", "no matching test VM")));
    }
    let taken: HashSet<&str> = m.loads.iter().map(|l| l.vm.as_str()).collect();
    // A test VM that is on but not ours may have the person's work in it.
    let free = fits.iter().filter(|v| !v.running && !taken.contains(v.name.as_str())).min_by_key(|v| v.memory_mb);
    free.copied().ok_or_else(|| Fit::Later(t!("測試虛擬機正在使用中", "the test VM is in use")))
}

/// Picks a machine: not busy first, then the most memory left, then the one that
/// already has the project's files. On failure returns every machine's reason
/// and whether waiting could help.
pub fn choose(machines: &[Machine], task: &Task) -> Result<Place, (Vec<String>, bool)> {
    let mut best: Option<((bool, u64, bool), Place)> = None;
    let mut why = Vec::new();
    let mut could_wait = false;
    for m in machines {
        match fit(m, task) {
            Fit::Yes(place) => {
                let calm = m.res.cpu_busy < 0.7;
                // Compare memory in whole gigabytes, so tiny differences do not beat having the files.
                let score = (calm, book(m.res, m.loads).available_mb / 1024, m.has_files);
                if best.as_ref().is_none_or(|(s, _)| score > *s) {
                    best = Some((score, place));
                }
            }
            Fit::Later(r) => {
                could_wait = true;
                why.push(t!("{}：{}", "{}: {}", m.name, r));
            }
            Fit::No(r) => why.push(t!("{}：{}", "{}: {}", m.name, r)),
        }
    }
    best.map(|(_, p)| p).ok_or((why, could_wait))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proto::{Grants, Needs};

    fn machine(total_gb: u64, used_gb: u64) -> Resources {
        Resources {
            os: "windows".into(),
            total_mb: total_gb * 1024,
            free_mb: (total_gb - used_gb) * 1024,
            cpus: 16,
            disk_free_mb: 100_000,
            tools: [("dotnet".to_string(), "dotnet".to_string())].into(),
            vmware: Some(VmwareInfo { ready: true, ..Default::default() }),
            grants: Grants { build: true, test: true, vmtest: true, develop: true, ..Default::default() },
            ..Default::default()
        }
    }
    fn vm(name: &str, gb: u64, running: bool, test: bool) -> Vm {
        Vm { name: name.into(), memory_mb: gb * 1024, cpus: 2, guest_os: "windows".into(), running, test, hyperv: false }
    }
    fn task(kind: Kind, gb: u64) -> Task {
        Task {
            kind,
            needs: Needs { memory_mb: gb * 1024, cpus: 2, ..Default::default() },
            steps: vec![],
            outputs: vec![],
            reuse: vec![],
            timeout_minutes: 0,
            vm: None,
            develop: None,
        }
    }
    fn load(gb: u64, used_gb: u64) -> Load {
        Load { kind: Some(Kind::Build), reserved_mb: gb * 1024, used_mb: used_gb * 1024, cpus: 2, ..Default::default() }
    }
    fn on<'a>(res: &'a Resources, loads: &'a [Load]) -> Machine<'a> {
        Machine { id: "id", name: "pc", online: true, res, loads, has_files: false, no: None }
    }

    #[test]
    fn seventy_percent_of_everything_is_the_line() {
        // 32 GB: the line is 22.4 GB, and 10 GB are already used by the system and other programs.
        let b = book(&machine(32, 10), &[]);
        assert_eq!(b.limit_mb, 32 * 1024 * 70 / 100);
        assert_eq!(b.available_mb, b.limit_mb - 10 * 1024);
        assert!((b.limit_cpus - 11.2).abs() < 0.01);
    }

    #[test]
    fn a_graphics_card_goes_to_one_job_at_a_time() {
        let card = |id: &str, gb: u64, used: u64| Gpu { id: id.into(), total_mb: gb * 1024, used_mb: used * 1024, ..Default::default() };
        let wants = |gb: u64| {
            let mut t = task(Kind::Build, 1);
            t.needs.gpu_mb = gb * 1024;
            t
        };
        let held = |id: &str| Load { gpu: id.into(), ..load(1, 1) };
        let on_card = |res: &Resources, loads: &[Load], gb: u64| match fit(&on(res, loads), &wants(gb)) {
            Fit::Yes(p) => p.gpu,
            Fit::Later(_) => "later".into(),
            Fit::No(_) => "no".into(),
        };
        let mut res = machine(32, 4);
        assert_eq!(on_card(&res, &[], 4), "no", "it has no card");
        res.gpus = vec![card("big", 24, 0), card("small", 8, 0)];
        // 90% of 8 GB is 7.2.
        assert_eq!((on_card(&res, &[], 7), on_card(&res, &[], 8), on_card(&res, &[], 22)), ("small".into(), "big".into(), "no".into()));
        assert_eq!(on_card(&res, &[held("small")], 4), "big");
        assert_eq!(on_card(&res, &[held("small"), held("big")], 4), "later");
        assert_eq!(on_card(&res, &[held("big")], 8), "later", "it is too much for the small one");
        // Something else on the machine uses it.
        res.gpus = vec![card("small", 8, 5)];
        assert_eq!((on_card(&res, &[], 2), on_card(&res, &[], 4)), ("small".into(), "later".into()));
        res.grants.gpu_percent = 0;
        assert_eq!(on_card(&res, &[], 2), "no", "it was not allowed");
        // Work that wants no card is not held up by any of this.
        assert!(matches!(fit(&on(&res, &[held("small")]), &task(Kind::Build, 1)), Fit::Yes(p) if p.gpu.is_empty()));
    }

    #[test]
    fn a_machine_past_the_line_has_nothing_left() {
        let res = machine(16, 13);
        assert_eq!(book(&res, &[]).available_mb, 0);
        assert!(matches!(fit(&on(&res, &[]), &task(Kind::Build, 1)), Fit::Later(_)));
    }

    #[test]
    fn a_job_that_has_not_filled_its_share_still_holds_it() {
        // 8 GB promised, 1 GB used so far: the other 7 GB must not be given away.
        let res = machine(32, 7);
        let fresh = book(&res, &[load(8, 1)]).available_mb;
        assert_eq!(fresh, 32 * 1024 * 70 / 100 - 14 * 1024);
        // Later the job uses all of it. The answer is the same, not double-counted.
        let later = book(&machine(32, 14), &[load(8, 8)]).available_mb;
        assert_eq!(fresh, later);
    }

    #[test]
    fn a_vm_counts_once_whether_on_or_about_to_be() {
        let claim = Load { kind: Some(Kind::VmTest), reserved_mb: 8 * 1024, used_mb: 0, cpus: 2, vm: "test".into(), ..Default::default() };
        let mut res = machine(32, 6);
        res.vms = vec![vm("test", 8, false, true)];
        let before = book(&res, std::slice::from_ref(&claim));
        assert_eq!((before.vms_mb, before.available_mb), (8 * 1024, 32 * 1024 * 70 / 100 - 14 * 1024));
        // Now it is on and has taken its memory.
        let mut res = machine(32, 14);
        res.vms = vec![vm("test", 8, true, true)];
        assert_eq!(book(&res, &[claim]), before);
    }

    #[test]
    fn running_vms_count_in_full_before_they_have_touched_their_memory() {
        let mut res = machine(32, 6);
        res.vms = vec![vm("daily", 16, true, false)];
        // In use says 6 GB, but 16 GB were promised to the VM.
        assert_eq!(book(&res, &[]).available_mb, 32 * 1024 * 70 / 100 - 16 * 1024);
    }

    #[test]
    fn memory_that_can_never_fit_is_told_apart_from_memory_that_is_busy() {
        let res = machine(16, 4);
        assert!(matches!(fit(&on(&res, &[]), &task(Kind::Build, 12)), Fit::No(_)));
        assert!(matches!(fit(&on(&res, &[]), &task(Kind::Build, 10)), Fit::Later(_)));
        assert!(matches!(fit(&on(&res, &[]), &task(Kind::Build, 6)), Fit::Yes(_)));
    }

    #[test]
    fn nothing_is_allowed_until_chosen() {
        let mut res = machine(64, 4);
        res.grants = Grants::default();
        for kind in [Kind::Build, Kind::Test, Kind::VmTest, Kind::Develop] {
            assert!(matches!(fit(&on(&res, &[]), &task(kind, 1)), Fit::No(_)), "{kind:?}");
        }
    }

    #[test]
    fn only_marked_vms_that_are_off_are_used() {
        let t = task(Kind::VmTest, 0);
        let mut res = machine(64, 4);
        res.vms = vec![vm("daily", 8, false, false)];
        assert!(matches!(fit(&on(&res, &[]), &t), Fit::No(_)), "an unmarked VM must never be picked");
        res.vms = vec![vm("test", 8, true, true)];
        assert!(matches!(fit(&on(&res, &[]), &t), Fit::Later(_)), "a VM the person has open must be left alone");
        res.vms = vec![vm("test", 8, false, true)];
        let Fit::Yes(p) = fit(&on(&res, &[]), &t) else { panic!() };
        assert_eq!((p.vm.as_str(), p.reserve_mb), ("test", 8 * 1024));
    }

    #[test]
    fn a_vm_of_one_program_does_not_wait_for_the_other() {
        let mut res = machine(32, 4);
        res.vms = vec![Vm { hyperv: true, ..vm("test", 4, false, true) }];
        res.vmware = Some(VmwareInfo { ready: false, problem: "XYZ".into(), ..Default::default() });
        assert!(matches!(fit(&on(&res, &[]), &task(Kind::VmTest, 0)), Fit::Yes(p) if p.vm == "test"));
        res.hyperv = Some(VmwareInfo { ready: false, problem: "ABC".into(), ..Default::default() });
        res.vmware = None;
        assert!(matches!(fit(&on(&res, &[]), &task(Kind::VmTest, 0)), Fit::No(r) if r.contains("ABC")));
    }

    #[test]
    fn a_broken_vmware_is_shown_as_the_reason() {
        let mut res = machine(64, 4);
        res.vms = vec![vm("test", 8, false, true)];
        res.vmware = Some(VmwareInfo { ready: false, problem: "XYZ".into(), ..Default::default() });
        assert!(matches!(fit(&on(&res, &[]), &task(Kind::VmTest, 0)), Fit::No(r) if r.contains("XYZ")));
    }

    #[test]
    fn a_windows_job_never_goes_to_a_mac() {
        let mut mac = machine(64, 4);
        mac.os = "macos".into();
        let mut t = task(Kind::Build, 1);
        t.needs.os = "windows".into();
        assert!(matches!(fit(&on(&mac, &[]), &t), Fit::No(_)));
    }

    #[test]
    fn cpu_waits_when_shared_but_a_big_job_may_run_alone() {
        let res = machine(64, 4);
        let mut t = task(Kind::Build, 1);
        t.needs.cpus = 16; // more than 70% of 16
        assert!(matches!(fit(&on(&res, &[]), &t), Fit::Yes(_)));
        assert!(matches!(fit(&on(&res, &[load(1, 1)]), &t), Fit::Later(_)));
        // Four cores wanted on a four-core machine that idles at a few percent.
        let mut small = machine(64, 4);
        (small.cpus, small.cpu_busy) = (4, 0.05);
        t.needs.cpus = 4;
        assert!(matches!(fit(&on(&small, &[]), &t), Fit::Yes(_)));
        let mut busy = machine(64, 4);
        busy.cpu_busy = 0.9;
        assert!(matches!(fit(&on(&busy, &[]), &t), Fit::Later(_)));
    }

    #[test]
    fn develop_sessions_are_capped() {
        let res = machine(64, 4);
        let one = Load { kind: Some(Kind::Develop), cpus: 1, ..Default::default() };
        assert!(matches!(fit(&on(&res, &[one]), &task(Kind::Develop, 1)), Fit::Later(_)));
    }

    #[test]
    fn picks_the_calm_machine_then_the_most_memory_then_the_files() {
        let (small, big) = (machine(32, 4), machine(64, 4));
        let mut busy = machine(128, 4);
        busy.cpu_busy = 0.72;
        busy.grants.cpu_percent = 100;
        let t = task(Kind::Build, 4);
        let m = |id: &'static str, res, has_files| Machine { id, name: id, online: true, res, loads: &[], has_files, no: None };
        assert_eq!(choose(&[m("small", &small, true), m("busy", &busy, true), m("big", &big, false)], &t).unwrap().machine, "big");
        assert_eq!(choose(&[m("a", &big, false), m("b", &big, true)], &t).unwrap().machine, "b");
        assert_eq!(choose(&[m("busy", &busy, false)], &t).unwrap().machine, "busy");
    }

    #[test]
    fn three_jobs_at_once_never_pass_the_line() {
        // Hand out jobs until nothing takes them, then check the promise was kept.
        let res = machine(32, 6);
        let t = task(Kind::Build, 5);
        let mut loads = vec![];
        while let Fit::Yes(p) = fit(&on(&res, &loads), &t) {
            loads.push(Load { kind: Some(Kind::Build), reserved_mb: p.reserve_mb, used_mb: 0, cpus: p.cpus, ..Default::default() });
        }
        assert_eq!(loads.len(), 3);
        assert!(6 * 1024 + loads.iter().map(|l| l.reserved_mb).sum::<u64>() <= 32 * 1024 * 70 / 100);
    }
}
