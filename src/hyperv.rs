//! Hyper-V, through Windows PowerShell and the module that comes with Hyper-V.
//!
//! Into the VM it goes by PowerShell Direct, which needs no network: only a
//! Windows user of the VM, and Windows 10 or Server 2016 or later in it. On this
//! side the account has to be a Hyper-V administrator.
//!
//! The scripts are fixed text. Whatever differs from call to call, names and
//! passwords included, goes in over standard input, so nothing of it is ever run
//! as a script or seen on a command line.

use crate::config::{Config, TestVm};
use crate::guest::CANCELLED;
use crate::proto::{Vm, VmwareInfo};
use crate::vmware::Survey;
use crate::{secret, sys, t};
use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tokio::io::AsyncWriteExt;
use tokio::sync::watch;

/// In front of a VM's id, where VMware's have the path of a file.
const MARK: &str = "hyperv:";
/// Looking takes PowerShell a second or two of work, so not all the time.
const LOOK_EVERY: Duration = Duration::from_secs(60);

pub fn ours(vmx: &str) -> bool {
    vmx.starts_with(MARK)
}

/// The id in it, if it is spelled as one.
fn id_of(vmx: &str) -> Result<&str> {
    let id = vmx.strip_prefix(MARK).context("not one of Hyper-V's")?;
    let plain = id.len() == 36 && id.bytes().enumerate().all(|(i, b)| if matches!(i, 8 | 13 | 18 | 23) { b == b'-' } else { b.is_ascii_hexdigit() });
    ensure!(plain, "bad VM id");
    Ok(id)
}

fn system32() -> PathBuf {
    std::env::var_os("SystemRoot").map(PathBuf::from).unwrap_or_else(|| r"C:\Windows".into()).join("System32")
}

/// Whether Hyper-V is turned on here. Its service is only there if so.
fn here() -> bool {
    cfg!(windows) && system32().join("vmms.exe").is_file()
}

// ---- PowerShell ----

const BEFORE: &str = "$ErrorActionPreference = 'Stop'; $ProgressPreference = 'SilentlyContinue'
function Say($v) { [Console]::Out.WriteLine('MB:' + [Convert]::ToBase64String([Text.Encoding]::UTF8.GetBytes((ConvertTo-Json -InputObject $v -Compress -Depth 5)))) }
try {
$a = [Text.Encoding]::UTF8.GetString([Convert]::FromBase64String([Console]::In.ReadToEnd().Trim())) | ConvertFrom-Json
";
const AFTER: &str = "
} catch { Say @{ error = [string]$_.Exception.Message }; exit 1 }";

fn powershell(script: &str) -> std::process::Command {
    let mut c = sys::quiet(system32().join(r"WindowsPowerShell\v1.0\powershell.exe"));
    c.args(["-NoLogo", "-NoProfile", "-NonInteractive", "-Command", &format!("{BEFORE}{script}{AFTER}")]);
    // Started from a newer PowerShell, this would name that one's modules.
    c.env_remove("PSModulePath").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    c
}

fn pass(args: &Value) -> String {
    data_encoding::BASE64.encode(args.to_string().as_bytes())
}

fn answer(out: &std::process::Output) -> Result<Value> {
    let text = String::from_utf8_lossy(&out.stdout);
    let said = text.lines().rev().find_map(|l| l.trim().strip_prefix("MB:"));
    let Some(said) = said else {
        let err = crate::runner::decode(&out.stderr);
        bail!("PowerShell: {} {}", out.status, err.trim().chars().take(500).collect::<String>());
    };
    let v: Value = serde_json::from_slice(&data_encoding::BASE64.decode(said.as_bytes())?)?;
    if let Some(e) = v["error"].as_str() {
        bail!("{}", e.trim());
    }
    Ok(v)
}

/// For quick questions about VMs on this machine.
fn ask(script: &str, args: &Value) -> Result<Value> {
    use std::io::Write;
    let mut child = powershell(script).spawn().context("PowerShell")?;
    child.stdin.take().context("stdin")?.write_all(pass(args).as_bytes())?;
    // One that hangs must not hang the rest.
    let id = child.id();
    let (done, wait) = std::sync::mpsc::channel();
    let t = std::thread::spawn(move || drop(done.send(child.wait_with_output())));
    match wait.recv_timeout(Duration::from_secs(90)) {
        Ok(out) => {
            let _ = t.join();
            answer(&out?)
        }
        Err(_) => {
            let _ = sys::quiet(system32().join("taskkill.exe")).args(["/F", "/PID", &id.to_string()]).output();
            bail!(t!("Hyper-V 沒有回應", "Hyper-V did not answer"))
        }
    }
}

// ---- Looking ----

const LOOK: &str = "
$me = [Security.Principal.WindowsIdentity]::GetCurrent()
$who = New-Object Security.Principal.WindowsPrincipal($me)
$may = $false
foreach ($g in 'S-1-5-32-578', 'S-1-5-32-544') { if ($who.IsInRole((New-Object Security.Principal.SecurityIdentifier($g)))) { $may = $true } }
if (-not $may) { Say @{ may = $false; who = $me.Name; vms = @() }; return }
$vms = @(Get-VM | ForEach-Object { @{
  id = [string]$_.Id; name = $_.Name; state = [string]$_.State; cpus = [int]$_.ProcessorCount
  mb = [long]([Math]::Max([long]$_.MemoryStartup, [long]$_.MemoryAssigned) / 1MB) } })
Say @{ may = $true; who = $me.Name; vms = $vms }";

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
struct Found {
    may: bool,
    who: String,
    vms: Vec<One>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
struct One {
    id: String,
    name: String,
    state: String,
    cpus: u32,
    mb: u64,
}

/// What is not off may have the person's work in it. Saved ones come from our own
/// tests too, as a snapshot of a VM that was on goes back to that.
fn is_on(state: &str) -> bool {
    !matches!(state, "Off" | "Saved")
}

struct Looked {
    at: Option<Instant>,
    busy: bool,
    found: Option<Result<Found, String>>,
}

static LOOKED: Mutex<Looked> = Mutex::new(Looked { at: None, busy: false, found: None });

pub fn recheck() {
    LOOKED.lock().unwrap_or_else(|e| e.into_inner()).at = None;
}

/// Starts to look again if it is time, and says what was found the last time.
fn look() -> Option<Result<Found, String>> {
    let mut l = LOOKED.lock().unwrap_or_else(|e| e.into_inner());
    if !l.busy && l.at.is_none_or(|t| t.elapsed() > LOOK_EVERY) {
        l.busy = true;
        std::thread::spawn(|| {
            let found = ask(LOOK, &json!({})).and_then(|v| Ok(serde_json::from_value::<Found>(v)?)).map_err(|e| format!("{e:#}"));
            *LOOKED.lock().unwrap_or_else(|e| e.into_inner()) = Looked { at: Some(Instant::now()), busy: false, found: Some(found) };
        });
    }
    l.found.clone()
}

/// Adds Hyper-V and its VMs to what was found of VMware.
pub fn add(s: &mut Survey, config: &Config) {
    if here()
        && let Some(found) = look()
    {
        put_in(s, config, found);
    }
}

fn put_in(s: &mut Survey, config: &Config, found: Result<Found, String>) {
    let mut info = VmwareInfo { product: "Hyper-V".into(), ready: true, ..Default::default() };
    match found {
        Err(e) => (info.ready, info.problem) = (false, e),
        Ok(f) if !f.may => {
            info.ready = false;
            info.problem = t!("這個帳號（{}）還不能用 Hyper-V", "this account ({}) may not use Hyper-V yet", f.who);
            info.account = f.who;
        }
        Ok(f) => {
            for v in f.vms {
                let key = format!("{MARK}{}", v.id);
                let test = config.test_vms.iter().find(|t| t.vmx.eq_ignore_ascii_case(&key));
                let base = test.map(|t| t.name.clone()).unwrap_or(v.name);
                let taken = |n: &String| s.vms.iter().any(|v| v.name == *n);
                let name = (1..).map(|n| if n == 1 { base.clone() } else { format!("{base} ({n})") }).find(|n| !taken(n)).unwrap_or_default();
                s.paths.push((name.clone(), key));
                // Hyper-V does not say what runs in a VM. The way in is there on Windows only.
                let guest_os = if test.is_some() { "windows" } else { "other" }.into();
                s.vms.push(Vm { name, memory_mb: v.mb, cpus: v.cpus, guest_os, running: is_on(&v.state), test: test.is_some(), hyperv: true });
            }
        }
    }
    s.hyperv = Some(info);
}

/// The checkpoints of a VM, by their names.
pub fn snapshots(vmx: &str) -> Result<Vec<String>> {
    let v = ask("Say @{ names = @(Get-VM -Id ([guid]$a.id) | Get-VMSnapshot | ForEach-Object { $_.Name }) }", &json!({ "id": id_of(vmx)? }))?;
    Ok(serde_json::from_value(v["names"].clone())?)
}

// ---- A VM that is being tested in ----

/// Opens a session in the VM. A name without a computer or domain is one of the VM's own.
const ENTER: &str = "
$word = New-Object Security.SecureString
foreach ($c in $a.password.ToCharArray()) { $word.AppendChar($c) }
$who = New-Object Management.Automation.PSCredential($a.user, $word)
if ($a.id) { $s = New-PSSession -VMId ([guid]$a.id) -Credential $who } else { $s = New-PSSession -ComputerName localhost -Credential $who }
";

const RUN: &str = "
$code = Invoke-Command -Session $s -ArgumentList $a.file, $a.desktop {
  param($file, $desktop)
  $ErrorActionPreference = 'Stop'
  if (-not $desktop) {
    # What a program writes as an error is no error of ours, only its code is.
    $ErrorActionPreference = 'Continue'
    & $env:ComSpec /d /c $file 2>&1 | Out-Null
    return $LASTEXITCODE
  }
  $on = @(Get-Process explorer -ErrorAction SilentlyContinue | Where-Object { $_.SessionId -gt 0 })
  if (-not $on) { throw 'NO-DESKTOP' }
  # Windows of a remote session are seen by nobody. A task of the user who is signed in has a desktop.
  $code = $file + '.code'; $wrap = $file + '.desk.cmd'; $name = 'masterbrain-' + [guid]::NewGuid()
  Set-Content -LiteralPath $wrap -Encoding Default -Value ('@call \"' + $file + '\"'), ('@echo %errorlevel%>\"' + $code + '\"')
  $as = New-ScheduledTaskPrincipal -UserId ([Security.Principal.WindowsIdentity]::GetCurrent().Name) -LogonType Interactive
  $how = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -ExecutionTimeLimit ([TimeSpan]::Zero)
  Register-ScheduledTask -TaskName $name -Principal $as -Settings $how -Action (New-ScheduledTaskAction -Execute $env:ComSpec -Argument ('/d /c \"' + $wrap + '\"')) | Out-Null
  Start-ScheduledTask -TaskName $name
  $idle = 0
  while (-not (Test-Path -LiteralPath $code)) {
    Start-Sleep -Milliseconds 500
    if ((Get-ScheduledTask -TaskName $name).State -eq 'Running') { $idle = 0 } else { $idle++ }
    if ($idle -gt 40) { throw 'the program did not start on the desktop' }
  }
  Start-Sleep -Milliseconds 300
  Unregister-ScheduledTask -TaskName $name -Confirm:$false
  return [int](Get-Content -LiteralPath $code | Select-Object -First 1)
}
Say @{ code = [int]($code | Select-Object -Last 1) }";

const PICTURE: &str = "
$ns = 'root\\virtualization\\v2'
$vm = Get-WmiObject -Namespace $ns -Class Msvm_ComputerSystem -Filter ('Name=''' + $a.id + '''')
$head = @($vm.GetRelated('Msvm_VideoHead'))[0]
$w = [int]$head.CurrentHorizontalResolution; $h = [int]$head.CurrentVerticalResolution
$all = Get-WmiObject -Namespace $ns -Class Msvm_VirtualSystemManagementService
$r = $all.GetVirtualSystemThumbnailImage($vm, $w, $h)
if (-not $r.ImageData) { throw 'no picture' }
Say @{ w = $w; h = $h; dots = [Convert]::ToBase64String([byte[]]$r.ImageData) }";

pub struct Guest {
    id: String,
    snapshot: String,
    user: String,
    password: String,
    cancel: watch::Receiver<bool>,
}

impl Guest {
    pub fn open(vm: &TestVm, cancel: watch::Receiver<bool>) -> Result<Guest> {
        let user = if vm.user.contains(['\\', '@']) { vm.user.clone() } else { format!(r".\{}", vm.user) };
        Ok(Guest { id: id_of(&vm.vmx)?.into(), snapshot: vm.snapshot.clone(), user, password: secret::open_text(&vm.password)?, cancel })
    }

    pub fn secrets(&self) -> Vec<String> {
        vec![self.password.clone()]
    }

    async fn tell(&self, limit: u64, script: &str, args: Value) -> Result<Value> {
        let mut all = json!({ "id": self.id });
        if let (Some(all), Value::Object(more)) = (all.as_object_mut(), args) {
            all.extend(more);
        }
        let call = async {
            let mut child = tokio::process::Command::from(powershell(script)).kill_on_drop(true).spawn().context("PowerShell")?;
            let mut to = child.stdin.take().context("stdin")?;
            to.write_all(pass(&all).as_bytes()).await?;
            drop(to);
            answer(&child.wait_with_output().await?)
        };
        tokio::select! {
            r = tokio::time::timeout(Duration::from_secs(limit), call) => r.map_err(|_| anyhow::anyhow!("{}", t!("虛擬機超過時間沒有回應", "the VM did not answer in time")))?,
            _ = crate::runner::raised(self.cancel.clone()) => bail!(CANCELLED),
        }
    }

    /// Does something inside the VM.
    async fn inside(&self, limit: u64, script: &str, mut args: Value) -> Result<Value> {
        (args["user"], args["password"]) = (json!(self.user), json!(self.password));
        self.tell(limit, &format!("{ENTER}try {{ {script} }} finally {{ Remove-PSSession $s }}"), args).await
    }

    pub fn is_on(&self) -> Result<bool> {
        let v = ask("Say @{ state = [string](Get-VM -Id ([guid]$a.id)).State }", &json!({ "id": self.id }))?;
        Ok(is_on(v["state"].as_str().unwrap_or("")))
    }

    /// Turns the VM off. Not cancelled by the job's own cancel.
    pub async fn off(&self) {
        let id = json!({ "id": self.id });
        let script = "$vm = Get-VM -Id ([guid]$a.id)
if ($vm.State -eq 'Saved') { Remove-VMSavedState -VM $vm } elseif ($vm.State -ne 'Off') { Stop-VM -VM $vm -TurnOff -Force }
Say @{}";
        let done = tokio::task::spawn_blocking(move || ask(script, &id)).await;
        if let Ok(Err(e)) = done {
            eprintln!("turning a test VM off: {e:#}");
        }
        recheck();
    }

    pub async fn revert(&self) -> Result<()> {
        let script = "$all = @(Get-VM -Id ([guid]$a.id) | Get-VMSnapshot | Where-Object { $_.Name -eq $a.snapshot })
if ($all.Count -ne 1) { throw ('NOT-ONE ' + $all.Count) }
Restore-VMSnapshot -VMSnapshot $all[0] -Confirm:$false
Say @{}";
        match self.tell(600, script, json!({ "snapshot": self.snapshot })).await {
            Err(e) if e.to_string().starts_with("NOT-ONE 0") => {
                bail!(t!("找不到檢查點「{}」", "there is no checkpoint \"{}\"", self.snapshot))
            }
            Err(e) if e.to_string().starts_with("NOT-ONE") => {
                bail!(t!("有好幾個檢查點都叫「{}」，請改掉其中的名稱", "several checkpoints are called \"{}\"; rename the others", self.snapshot))
            }
            r => r.map(drop),
        }
    }

    pub async fn start(&self, desktop: bool) -> Result<()> {
        self.tell(300, "Start-VM -VM (Get-VM -Id ([guid]$a.id)); Say @{}", json!({})).await?;
        recheck();
        let start = Instant::now();
        let mut last;
        loop {
            // Until Windows is up in it, nobody can sign in.
            match self.inside(60, "Say (Invoke-Command -Session $s { @{ desktop = @(Get-Process explorer -ErrorAction SilentlyContinue | Where-Object { $_.SessionId -gt 0 }).Count } })", json!({})).await {
                Ok(v) if !desktop || v["desktop"].as_u64().unwrap_or(0) > 0 => return Ok(()),
                Ok(_) => last = no_desktop(),
                Err(e) if *self.cancel.borrow() => return Err(e),
                Err(e) => last = format!("{e:#}"),
            }
            if start.elapsed() > Duration::from_secs(300) {
                bail!(t!("等了 5 分鐘還進不去虛擬機：{}", "could not get into the VM after 5 minutes: {}", last));
            }
            tokio::time::sleep(Duration::from_secs(3)).await;
        }
    }

    // By way of files with plain names: Copy-Item takes brackets in a path for a pattern.

    pub async fn put(&self, here: &Path, there: &str) -> Result<()> {
        let script = "$tmp = Invoke-Command -Session $s { [IO.Path]::GetTempFileName() }
Copy-Item -ToSession $s -LiteralPath $a.from -Destination $tmp -Force
Invoke-Command -Session $s -ArgumentList $tmp, $a.to { param($tmp, $to) $ErrorActionPreference = 'Stop'; [IO.File]::Copy($tmp, $to, $true); [IO.File]::Delete($tmp) }
Say @{}";
        self.inside(1800, script, json!({ "from": here, "to": there })).await.map(drop)
    }

    pub async fn get(&self, there: &str, here: &Path) -> Result<()> {
        let script = "$tmp = Invoke-Command -Session $s -ArgumentList $a.from { param($from) $ErrorActionPreference = 'Stop'; $t = [IO.Path]::GetTempFileName(); [IO.File]::Copy($from, $t, $true); $t }
$own = [IO.Path]::GetTempFileName()
Copy-Item -FromSession $s -LiteralPath $tmp -Destination $own -Force
[IO.File]::Copy($own, $a.to, $true); [IO.File]::Delete($own)
Invoke-Command -Session $s -ArgumentList $tmp { param($t) [IO.File]::Delete($t) }
Say @{}";
        self.inside(600, script, json!({ "from": there, "to": here })).await.map(drop)
    }

    pub async fn make_dir(&self, there: &str) -> Result<()> {
        let script = "Invoke-Command -Session $s -ArgumentList $a.to { param($d) $ErrorActionPreference = 'Stop'; [IO.Directory]::CreateDirectory($d) | Out-Null }; Say @{}";
        self.inside(120, script, json!({ "to": there })).await.map(drop)
    }

    /// Runs a command file and returns its exit code.
    pub async fn run(&self, there: &str, desktop: bool, limit: u64) -> Result<i32> {
        match self.inside(limit, RUN, json!({ "file": there, "desktop": desktop })).await {
            Ok(v) => Ok(i32::try_from(v["code"].as_i64().context("no exit code")?)?),
            Err(e) if e.to_string().contains("NO-DESKTOP") => bail!(no_desktop()),
            Err(e) => Err(e),
        }
    }

    pub async fn unpack(&self, pack: &str, to: &str) -> Result<()> {
        let script = "$r = Invoke-Command -Session $s -ArgumentList $a.from, $a.to { param($f, $d) & $env:SystemRoot\\System32\\tar.exe -xf $f -C $d 2>&1 | Out-Null; $LASTEXITCODE }
if ([int]($r | Select-Object -Last 1) -ne 0) { throw ('tar: ' + $r) }
Say @{}";
        self.inside(1800, script, json!({ "from": pack, "to": to })).await.map(drop)
    }

    pub async fn picture(&self, to: &Path) -> Result<()> {
        let v = self.tell(120, PICTURE, json!({})).await?;
        let size = |k: &str| v[k].as_u64().and_then(|n| u32::try_from(n).ok()).filter(|n| (1..=16384).contains(n)).context("no picture");
        let dots = data_encoding::BASE64.decode(v["dots"].as_str().unwrap_or("").as_bytes())?;
        Ok(std::fs::write(to, png(size("w")?, size("h")?, &dots)?)?)
    }
}

fn no_desktop() -> String {
    t!(
        "這個測試要在虛擬機的桌面上跑，但裡面沒有人登入。請在虛擬機登入測試帳號，再重新拍檢查點。",
        "this test runs on the VM's desktop, but nobody is signed in there. Sign in to the VM as the test user and make the checkpoint again."
    )
}

/// A picture file from what Hyper-V gives: two bytes for each dot, with five, six
/// and five bits of red, green and blue.
fn png(w: u32, h: u32, dots: &[u8]) -> Result<Vec<u8>> {
    use std::io::Write;
    ensure!(dots.len() >= w as usize * h as usize * 2, "part of the picture is missing");
    let mut pack = flate2::write::ZlibEncoder::new(vec![], flate2::Compression::fast());
    for line in dots.chunks_exact(w as usize * 2).take(h as usize) {
        let mut row = vec![0];
        for d in line.chunks_exact(2) {
            let v = u32::from(u16::from_le_bytes([d[0], d[1]]));
            row.extend([(v >> 11) * 255 / 31, ((v >> 5) & 63) * 255 / 63, (v & 31) * 255 / 31].map(|c| c as u8));
        }
        pack.write_all(&row)?;
    }
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut chunk = |kind: &[u8], body: &[u8]| {
        let mut crc = flate2::Crc::new();
        crc.update(kind);
        crc.update(body);
        out.extend((body.len() as u32).to_be_bytes());
        out.extend([kind, body].concat());
        out.extend(crc.sum().to_be_bytes());
    };
    chunk(b"IHDR", &[&w.to_be_bytes()[..], &h.to_be_bytes(), &[8, 2, 0, 0, 0]].concat());
    chunk(b"IDAT", &pack.finish()?);
    chunk(b"IEND", &[]);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "0f3c2a10-1111-2222-3333-444455556666";

    #[test]
    fn an_id_is_an_id() {
        assert_eq!(id_of(&format!("{MARK}{ID}")).unwrap(), ID);
        for bad in [ID.into(), format!("{MARK}x"), format!("{MARK}{}", ID.replace("0f", "' ")), format!("{MARK}{ID} ")] {
            assert!(id_of(&bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn vms_are_listed_beside_those_of_vmware() {
        let one = |id: &str, name: &str, state: &str| One { id: id.into(), name: name.into(), state: state.into(), cpus: 2, mb: 4096 };
        let config = Config {
            test_vms: vec![TestVm { name: "win-test".into(), vmx: format!("{MARK}{}", ID.to_uppercase()), ..Default::default() }],
            ..Default::default()
        };
        let mut s = Survey::default();
        s.vms.push(Vm { name: "erp".into(), ..Default::default() });
        let vms = vec![one(ID, "測試機", "Off"), one(&ID.replace('0', "9"), "erp", "Running")];
        put_in(&mut s, &config, Ok(Found { may: true, who: "pc\\me".into(), vms }));
        let v: Vec<_> = s.vms.iter().map(|v| (v.name.as_str(), v.guest_os.as_str(), v.running, v.test, v.hyperv)).collect();
        assert_eq!(v[1..], [("win-test", "windows", false, true, true), ("erp (2)", "other", true, false, true)]);
        assert!(s.hyperv.as_ref().unwrap().ready && s.paths.len() == 2 && s.paths.iter().all(|(_, p)| ours(p)));

        let mut s = Survey::default();
        put_in(&mut s, &config, Ok(Found { may: false, who: "pc\\me".into(), vms: vec![] }));
        let i = s.hyperv.unwrap();
        assert!(!i.ready && i.problem.contains("pc\\me") && s.vms.is_empty());
        assert!(is_on("Paused") && is_on("Running") && is_on("Starting") && !is_on("Off") && !is_on("Saved"));
    }

    /// A VM without a disk, made by the build's script: enough for everything but
    /// what happens inside.
    #[cfg(windows)]
    #[tokio::test]
    #[ignore = "needs Hyper-V and a VM called mb-drill"]
    async fn drives_a_real_vm() {
        let found: Found = serde_json::from_value(ask(LOOK, &json!({})).unwrap()).unwrap();
        println!("{found:?}");
        assert!(found.may && here());
        let vm = found.vms.iter().find(|v| v.name == "mb-drill").unwrap();
        assert!(vm.state == "Off" && vm.mb > 0 && vm.cpus > 0);
        let vmx = format!("{MARK}{}", vm.id);
        assert_eq!(snapshots(&vmx).unwrap(), ["clean"]);
        let (_stop, cancel) = watch::channel(false);
        let g = |snapshot: &str| Guest { id: vm.id.clone(), snapshot: snapshot.into(), user: "x".into(), password: "x".into(), cancel: cancel.clone() };
        assert!(g("other").revert().await.is_err());
        let g = g("clean");
        g.revert().await.unwrap();
        g.tell(300, "Start-VM -VM (Get-VM -Id ([guid]$a.id)); Say @{}", json!({})).await.unwrap();
        assert!(g.is_on().unwrap());
        tokio::time::sleep(Duration::from_secs(5)).await;
        let to = std::env::temp_dir().join("mb-drill.png");
        let picture = g.picture(&to).await;
        println!("picture: {picture:?}, {:?} bytes", std::fs::metadata(&to).map(|m| m.len()));
        println!("inside, where there is no system: {:?}", g.inside(60, "Say @{}", json!({})).await);
        g.off().await;
        assert!(!g.is_on().unwrap());
        picture.unwrap();
    }

    /// The same calls as into a VM, but into this very machine.
    #[cfg(windows)]
    #[tokio::test]
    #[ignore = "needs a user for this and remoting turned on"]
    async fn works_inside_a_session() {
        let var = |k: &str| std::env::var(k).unwrap();
        let (_stop, cancel) = watch::channel(false);
        let g =
            Guest { id: String::new(), snapshot: String::new(), user: format!(r".\{}", var("MB_USER")), password: var("MB_PASSWORD"), cancel: cancel.clone() };
        let d = crate::testutil::temp();
        let there = r"C:\masterbrain-drill\a b [1]";
        g.make_dir(there).await.unwrap();
        g.make_dir(there).await.unwrap();
        crate::testutil::write(d.path(), "s.cmd", "@echo off\r\necho 測試 %USERNAME%> \"%~dp0out.txt\"\r\necho x 1>&2\r\nexit /b 7\r\n");
        let file = |n: &str| format!(r"{there}\{n}");
        g.put(&d.path().join("s.cmd"), &file("s.cmd")).await.unwrap();
        assert_eq!(g.run(&file("s.cmd"), false, 60).await.unwrap(), 7);
        g.get(&file("out.txt"), &d.path().join("got.txt")).await.unwrap();
        assert!(std::fs::read_to_string(d.path().join("got.txt")).unwrap().contains(&var("MB_USER")));
        assert!(g.get(&file("none.txt"), &d.path().join("none")).await.is_err());
        let mut tar = tar::Builder::new(flate2::write::GzEncoder::new(std::fs::File::create(d.path().join("p.tar.gz")).unwrap(), flate2::Compression::fast()));
        tar.append_path_with_name(d.path().join("s.cmd"), "sub/in.cmd").unwrap();
        tar.into_inner().unwrap().finish().unwrap();
        g.put(&d.path().join("p.tar.gz"), &file("p.tar.gz")).await.unwrap();
        g.unpack(&file("p.tar.gz"), there).await.unwrap();
        g.get(&file(r"sub\in.cmd"), &d.path().join("back.cmd")).await.unwrap();
        println!("on a desktop: {:?}", g.run(&file("s.cmd"), true, 60).await);
        let wrong = Guest { password: "no".into(), id: String::new(), snapshot: String::new(), user: g.user.clone(), cancel };
        println!("wrong password: {:?}", wrong.make_dir(there).await.unwrap_err());
    }

    #[test]
    fn what_powershell_says_is_read_back() {
        let out = |text: &str| std::process::Output { status: Default::default(), stdout: text.into(), stderr: b"broken".to_vec() };
        let say = |v: Value| format!("noise\r\nMB:{}\r\n", pass(&v));
        assert_eq!(answer(&out(&say(json!({ "name": "測試" })))).unwrap()["name"], "測試");
        assert_eq!(answer(&out(&say(json!({ "error": "不行 " })))).unwrap_err().to_string(), "不行");
        assert!(answer(&out("")).unwrap_err().to_string().contains("broken"));
    }

    #[test]
    fn a_picture_is_a_png() {
        // Red, green, blue and white, two by two.
        let dots = [0x00, 0xf8, 0xe0, 0x07, 0x1f, 0x00, 0xff, 0xff];
        let p = png(2, 2, &dots).unwrap();
        assert!(p.starts_with(b"\x89PNG") && p.ends_with(&[0xae, 0x42, 0x60, 0x82]));
        let at = p.windows(4).position(|w| w == b"IDAT").unwrap();
        let mut raw = vec![];
        std::io::Read::read_to_end(&mut flate2::read::ZlibDecoder::new(&p[at + 4..]), &mut raw).unwrap();
        assert_eq!(raw, [0, 255, 0, 0, 0, 255, 0, 0, 0, 0, 255, 255, 255, 255]);
        assert!(png(3, 2, &dots).is_err());
    }
}
