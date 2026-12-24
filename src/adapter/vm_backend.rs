// SPDX-License-Identifier: MIT OR Apache-2.0
//! The VM-backed runner path (ROADMAP row 40, `docs/RUNNER-VM-PATH.md`): one runner in one Hyper-V VM that is a differencing
//! child of a read-only base, with no checkpoints, one NIC on a pool switch (no route off the host; the egress proxy is its only
//! way out, `docs/RUNNER-NETWORK.md`), destroyed when the runner ends.
//!
//! Two pieces behind seams, so every ordering rule is tested without Hyper-V:
//! * [`VmBackend`] is a [`RunnerBackend`]: verify the base once, create the child, start it, wait for the guest, call `started` with the
//!   VM's name (the transport then delivers the JIT config), wait for the runner to end, and **always** destroy the VM, whatever failed.
//! * [`VmHost`] is what acts on Hyper-V. [`ScriptHost`] builds each PowerShell script as text (quoted, prefix-checked, tested as text) and
//!   hands it to a [`Runner`]; nothing here has touched Hyper-V.
//!
//! **The guest channel** is PowerShell Direct with a **fresh password per VM** (PM ruling 2026-11-26; `adapter::guest_secret`): made
//! when the VM starts, handed to the host PowerShell on stdin, stored only as a DPAPI CurrentUser blob in `%LOCALAPPDATA%\antspawn\guests` (user and SYSTEM ACL only) and
//! deleted with the VM. Each guest script builds its `PSCredential` from that VM's blob inside the PowerShell process: the password
//! is never in the script text, an argument, a log or a result.

use std::net::{Ipv4Addr, SocketAddrV4};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use super::dispatch::{JitTransport, RunnerBackend};
use super::failed_logs::{self, Keep, LogFile, Sink};
use super::github::{RunnerGroup, Secret};
use crate::broker_proto::{VM_PREFIX, valid_vm_id};
use crate::hyperv::{Runner, quote};

/// The Hyper-V data-exchange (KVP) item that carries a VM's password to its guest; the guest startup task reads it from
/// `HKLM:\SOFTWARE\Microsoft\Virtual Machine\External`. The name is not secret.
pub const KVP_NAME: &str = "antspawn-guest-pw";
const KVP_NS_ROOT: &str = "root\\virtualization\\v2";
const KVP_NS: &str = "\\\\.\\root\\virtualization\\v2";

/// What acts on Hyper-V for one runner VM. Every method may fail with a reason; `destroy` is idempotent (a VM already gone is `Ok`).
pub trait VmHost: Send + Sync + 'static {
    /// Check the base disk against its pinned hash. Called once per backend, before the first VM.
    fn verify_base(&self) -> Result<(), String>;
    fn create(&self, vm: &str) -> Result<(), String>;
    fn start(&self, vm: &str) -> Result<(), String>;
    /// Give this VM its own Administrator password: store it for the host side and put it on the VM bus for the guest. Called once per
    /// VM, after `start`, with a password made for that VM alone.
    fn provision(&self, vm: &str, secret: &Secret) -> Result<(), String>;
    /// Wait until the guest answers (heartbeat), at most `limit`.
    fn wait_ready(&self, vm: &str, limit: Duration) -> Result<(), String>;
    /// Wait until the runner has ended, at most `limit`; `Ok` is a one-line account.
    fn wait_end(&self, vm: &str, limit: Duration) -> Result<String, String>;
    fn destroy(&self, vm: &str) -> Result<(), String>;
    /// The newest few runner `_diag` logs from the guest, as they are (not redacted: the caller redacts before anything is
    /// written). Called only after a failure, only when the operator turned failed-run logs on.
    fn read_logs(&self, vm: &str) -> Result<Vec<LogFile>, String>;
}

/// Is `name` one this backend makes (`antspawn-run-<group>-<n>`)? The sweep removes nothing else: not a broker VM, not a pilot VM.
fn runner_vm_name(name: &str) -> bool {
    valid_vm_id(name)
        && name
            .strip_prefix(VM_PREFIX)
            .and_then(|r| r.strip_prefix("run-"))
            .and_then(|r| r.rsplit_once('-'))
            .is_some_and(|(g, n)| {
                !g.is_empty() && !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())
            })
}

/// One runner per VM.
pub struct VmBackend<H: VmHost> {
    pub host: H,
    /// Longest a runner may live (the adapter's `job_timeout_s`).
    pub limit: Duration,
    /// Longest the guest may take to answer after start.
    pub ready: Duration,
    verified: OnceLock<()>,
    seq: AtomicU64,
    gate: Mutex<()>,
    failed: Option<FailedLogs>,
}

/// Failed-run logs for [`VmBackend`]: the operator's settings, where copies go, and the clock (seconds since the epoch).
pub struct FailedLogs {
    pub keep: Keep,
    pub sink: Arc<dyn Sink>,
    pub now: fn() -> u64,
}

/// Seconds since the epoch.
pub fn epoch_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

impl<H: VmHost> VmBackend<H> {
    pub fn new(host: H, limit: Duration, ready: Duration) -> Self {
        Self {
            host,
            limit,
            ready,
            verified: OnceLock::new(),
            seq: AtomicU64::new(0),
            gate: Mutex::new(()),
            failed: None,
        }
    }

    /// Keep redacted copies of the runner's logs when a runner fails after it started (off unless called, and still off when the
    /// settings say so).
    #[must_use]
    pub fn with_failed_logs(mut self, f: FailedLogs) -> Self {
        self.failed = Some(f);
        self
    }

    /// One line for the failure text: where the redacted logs went, or why none were kept. Never carries a log or a secret.
    fn failed_log_note(&self, vm: &str, password: &Secret) -> Option<String> {
        let f = self.failed.as_ref().filter(|f| f.keep.active())?;
        let note = match self.host.read_logs(vm) {
            Err(e) => format!(
                "failed-run logs not read: {}",
                e.replace(password.expose(), "<redacted>")
            ),
            Ok(files) => match failed_logs::keep(
                &f.keep,
                f.sink.as_ref(),
                (f.now)(),
                vm,
                files,
                &[password.expose()],
            ) {
                Ok(Some(k)) => format!(
                    "failed-run logs kept in {} ({} file(s), {} too large to keep)",
                    k.dir.display(),
                    k.written.len(),
                    k.dropped.len()
                ),
                Ok(None) => return None,
                Err(e) => format!(
                    "failed-run logs not kept: {}",
                    e.replace(password.expose(), "<redacted>")
                ),
            },
        };
        Some(note)
    }

    /// `antspawn-run-<group>-<n>`: the group name reduced to lowercase letters, digits and hyphens, so the name is always a valid VM id.
    fn vm_name(&self, group: &RunnerGroup) -> Result<String, String> {
        let g: String = group
            .name
            .to_ascii_lowercase()
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .take(24)
            .collect();
        let n = self.seq.fetch_add(1, Ordering::SeqCst);
        let name = format!("{VM_PREFIX}run-{g}-{n}");
        if valid_vm_id(&name) {
            Ok(name)
        } else {
            Err(format!("cannot make a VM name for group `{}`", group.name))
        }
    }

    fn teardown(&self, vm: &str, result: Result<String, String>) -> Result<String, String> {
        match (result, self.host.destroy(vm)) {
            (r, Ok(())) => r,
            (Ok(_), Err(d)) => Err(format!("the runner ended but VM {vm} was not removed: {d}")),
            (Err(e), Err(d)) => Err(format!("{e}; and VM {vm} was not removed: {d}")),
        }
    }
}

impl<H: VmHost> RunnerBackend for VmBackend<H> {
    fn run_one(
        &self,
        group: &RunnerGroup,
        started: &mut dyn FnMut(&str) -> Result<(), String>,
    ) -> Result<String, String> {
        // the base is hashed once; two runners never race the check
        {
            let _g = self.gate.lock().map_err(|_| "poisoned".to_string())?;
            if self.verified.get().is_none() {
                self.host.verify_base()?;
                let _ = self.verified.set(());
            }
        }
        let vm = self.vm_name(group)?;
        // from here a partly made VM may exist: every exit path destroys it
        let mut password: Option<Secret> = None;
        let mut runner_started = false;
        let up = (|| {
            self.host.create(&vm)?;
            self.host.start(&vm)?;
            let pw = password.insert(super::guest_secret::fresh()?);
            self.host.provision(&vm, pw)?;
            self.host.wait_ready(&vm, self.ready)?;
            started(&vm)?;
            runner_started = true;
            self.host.wait_end(&vm, self.limit)
        })();
        // a runner that never started has no log worth reading; one that did is read before the VM goes
        let up = match (up, &password) {
            (Err(e), Some(pw)) if runner_started => match self.failed_log_note(&vm, pw) {
                Some(note) => Err(format!("{e}; {note}")),
                None => Err(e),
            },
            (r, _) => r,
        };
        self.teardown(&vm, up)
    }
}

/// The guest's only network: one static address on the pool switch's /30, no gateway, no DNS server, and the egress proxy on the
/// host's end of that /30 (`docs/RUNNER-NETWORK.md`). The switch has no DHCP, so a guest nobody addressed reaches nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GuestNet {
    pub address: Ipv4Addr,
    pub proxy: SocketAddrV4,
}

impl GuestNet {
    /// Both ends must be the two different host addresses of one private /30.
    pub fn check(&self) -> Result<(), String> {
        let (g, p) = (u32::from(self.address), u32::from(*self.proxy.ip()));
        let host_address = |a: u32| matches!(a & 3, 1 | 2);
        if !self.address.is_private() || !self.proxy.ip().is_private() {
            return Err("guest_address and proxy must be private IPv4 addresses".into());
        }
        if g >> 2 != p >> 2 || g == p || !host_address(g) || !host_address(p) {
            return Err("guest_address and proxy must be the two host addresses of one /30".into());
        }
        if self.proxy.port() == 0 {
            return Err("proxy needs a port".into());
        }
        Ok(())
    }

    fn proxy_url(&self) -> String {
        format!("http://{}", self.proxy)
    }
}

/// Where the base and the VMs live, and what a VM looks like. Set by whoever starts the adapter, never by a job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VmHostConfig {
    /// The read-only base disk (`core-vendor-base.vhdx`), full path.
    pub base: String,
    /// Expected SHA-256 (64 hex digits) of the base. A base nobody pinned is not booted from.
    pub base_sha256: String,
    /// Folder the adapter's account has full control of: the differencing disks and VM files.
    pub vm_dir: String,
    /// The pool switch's name (Internal, forwarding off).
    pub switch: String,
    /// The guest's address and proxy on that switch.
    pub net: GuestNet,
    pub memory_mb: u32,
    pub vcpus: u8,
    /// Folder of the per-VM password blobs (`guest_secret::default_dir`): this user and SYSTEM only.
    pub secret_dir: std::path::PathBuf,
    /// The runner folder in the guest (holds `run.cmd` and `_diag`).
    pub runner_dir: String,
}

/// The real [`VmHost`]: scripts for a [`Runner`] (PowerShell on stdin). Nothing here has touched Hyper-V.
pub struct ScriptHost<R: Runner + Send + Sync + 'static> {
    pub runner: R,
    pub cfg: VmHostConfig,
}

fn join(dir: &str, leaf: &str) -> String {
    format!("{}\\{}", dir.trim_end_matches('\\'), leaf)
}

fn named(vm: &str) -> Result<String, String> {
    if valid_vm_id(vm) {
        quote(vm)
    } else {
        Err(format!(
            "refusing a VM name without the {VM_PREFIX} prefix or with odd characters"
        ))
    }
}

impl<R: Runner + Send + Sync + 'static> ScriptHost<R> {
    fn disk(&self, vm: &str) -> String {
        join(&self.cfg.vm_dir, &format!("{vm}.vhdx"))
    }

    /// Hash the base; a mismatch throws before any disk or VM exists.
    pub fn script_verify(&self) -> Result<String, String> {
        let h = &self.cfg.base_sha256;
        if h.len() != 64 || !h.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err("the base hash is not 64 hex digits".into());
        }
        Ok(format!(
            "$ErrorActionPreference='Stop'\nif ((Get-FileHash -Algorithm SHA256 -LiteralPath {}).Hash -ne {}) {{ throw 'base image does not match its pinned SHA-256' }}\n",
            quote(&self.cfg.base)?,
            quote(&h.to_ascii_uppercase())?
        ))
    }

    /// A differencing child of the base, a generation 2 VM with one NIC on the pool switch, static memory, no checkpoints,
    /// only the heartbeat and key-value-exchange integration services (PowerShell Direct rides the VM bus, not an integration service;
    /// the key-value exchange is how the guest receives its own password, `guest_secret`). Not started.
    pub fn script_create(&self, vm: &str) -> Result<String, String> {
        let n = named(vm)?;
        let base = quote(&self.cfg.base)?;
        let disk = quote(&self.disk(vm))?;
        let switch = quote(&self.cfg.switch)?;
        let mem = u64::from(self.cfg.memory_mb) * 1024 * 1024;
        Ok(format!(
            "$ErrorActionPreference='Stop'\n\
             New-VHD -Path {disk} -ParentPath {base} -Differencing | Out-Null\n\
             New-VM -Name {n} -Generation 2 -MemoryStartupBytes {mem} -VHDPath {disk} -SwitchName {switch} -Path {vmdir} | Out-Null\n\
             Set-VMMemory -VMName {n} -DynamicMemoryEnabled $false\n\
             Set-VMProcessor -VMName {n} -Count {cpus} -ExposeVirtualizationExtensions $false\n\
             Get-VMIntegrationService -VMName {n} | Where-Object {{ $_.Name -notin 'Heartbeat', 'Key-Value Pair Exchange' }} | Disable-VMIntegrationService\n\
             Set-VM -Name {n} -CheckpointType Disabled\n",
            vmdir = quote(&self.cfg.vm_dir)?,
            cpus = self.cfg.vcpus,
        ))
    }

    /// Every name that a runner VM may have left behind, one per line: VMs, differencing disks (a create that failed before
    /// `New-VM` leaves only the disk) and password blobs. Reads only; [`ScriptHost::sweep_orphans`] decides what goes.
    pub fn script_leftovers(&self) -> Result<String, String> {
        let vmdir = quote(&self.cfg.vm_dir)?;
        let secrets = quote(&self.cfg.secret_dir.display().to_string())?;
        Ok(format!(
            "$ErrorActionPreference='Stop'\n\
             Get-VM | ForEach-Object {{ $_.Name }}\n\
             foreach ($p in @(@({vmdir}, '.vhdx'), @({secrets}, '.cred'))) {{\n\
             \x20 if (Test-Path -LiteralPath $p[0]) {{ Get-ChildItem -LiteralPath $p[0] -File -Force | Where-Object {{ $_.Extension -eq $p[1] }} | ForEach-Object {{ $_.BaseName }} }}\n\
             }}\n"
        ))
    }

    /// Destroy every runner VM (and stray disk or blob) an earlier adapter left. Only safe while no other adapter on this host has a
    /// runner up, so the caller must hold the adapter's single-instance lock. Returns the names removed; every one is tried, and any
    /// failure is an error.
    pub fn sweep_orphans(&self) -> Result<Vec<String>, String> {
        let out = self.runner.run(&self.script_leftovers()?)?;
        let names: std::collections::BTreeSet<&str> = out
            .lines()
            .map(str::trim)
            .filter(|n| runner_vm_name(n))
            .collect();
        let mut removed = Vec::new();
        let mut failed = Vec::new();
        for n in names {
            match self.destroy(n) {
                Ok(()) => removed.push(n.to_string()),
                Err(e) => failed.push(format!("{n}: {e}")),
            }
        }
        if failed.is_empty() {
            Ok(removed)
        } else {
            Err(format!("could not remove orphans: {}", failed.join("; ")))
        }
    }

    pub fn script_start(&self, vm: &str) -> Result<String, String> {
        Ok(format!(
            "$ErrorActionPreference='Stop'\nStart-VM -Name {}\n",
            named(vm)?
        ))
    }

    /// Poll the heartbeat until OK, then PowerShell Direct (with the DPAPI credential) until the guest answers a command: the heartbeat
    /// comes up before the guest accepts a session (measured 2026-11-22), so only the second answer means `started` may deliver.
    /// Exit non-zero if either does not arrive within `secs` in all.
    pub fn script_ready(&self, vm: &str, secs: u64) -> Result<String, String> {
        let n = named(vm)?;
        let pre = crate::adapter::guest_secret::credential_preamble(&self.cfg.secret_dir, vm)?;
        let seal = self.script_seal(vm)?;
        let net = self.script_network(vm)?;
        Ok(format!(
            "$ErrorActionPreference='Stop'\n{pre}$end = (Get-Date).AddSeconds({secs})\n\
             while ((Get-VMIntegrationService -VMName {n} -Name Heartbeat).PrimaryStatusDescription -ne 'OK') {{\n\
             \x20 if ((Get-Date) -gt $end) {{ throw 'no heartbeat in time' }}\n  Start-Sleep -Seconds 1\n}}\n\
             while ($true) {{\n\
             \x20 try {{ if (Invoke-Command -VMName {n} -Credential $cred -ScriptBlock {{ 'up' }} -ErrorAction Stop) {{ break }} }} catch {{ }}\n\
             \x20 if ((Get-Date) -gt $end) {{ throw 'the guest did not answer PowerShell Direct in time' }}\n  Start-Sleep -Seconds 2\n}}\n{seal}{net}"
        ))
    }

    /// Give the guest its static address and the proxy, then read back: that address, no default route, no DNS server. Uses the
    /// `$cred` the caller's preamble made. This configures the guest, it does not confine it: the switch and the host firewall do.
    fn script_network(&self, vm: &str) -> Result<String, String> {
        let n = named(vm)?;
        self.cfg.net.check()?;
        let address = quote(&self.cfg.net.address.to_string())?;
        let url = quote(&self.cfg.net.proxy_url())?;
        Ok(format!(
            "Invoke-Command -VMName {n} -Credential $cred -ArgumentList {address},{url} -ScriptBlock {{\n\
             \x20 param($address, $proxy)\n\
             \x20 $ErrorActionPreference = 'Stop'\n\
             \x20 $nic = @(Get-NetAdapter)\n\
             \x20 if ($nic.Count -ne 1) {{ throw \"the guest has $($nic.Count) network adapters, want 1\" }}\n\
             \x20 $i = $nic[0].ifIndex\n\
             \x20 Set-NetIPInterface -InterfaceIndex $i -AddressFamily IPv4 -Dhcp Disabled\n\
             \x20 Get-NetIPAddress -InterfaceIndex $i -AddressFamily IPv4 -ErrorAction SilentlyContinue | Remove-NetIPAddress -Confirm:$false\n\
             \x20 New-NetIPAddress -InterfaceIndex $i -IPAddress $address -PrefixLength 30 | Out-Null\n\
             \x20 foreach ($v in 'HTTPS_PROXY', 'HTTP_PROXY') {{ [Environment]::SetEnvironmentVariable($v, $proxy, 'Machine') }}\n\
             \x20 if (-not (Get-NetIPAddress -InterfaceIndex $i -IPAddress $address -ErrorAction SilentlyContinue)) {{ throw 'the guest address did not take' }}\n\
             \x20 if (Get-NetRoute -DestinationPrefix '0.0.0.0/0' -ErrorAction SilentlyContinue) {{ throw 'the guest has a default route' }}\n\
             \x20 if (@((Get-DnsClientServerAddress -InterfaceIndex $i -AddressFamily IPv4).ServerAddresses).Count -ne 0) {{ throw 'the guest has a DNS server' }}\n\
             }}\n"
        ))
    }

    /// Take the password off the VM bus once the guest has answered with it, so the job cannot read it from the guest registry. The
    /// item is removed by name; no value is needed.
    fn script_seal(&self, vm: &str) -> Result<String, String> {
        let n = named(vm)?;
        Ok(format!(
            "$vmo = Get-WmiObject -Namespace {KVP_NS_ROOT} -Class Msvm_ComputerSystem -Filter \"ElementName={n}\"\n\
             $svc = Get-WmiObject -Namespace {KVP_NS_ROOT} -Class Msvm_VirtualSystemManagementService\n\
             $item = ([wmiclass]'{KVP_NS}:Msvm_KvpExchangeDataItem').CreateInstance()\n\
             $item.Name = '{KVP_NAME}'; $item.Data = ''; $item.Source = 0\n\
             $r = $svc.RemoveKvpItems($vmo, @($item.PSBase.GetText(1)))\n\
             if ($r.ReturnValue -ne 0 -and $r.ReturnValue -ne 4096) {{ throw \"could not take the guest password off the VM bus ($($r.ReturnValue))\" }}\n"
        ))
    }

    /// Reads the password from **stdin**, makes the folder user-and-SYSTEM only (ACL read back, before any secret is written), stores it as a CurrentUser DPAPI blob in this VM's file, and puts it on the VM bus as a data
    /// exchange item that the guest's startup task (`scripts/guest-bootstrap.ps1`) reads. The script carries names and paths only.
    pub fn script_provision(&self, vm: &str) -> Result<String, String> {
        let n = named(vm)?;
        let file = quote(
            &crate::adapter::guest_secret::vm_file(&self.cfg.secret_dir, vm)?
                .display()
                .to_string(),
        )?;
        let dir = quote(&self.cfg.secret_dir.display().to_string())?;
        Ok(format!(
            "$ErrorActionPreference='Stop'\n\
             $pw = [Console]::In.ReadToEnd().Trim()\n\
             if (-not $pw) {{ throw 'no guest password on stdin' }}\n\
             try {{\n\
             \x20 Add-Type -AssemblyName System.Security\n\
             \x20 if (-not (Test-Path -LiteralPath {dir})) {{ New-Item -ItemType Directory -Path {dir} -Force | Out-Null }}\n\
             \x20 & icacls.exe {dir} /reset | Out-Null\n\
             \x20 if ($LASTEXITCODE -ne 0) {{ throw 'icacls /reset failed on the guest secret folder' }}\n\
             \x20 $me = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value\n\
             \x20 & icacls.exe {dir} /inheritance:r /grant:r \"*$($me):(OI)(CI)F\" '*S-1-5-18:(OI)(CI)F' | Out-Null\n\
             \x20 if ($LASTEXITCODE -ne 0) {{ throw 'icacls failed on the guest secret folder' }}\n\
             \x20 $ids = @((New-Object IO.DirectoryInfo({dir})).GetAccessControl().GetAccessRules($true, $true, [Security.Principal.SecurityIdentifier]) | ForEach-Object {{ $_.IdentityReference.Value }} | Sort-Object -Unique)\n\
             \x20 if ($ids.Count -ne 2 -or @($ids | Where-Object {{ $_ -notin @($me, 'S-1-5-18') }}).Count -gt 0) {{ throw \"guest secret folder ACL is not this user and SYSTEM only: $($ids -join ', ')\" }}\n\
             \x20 $blob = [Security.Cryptography.ProtectedData]::Protect([Text.Encoding]::UTF8.GetBytes($pw), $null, 'CurrentUser')\n\
             \x20 [IO.File]::WriteAllText({file}, (($blob | ForEach-Object {{ $_.ToString('x2') }}) -join ''))\n\
             \x20 $vmo = Get-WmiObject -Namespace {KVP_NS_ROOT} -Class Msvm_ComputerSystem -Filter \"ElementName={n}\"\n\
             \x20 $svc = Get-WmiObject -Namespace {KVP_NS_ROOT} -Class Msvm_VirtualSystemManagementService\n\
             \x20 $item = ([wmiclass]'{KVP_NS}:Msvm_KvpExchangeDataItem').CreateInstance()\n\
             \x20 $item.Name = '{KVP_NAME}'; $item.Data = $pw; $item.Source = 0\n\
             \x20 $r = $svc.AddKvpItems($vmo, @($item.PSBase.GetText(1)))\n\
             \x20 if ($r.ReturnValue -ne 0 -and $r.ReturnValue -ne 4096) {{ throw \"could not put the guest password on the VM bus ($($r.ReturnValue))\" }}\n\
             }} finally {{ $pw = $null }}\n"
        ))
    }

    /// Over PowerShell Direct: wait for `Runner.Listener` to appear in the guest, then for it to be gone (or the VM to be off), at
    /// most `secs` from now. The credential comes from the DPAPI file inside this script; nothing here carries the password.
    pub fn script_wait_end(&self, vm: &str, secs: u64) -> Result<String, String> {
        let n = named(vm)?;
        let pre = crate::adapter::guest_secret::credential_preamble(&self.cfg.secret_dir, vm)?;
        Ok(format!(
            "$ErrorActionPreference='Stop'
{pre}$end = (Get-Date).AddSeconds({secs})
$seen = $false
             while ($true) {{
               if ((Get-VM -Name {n}).State -ne 'Running') {{ break }}
               $up = $false
               try {{ $up = [bool](Invoke-Command -VMName {n} -Credential $cred -ScriptBlock {{ Get-Process -Name 'Runner.Listener' -ErrorAction SilentlyContinue }}) }} catch {{ if ($seen) {{ break }} }}
               if ($up) {{ $seen = $true }} elseif ($seen) {{ break }}
               if ((Get-Date) -gt $end) {{ throw 'the runner did not end in time' }}
               Start-Sleep -Seconds 2
}}
"
        ))
    }

    /// Over PowerShell Direct: print `FILE <name> <base64>` for each of the newest `*.log` files in the runner's `_diag` folder, at
    /// most [`failed_logs::MAX_FILES`], reading at most one byte more than [`failed_logs::MAX_FILE_BYTES`] of each (so the caller can
    /// tell an oversize file and drop it whole). Reads only; the credential comes from the DPAPI file inside this script.
    pub fn script_read_logs(&self, vm: &str) -> Result<String, String> {
        let n = named(vm)?;
        let pre = crate::adapter::guest_secret::credential_preamble(&self.cfg.secret_dir, vm)?;
        let dir = quote(&self.cfg.runner_dir)?;
        let (max, cap) = (failed_logs::MAX_FILES, failed_logs::MAX_FILE_BYTES + 1);
        Ok(format!(
            "$ErrorActionPreference='Stop'\n{pre}Invoke-Command -VMName {n} -Credential $cred -ArgumentList {dir},{max},{cap} -ScriptBlock {{\n\
             \x20 param($dir, $max, $cap)\n\
             \x20 $d = Join-Path $dir '_diag'\n\
             \x20 if (-not (Test-Path -LiteralPath $d)) {{ return }}\n\
             \x20 Get-ChildItem -LiteralPath $d -File -Filter '*.log' | Sort-Object LastWriteTime -Descending | Select-Object -First $max | ForEach-Object {{\n\
             \x20   $fs = [IO.File]::Open($_.FullName, 'Open', 'Read', 'ReadWrite')\n\
             \x20   try {{\n\
             \x20     $buf = New-Object byte[] $cap; $got = 0\n\
             \x20     while ($got -lt $cap) {{ $r = $fs.Read($buf, $got, $cap - $got); if ($r -le 0) {{ break }}; $got += $r }}\n\
             \x20   }} finally {{ $fs.Dispose() }}\n\
             \x20   'FILE ' + $_.Name + ' ' + [Convert]::ToBase64String($buf, 0, $got)\n\
             \x20 }}\n\
             }}\n"
        ))
    }

    /// Idempotent, and removes only what carries our prefix: the VM (power cut), its differencing disk.
    pub fn script_destroy(&self, vm: &str) -> Result<String, String> {
        let n = named(vm)?;
        let disk = quote(&self.disk(vm))?;
        // `New-VM -Path` leaves an empty folder named for the VM; remove it only when it holds no file
        let folder = quote(&join(&self.cfg.vm_dir, vm))?;
        // the VM's own password blob goes with it (only that VM's file)
        let blob = quote(
            &crate::adapter::guest_secret::vm_file(&self.cfg.secret_dir, vm)?
                .display()
                .to_string(),
        )?;
        Ok(format!(
            "$ErrorActionPreference='Stop'\n\
             $v = Get-VM -Name {n} -ErrorAction SilentlyContinue\n\
             if ($v) {{ if ($v.State -ne 'Off') {{ Stop-VM -Name {n} -TurnOff -Force }}; Remove-VM -Name {n} -Force }}\n\
             if (Test-Path -LiteralPath {disk}) {{ Remove-Item -LiteralPath {disk} -Force }}\n\
             if ((Test-Path -LiteralPath {folder}) -and -not (Get-ChildItem -LiteralPath {folder} -Force -Recurse -File)) {{ Remove-Item -LiteralPath {folder} -Recurse -Force }}\n\
             if (Test-Path -LiteralPath {blob}) {{ Remove-Item -LiteralPath {blob} -Force }}\n"
        ))
    }
}

impl<R: Runner + Send + Sync + 'static> VmHost for ScriptHost<R> {
    fn verify_base(&self) -> Result<(), String> {
        self.runner.run(&self.script_verify()?).map(|_| ())
    }
    fn create(&self, vm: &str) -> Result<(), String> {
        self.runner.run(&self.script_create(vm)?).map(|_| ())
    }
    fn start(&self, vm: &str) -> Result<(), String> {
        self.runner.run(&self.script_start(vm)?).map(|_| ())
    }
    fn provision(&self, vm: &str, secret: &Secret) -> Result<(), String> {
        let script = self.script_provision(vm)?;
        // an error text never carries the password, whatever the runner put in it
        self.runner
            .run_with_input(&script, secret.expose())
            .map(|_| ())
            .map_err(|e| e.replace(secret.expose(), "<redacted>"))
    }
    fn wait_ready(&self, vm: &str, limit: Duration) -> Result<(), String> {
        self.runner
            .run(&self.script_ready(vm, limit.as_secs().max(1))?)
            .map(|_| ())
    }
    fn wait_end(&self, vm: &str, limit: Duration) -> Result<String, String> {
        self.runner
            .run(&self.script_wait_end(vm, limit.as_secs().max(1))?)
            .map(|_| "runner ended".to_string())
    }
    fn destroy(&self, vm: &str) -> Result<(), String> {
        self.runner.run(&self.script_destroy(vm)?).map(|_| ())
    }
    fn read_logs(&self, vm: &str) -> Result<Vec<LogFile>, String> {
        let out = self.runner.run(&self.script_read_logs(vm)?)?;
        Ok(failed_logs::parse_output(&out))
    }
}

/// The one-time runner registration into the guest, over PowerShell Direct (ROADMAP row 40; PM task 2026-11-22). The JIT config
/// reaches the host PowerShell on its **stdin** and the guest as an `Invoke-Command` argument over the VM bus; there it becomes
/// `ACTIONS_RUNNER_INPUT_JITCONFIG` in the one child that starts the runner, and the guest variable holding it is cleared at once.
/// It is never in a script, a command line, a file, a log, a status file or the disk image, and an error never carries it.
pub struct VmTransport<R: Runner + Send + Sync + 'static> {
    pub runner: R,
    /// Folder of the per-VM password blobs (`guest_secret::default_dir`).
    pub secret_dir: std::path::PathBuf,
    /// The runner folder in the guest (the image's `C:\runner`, holding `run.cmd`).
    pub runner_dir: String,
    /// The guest's proxy, set in the runner's environment (the session that starts it may predate the machine-wide value).
    pub net: GuestNet,
}

/// A JIT config is about 4 KiB; the same limits as `spawn-jit-shim`: non-empty, at most 64 KiB, base64 characters only.
fn plausible_jit(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64 * 1024
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'=' | b'-' | b'_'))
}

impl<R: Runner + Send + Sync + 'static> VmTransport<R> {
    /// The script that takes the config from stdin. It holds no secret: only names and paths.
    pub fn script_deliver(&self, vm: &str) -> Result<String, String> {
        let n = named(vm)?;
        let pre = crate::adapter::guest_secret::credential_preamble(&self.secret_dir, vm)?;
        let dir = quote(&self.runner_dir)?;
        self.net.check()?;
        let url = quote(&self.net.proxy_url())?;
        Ok(format!(
            "$ErrorActionPreference='Stop'\n{pre}$j = [Console]::In.ReadToEnd().Trim()\n\
             if (-not $j) {{ throw 'no JIT config on stdin' }}\n\
             try {{\n\
             \x20 Invoke-Command -VMName {n} -Credential $cred -ArgumentList $j,{dir},{url} -ScriptBlock {{\n\
             \x20   param($j, $dir, $proxy)\n\
             \x20   $psi = New-Object System.Diagnostics.ProcessStartInfo 'cmd.exe'\n\
             \x20   $psi.Arguments = '/c run.cmd'\n\
             \x20   $psi.WorkingDirectory = $dir\n\
             \x20   $psi.UseShellExecute = $false\n\
             \x20   $psi.EnvironmentVariables['ACTIONS_RUNNER_INPUT_JITCONFIG'] = $j\n\
             \x20   $psi.EnvironmentVariables['HTTPS_PROXY'] = $proxy\n\
             \x20   $psi.EnvironmentVariables['HTTP_PROXY'] = $proxy\n\
             \x20   $j = $null\n\
             \x20   $p = [System.Diagnostics.Process]::Start($psi)\n\
             \x20   $psi = $null\n\
             \x20   'started'\n\
             \x20 }}\n\
             }} finally {{ $j = $null }}\n"
        ))
    }
}

impl<R: Runner + Send + Sync + 'static> JitTransport for VmTransport<R> {
    fn deliver(&self, vm: &str, jit: &Secret) -> Result<(), String> {
        if !plausible_jit(jit.expose()) {
            return Err(
                "the JIT config is empty, oversized or not base64; refused before it left the host"
                    .into(),
            );
        }
        let script = self.script_deliver(vm)?;
        match self.runner.run_with_input(&script, jit.expose()) {
            Ok(out) if out.trim() == "started" => Ok(()),
            Ok(_) => Err("the guest did not confirm the runner started".into()),
            // whatever the failure text says, it never carries the config
            Err(e) => Err(e.replace(jit.expose(), "<redacted>")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[derive(Default)]
    struct Fake {
        calls: Arc<Mutex<Vec<String>>>,
        secrets: Arc<Mutex<Vec<String>>>,
        limits: Arc<Mutex<Vec<(&'static str, Duration)>>>,
        fail_at: Option<&'static str>,
        destroy_fails: bool,
        logs: Vec<LogFile>,
        echo_password: bool,
        reads: Arc<Mutex<u32>>,
        read_fails: bool,
    }
    impl Fake {
        fn step(&self, what: &str, vm: &str) -> Result<(), String> {
            self.calls
                .lock()
                .unwrap()
                .push(format!("{what} {vm}").trim().to_string());
            if self.fail_at == Some(what) {
                Err(format!("{what} failed"))
            } else {
                Ok(())
            }
        }
    }
    impl VmHost for Fake {
        fn verify_base(&self) -> Result<(), String> {
            self.step("verify", "")
        }
        fn create(&self, vm: &str) -> Result<(), String> {
            self.step("create", vm)
        }
        fn start(&self, vm: &str) -> Result<(), String> {
            self.step("start", vm)
        }
        fn provision(&self, vm: &str, secret: &Secret) -> Result<(), String> {
            self.secrets
                .lock()
                .unwrap()
                .push(secret.expose().to_string());
            self.step("provision", vm)
        }
        fn wait_ready(&self, vm: &str, limit: Duration) -> Result<(), String> {
            self.limits.lock().unwrap().push(("ready", limit));
            self.step("ready", vm)
        }
        fn wait_end(&self, vm: &str, limit: Duration) -> Result<String, String> {
            self.limits.lock().unwrap().push(("end", limit));
            self.step("end", vm).map(|()| "runner ended".into())
        }
        fn destroy(&self, vm: &str) -> Result<(), String> {
            self.step("destroy", vm)?;
            if self.destroy_fails {
                Err("locked".into())
            } else {
                Ok(())
            }
        }
        fn read_logs(&self, vm: &str) -> Result<Vec<LogFile>, String> {
            *self.reads.lock().unwrap() += 1;
            self.step("read_logs", vm)?;
            if self.read_fails {
                return Err("no session".into());
            }
            let mut v = self.logs.clone();
            if self.echo_password {
                let pw = self
                    .secrets
                    .lock()
                    .unwrap()
                    .last()
                    .cloned()
                    .unwrap_or_default();
                v.push(LogFile {
                    name: "Runner_echo.log".into(),
                    bytes: format!(
                        "the guest password is {pw} and again {}",
                        base64::Engine::encode(&base64::engine::general_purpose::STANDARD, &pw)
                    )
                    .into_bytes(),
                });
            }
            Ok(v)
        }
    }

    fn group() -> RunnerGroup {
        RunnerGroup {
            name: "Antspawn Account".into(),
            repos: vec!["O/a".into()],
            labels: vec!["x".into()],
            launcher: "hyperv-vm".into(),
            task: None,
            pipe: None,
            egress: Vec::new(),
            egress_listen: Vec::new(),
        }
    }

    fn backend(f: Fake) -> (VmBackend<Fake>, Arc<Mutex<Vec<String>>>) {
        let calls = f.calls.clone();
        (
            VmBackend::new(f, Duration::from_secs(60), Duration::from_secs(30)),
            calls,
        )
    }

    #[test]
    fn the_whole_life_in_order_and_the_vm_is_always_destroyed() {
        let (b, calls) = backend(Fake::default());
        let mut told = Vec::new();
        let r = b.run_one(&group(), &mut |vm| {
            told.push(vm.to_string());
            Ok(())
        });
        assert_eq!(r.unwrap(), "runner ended");
        let c = calls.lock().unwrap().clone();
        let vm = "antspawn-run-antspawn-account-0";
        assert_eq!(
            c,
            [
                "verify",
                &format!("create {vm}"),
                &format!("start {vm}"),
                &format!("provision {vm}"),
                &format!("ready {vm}"),
                &format!("end {vm}"),
                &format!("destroy {vm}")
            ]
        );
        assert_eq!(told, [vm]);
        assert!(valid_vm_id(vm));
    }

    #[test]
    fn the_runner_is_given_the_job_time_ceiling_and_the_ready_wait_its_own_limit() {
        let f = Fake::default();
        let limits = f.limits.clone();
        let (b, _) = backend(f);
        b.run_one(&group(), &mut |_| Ok(())).unwrap();
        assert_eq!(
            *limits.lock().unwrap(),
            [
                ("ready", Duration::from_secs(30)),
                ("end", Duration::from_secs(60))
            ],
            "the runner's lifetime is the ceiling the backend was built with"
        );
    }

    #[test]
    fn the_base_is_verified_once_and_each_runner_gets_its_own_vm() {
        let (b, calls) = backend(Fake::default());
        b.run_one(&group(), &mut |_| Ok(())).unwrap();
        b.run_one(&group(), &mut |_| Ok(())).unwrap();
        let c = calls.lock().unwrap().clone();
        assert_eq!(c.iter().filter(|s| *s == "verify").count(), 1);
        assert!(
            c.iter()
                .any(|s| s == "create antspawn-run-antspawn-account-1")
        );
    }

    struct Mem(Mutex<Vec<(String, String, Vec<u8>)>>);
    impl Sink for Mem {
        fn put(&self, dir: &std::path::Path, name: &str, bytes: &[u8]) -> Result<(), String> {
            self.0
                .lock()
                .unwrap()
                .push((dir.display().to_string(), name.into(), bytes.into()));
            Ok(())
        }
    }
    struct Broken;
    impl Sink for Broken {
        fn put(&self, _: &std::path::Path, _: &str, _: &[u8]) -> Result<(), String> {
            Err("disk full".into())
        }
    }

    type LogRig = (VmBackend<Fake>, Arc<Mutex<Vec<String>>>, Arc<Mutex<u32>>);

    fn with_logs(f: Fake, enabled: bool, days: u64, sink: Arc<dyn Sink>) -> LogRig {
        let calls = f.calls.clone();
        let reads = f.reads.clone();
        let b = VmBackend::new(f, Duration::from_secs(60), Duration::from_secs(30))
            .with_failed_logs(FailedLogs {
                keep: Keep {
                    enabled,
                    retention_days: days,
                    dir: std::path::PathBuf::from(r"C:\state\failed-runs"),
                },
                sink,
                now: || 4_000,
            });
        (b, calls, reads)
    }

    #[test]
    fn a_failed_runner_is_read_before_the_vm_goes_and_only_redacted_bytes_are_written() {
        let mem = Arc::new(Mem(Mutex::new(Vec::new())));
        let (b, calls, reads) = with_logs(
            Fake {
                fail_at: Some("end"),
                echo_password: true,
                logs: vec![LogFile {
                    name: "Worker_1.log".into(),
                    bytes: b"job output".to_vec(),
                }],
                ..Fake::default()
            },
            true,
            7,
            mem.clone(),
        );
        let e = b.run_one(&group(), &mut |_| Ok(())).unwrap_err();
        let vm = "antspawn-run-antspawn-account-0";
        let c = calls.lock().unwrap().clone();
        let at = |s: &str| {
            c.iter()
                .position(|x| x == s)
                .unwrap_or_else(|| panic!("{s} missing in {c:?}"))
        };
        assert!(
            at(&format!("end {vm}")) < at(&format!("read_logs {vm}")),
            "{c:?}"
        );
        assert!(
            at(&format!("read_logs {vm}")) < at(&format!("destroy {vm}")),
            "{c:?}"
        );
        assert_eq!(*reads.lock().unwrap(), 1);
        assert!(
            e.starts_with("end failed; failed-run logs kept in "),
            "the failure text does not say where the logs went"
        );
        assert!(
            e.contains("4000-antspawn-run-antspawn-account-0") && e.contains("2 file(s)"),
            "the failure text does not name the folder and the file count"
        );
        let w = mem.0.lock().unwrap();
        assert_eq!(w.len(), 2);
        let pw = {
            // control: the guest password the host was given is what the fake planted in the log
            let host_pw = b.host.secrets.lock().unwrap().last().cloned().unwrap();
            assert!(host_pw.len() >= 16);
            host_pw
        };
        for (_, name, bytes) in w.iter() {
            let t = String::from_utf8_lossy(bytes);
            assert!(!t.contains(&pw), "{name} carries the password: {t}");
            assert!(
                !t.contains(&base64::Engine::encode(
                    &base64::engine::general_purpose::STANDARD,
                    &pw
                )),
                "{name} carries it encoded"
            );
        }
        assert!(
            String::from_utf8_lossy(&w[1].2)
                .starts_with("the guest password is <redacted> and again <redacted>")
        );
        assert!(!e.contains(&pw), "the failure text carries the password");
    }

    #[test]
    fn nothing_is_read_when_it_is_off_zero_days_unconfigured_or_the_runner_never_started_or_it_succeeded()
     {
        let mem: Arc<Mem> = Arc::new(Mem(Mutex::new(Vec::new())));
        // off, and 0 days: a runner failure reads nothing
        for (on, days) in [(false, 7), (true, 0)] {
            let (b, _, reads) = with_logs(
                Fake {
                    fail_at: Some("end"),
                    ..Fake::default()
                },
                on,
                days,
                mem.clone(),
            );
            let e = b.run_one(&group(), &mut |_| Ok(())).unwrap_err();
            assert_eq!(e, "end failed", "{on} {days}");
            assert_eq!(*reads.lock().unwrap(), 0, "{on} {days}");
        }
        // no failed-log settings at all
        let f = Fake {
            fail_at: Some("end"),
            ..Fake::default()
        };
        let reads = f.reads.clone();
        let (b, _) = backend(f);
        assert_eq!(
            b.run_one(&group(), &mut |_| Ok(())).unwrap_err(),
            "end failed"
        );
        assert_eq!(*reads.lock().unwrap(), 0);
        // enabled: a failure before the runner started, and a success, read nothing
        for step in ["create", "start", "provision", "ready"] {
            let (b, _, reads) = with_logs(
                Fake {
                    fail_at: Some(step),
                    ..Fake::default()
                },
                true,
                7,
                mem.clone(),
            );
            assert!(b.run_one(&group(), &mut |_| Ok(())).is_err());
            assert_eq!(*reads.lock().unwrap(), 0, "{step}");
        }
        let (b, _, reads) = with_logs(Fake::default(), true, 7, mem.clone());
        b.run_one(&group(), &mut |_| Ok(())).unwrap();
        let (b2, _, reads2) = with_logs(Fake::default(), true, 7, mem.clone());
        assert!(
            b2.run_one(&group(), &mut |_| Err("delivery failed".into()))
                .is_err()
        );
        assert_eq!((*reads.lock().unwrap(), *reads2.lock().unwrap()), (0, 0));
        assert!(mem.0.lock().unwrap().is_empty(), "something was written");
        // control: the same failure with the switch on and 7 days does read
        let (b, _, reads) = with_logs(
            Fake {
                fail_at: Some("end"),
                ..Fake::default()
            },
            true,
            7,
            mem.clone(),
        );
        assert!(b.run_one(&group(), &mut |_| Ok(())).is_err());
        assert_eq!(*reads.lock().unwrap(), 1);
    }

    #[test]
    fn a_log_that_cannot_be_read_or_kept_never_changes_the_failure_or_stops_the_destroy() {
        let (b, calls, _) = with_logs(
            Fake {
                fail_at: Some("end"),
                read_fails: true,
                ..Fake::default()
            },
            true,
            7,
            Arc::new(Mem(Mutex::new(Vec::new()))),
        );
        let e = b.run_one(&group(), &mut |_| Ok(())).unwrap_err();
        assert_eq!(e, "end failed; failed-run logs not read: no session");
        assert!(
            calls
                .lock()
                .unwrap()
                .iter()
                .any(|c| c.starts_with("destroy "))
        );
        let (b, calls, _) = with_logs(
            Fake {
                fail_at: Some("end"),
                logs: vec![LogFile {
                    name: "a.log".into(),
                    bytes: b"x".to_vec(),
                }],
                ..Fake::default()
            },
            true,
            7,
            Arc::new(Broken),
        );
        let e = b.run_one(&group(), &mut |_| Ok(())).unwrap_err();
        assert_eq!(e, "end failed; failed-run logs not kept: disk full");
        assert!(
            calls
                .lock()
                .unwrap()
                .iter()
                .any(|c| c.starts_with("destroy "))
        );
    }

    #[test]
    fn the_log_read_script_reads_only_names_sizes_and_the_diag_folder_and_carries_no_password() {
        let s = host().script_read_logs("antspawn-run-g-0").unwrap();
        assert!(
            s.contains("Invoke-Command -VMName 'antspawn-run-g-0'"),
            "{s}"
        );
        assert!(s.contains("-ArgumentList 'C:\\runner',8,131073"), "{s}");
        assert!(
            s.contains("'_diag'") && s.contains("-Filter '*.log'") && s.contains("'FILE '"),
            "{s}"
        );
        assert!(
            !s.contains("Remove-") && !s.contains("Set-Content") && !s.contains("Out-File"),
            "{s}"
        );
        assert!(host().script_read_logs("not-ours").is_err());
        assert!(
            host()
                .script_read_logs("antspawn-run-g-0'; calc; '")
                .is_err()
        );
    }

    #[test]
    fn a_failure_at_any_step_still_destroys_the_vm_and_says_which_step() {
        for step in ["create", "start", "ready", "end"] {
            let (b, calls) = backend(Fake {
                fail_at: Some(step),
                ..Fake::default()
            });
            let e = b.run_one(&group(), &mut |_| Ok(())).unwrap_err();
            assert!(
                e.contains(&format!("{step} failed")),
                "{step}: wrong failure text"
            );
            let c = calls.lock().unwrap().clone();
            assert_eq!(
                c.last().unwrap(),
                "destroy antspawn-run-antspawn-account-0",
                "{step}: {c:?}"
            );
        }
    }

    #[test]
    fn a_delivery_that_fails_ends_the_vm_and_returns_that_error() {
        let (b, calls) = backend(Fake::default());
        let e = b
            .run_one(&group(), &mut |_| Err("could not deliver".into()))
            .unwrap_err();
        assert_eq!(e, "could not deliver");
        let c = calls.lock().unwrap().clone();
        assert!(
            !c.iter().any(|s| s.starts_with("end")),
            "must not wait for a runner that never got its config: {c:?}"
        );
        assert!(c.last().unwrap().starts_with("destroy"));
    }

    #[test]
    fn a_base_that_fails_its_hash_creates_nothing_and_is_checked_again_next_time() {
        let (b, calls) = backend(Fake {
            fail_at: Some("verify"),
            ..Fake::default()
        });
        assert!(
            b.run_one(&group(), &mut |_| Ok(()))
                .unwrap_err()
                .contains("verify failed")
        );
        assert!(b.run_one(&group(), &mut |_| Ok(())).is_err());
        let c = calls.lock().unwrap().clone();
        assert_eq!(c, ["verify", "verify"], "no VM, no destroy, no cached pass");
    }

    #[test]
    fn a_vm_that_cannot_be_removed_is_reported_even_when_the_runner_ended_well() {
        let (b, _) = backend(Fake {
            destroy_fails: true,
            ..Fake::default()
        });
        let e = b.run_one(&group(), &mut |_| Ok(())).unwrap_err();
        assert!(
            e.contains("was not removed") && e.contains("locked"),
            "wrong failure text"
        );
        let (b, _) = backend(Fake {
            fail_at: Some("end"),
            destroy_fails: true,
            ..Fake::default()
        });
        let e = b.run_one(&group(), &mut |_| Ok(())).unwrap_err();
        assert!(
            e.contains("end failed") && e.contains("was not removed"),
            "wrong failure text"
        );
    }

    // ---- the scripts, as text ----

    struct Rec(Mutex<Vec<String>>);
    impl Runner for Rec {
        fn run(&self, script: &str) -> Result<String, String> {
            self.0.lock().unwrap().push(script.to_string());
            Ok(String::new())
        }
        fn run_with_input(&self, script: &str, input: &str) -> Result<String, String> {
            self.0
                .lock()
                .unwrap()
                .push(format!("{script}\n<<stdin:{input}>>"));
            Ok(String::new())
        }
    }

    fn net() -> GuestNet {
        GuestNet {
            address: "10.77.1.2".parse().unwrap(),
            proxy: "10.77.1.1:3128".parse().unwrap(),
        }
    }

    #[test]
    fn ready_addresses_the_guest_and_reads_it_back() {
        let s = host().script_ready("antspawn-run-g-0", 60).unwrap();
        for want in [
            "-ArgumentList '10.77.1.2','http://10.77.1.1:3128'",
            "-PrefixLength 30",
            "the guest has a default route",
            "the guest has a DNS server",
        ] {
            assert!(s.contains(want), "{want}: {s}");
        }
        assert!(!s.contains("DefaultGateway"), "{s}");
    }

    #[test]
    fn a_guest_net_that_is_not_one_private_slash_30_is_refused() {
        for (address, proxy) in [
            ("10.77.1.2", "10.77.2.1:3128"),
            ("10.77.1.1", "10.77.1.1:3128"),
            ("10.77.1.0", "10.77.1.1:3128"),
            ("10.77.1.2", "10.77.1.1:0"),
            ("8.8.8.10", "8.8.8.9:3128"),
        ] {
            let mut h = host();
            h.cfg.net = GuestNet {
                address: address.parse().unwrap(),
                proxy: proxy.parse().unwrap(),
            };
            assert!(
                h.script_ready("antspawn-run-g-0", 60).is_err(),
                "{address} {proxy} was accepted"
            );
        }
        net().check().expect("control: the good pair is accepted");
    }

    fn host() -> ScriptHost<Rec> {
        ScriptHost {
            runner: Rec(Mutex::new(Vec::new())),
            cfg: VmHostConfig {
                base: r"C:\vmimages\pilot\core-vendor-base.vhdx".into(),
                base_sha256: "ab".repeat(32),
                vm_dir: r"C:\ProgramData\antspawn-vms".into(),
                switch: "antspawn-pool-1".into(),
                net: net(),
                memory_mb: 4096,
                vcpus: 2,
                secret_dir: std::path::PathBuf::from(r"C:\Users\x\AppData\Local\antspawn\guests"),
                runner_dir: r"C:\runner".into(),
            },
        }
    }

    #[test]
    fn create_makes_a_differencing_child_on_the_pool_switch_with_no_checkpoints() {
        let s = host().script_create("antspawn-run-g-0").unwrap();
        assert!(
            s.contains("-ParentPath 'C:\\vmimages\\pilot\\core-vendor-base.vhdx' -Differencing"),
            "{s}"
        );
        assert!(
            s.contains("-SwitchName 'antspawn-pool-1'") && s.contains("-Generation 2"),
            "{s}"
        );
        assert!(
            s.contains("-CheckpointType Disabled") && s.contains("-MemoryStartupBytes 4294967296"),
            "{s}"
        );
        assert!(
            s.contains("-notin 'Heartbeat', 'Key-Value Pair Exchange'"),
            "every integration service but the heartbeat is off: {s}"
        );
        assert!(
            !s.contains("Add-VMNetworkAdapter"),
            "exactly one NIC: the one New-VM puts on the switch"
        );
    }

    #[test]
    fn names_without_the_prefix_or_with_odd_characters_are_refused_by_every_script() {
        let h = host();
        for bad in [
            "win",
            "antspawn-",
            "antspawn-x'; Remove-VM *",
            "antspawn-a b",
            "antspawn-a\nb",
        ] {
            assert!(h.script_create(bad).is_err(), "{bad:?}");
            assert!(h.script_start(bad).is_err(), "{bad:?}");
            assert!(h.script_ready(bad, 5).is_err(), "{bad:?}");
            assert!(h.script_destroy(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn destroy_is_idempotent_and_touches_only_that_vm_and_its_disk() {
        let s = host().script_destroy("antspawn-run-g-0").unwrap();
        assert!(
            s.contains("-ErrorAction SilentlyContinue") && s.contains("Test-Path"),
            "{s}"
        );
        assert!(s.contains("antspawn-run-g-0.vhdx"), "{s}");
        assert!(
            !s.contains("Get-VM |") && !s.contains("*"),
            "never a bulk removal: {s}"
        );
    }

    #[test]
    fn verify_refuses_a_base_with_no_valid_pin_and_pins_the_uppercase_hash() {
        let s = host().script_verify().unwrap();
        assert!(s.contains(&"AB".repeat(32)) && s.contains("throw"), "{s}");
        let mut h = host();
        h.cfg.base_sha256 = "short".into();
        assert!(h.script_verify().is_err());
    }

    #[test]
    fn a_values_with_a_quote_or_newline_cannot_end_a_literal() {
        let mut h = host();
        h.cfg.switch = "pool'; Stop-Computer; '".into();
        let s = h.script_create("antspawn-run-g-0").unwrap();
        assert!(
            s.contains("'pool''; Stop-Computer; '''"),
            "quote doubled inside one literal: {s}"
        );
        h.cfg.switch = "pool\nx".into();
        assert!(h.script_create("antspawn-run-g-0").is_err());
    }

    #[test]
    fn the_wait_script_uses_the_dpapi_file_and_never_a_password() {
        let h = host();
        let s = h.script_wait_end("antspawn-run-g-0", 600).unwrap();
        assert!(
            s.contains("antspawn-run-g-0.cred")
                && s.contains("'CurrentUser'")
                && s.contains("Invoke-Command -VMName 'antspawn-run-g-0'"),
            "{s}"
        );
        assert!(
            s.contains("AddSeconds(600)") && s.contains("Runner.Listener"),
            "{s}"
        );
        assert!(!s.contains("-AsPlainText") && !s.contains("PW"), "{s}");
        assert!(h.script_wait_end("other-vm", 5).is_err());
        h.wait_end("antspawn-run-g-0", Duration::from_secs(5))
            .unwrap();
        assert_eq!(h.runner.0.lock().unwrap().len(), 1);
    }

    // ---- the per-guest password (PM ruling 2026-11-26) ----

    const PW: &str = "Aa1-0123456789abcdef-test-only-not-a-real-password";

    #[test]
    fn two_runners_get_two_different_passwords_and_each_is_made_after_start() {
        let f = Fake::default();
        let secrets = f.secrets.clone();
        let (b, _) = backend(f);
        b.run_one(&group(), &mut |_| Ok(())).unwrap();
        b.run_one(&group(), &mut |_| Ok(())).unwrap();
        let s = secrets.lock().unwrap().clone();
        assert_eq!(s.len(), 2, "one password per VM");
        assert_ne!(s[0], s[1], "a password was reused across builds");
        assert!(s.iter().all(|p| p.len() >= 4 + 64), "{s:?}");
    }

    #[test]
    fn the_password_is_on_stdin_never_in_the_script_and_never_in_an_error() {
        let h = host();
        let script = h.script_provision("antspawn-run-g-0").unwrap();
        assert!(
            !script.contains(PW) && !script.contains("-AsPlainText"),
            "{script}"
        );
        assert!(
            script.contains("[Console]::In.ReadToEnd()")
                && script.contains("'CurrentUser'")
                && !script.contains("LocalMachine")
                && script.contains("antspawn-run-g-0.cred")
                && script.contains("$pw = $null"),
            "{script}"
        );
        // nothing in it prints, logs or exports the password
        for bad in [
            "Write-Host",
            "Write-Output",
            "Out-File",
            "Set-Content",
            "$env:",
            "Start-Process",
            "-ArgumentList",
        ] {
            assert!(!script.contains(bad), "{bad} in {script}");
        }
        h.provision("antspawn-run-g-0", &Secret::new(PW.into()))
            .unwrap();
        let seen = h.runner.0.lock().unwrap().clone();
        assert_eq!(seen.len(), 1);
        let (text, stdin) = seen[0].split_once("\n<<stdin:").unwrap();
        assert_eq!(stdin, format!("{PW}>>"), "the password is the stdin");
        assert!(!text.contains(PW), "password in the script text");
        // control: the same check sees the password when it is there
        assert!(seen[0].contains(PW));
        assert!(h.script_provision("not-ours").is_err());
    }

    struct Leaky;
    impl Runner for Leaky {
        fn run(&self, _: &str) -> Result<String, String> {
            Err("no".into())
        }
        fn run_with_input(&self, _: &str, _input: &str) -> Result<String, String> {
            // the worst case: the failure text carries the (test) password; the tests only ever feed this runner `PW`
            Err(format!("powershell exited 1: echoed {PW} back"))
        }
    }

    #[test]
    fn a_provisioning_failure_never_carries_the_password() {
        let h = ScriptHost {
            runner: Leaky,
            cfg: host().cfg,
        };
        let e = h
            .provision("antspawn-run-g-0", &Secret::new(PW.into()))
            .unwrap_err();
        assert!(
            !e.contains(PW) && e.contains("<redacted>"),
            "the password was not redacted"
        );
        // control: the raw runner error did carry it
        assert!(Leaky.run_with_input("", PW).unwrap_err().contains(PW));
    }

    #[test]
    fn the_password_comes_off_the_bus_once_the_guest_answered_and_its_blob_goes_with_the_vm() {
        let h = host();
        let r = h.script_ready("antspawn-run-g-0", 60).unwrap();
        let answered = r.rfind("did not answer PowerShell Direct").unwrap();
        let sealed = r.find("RemoveKvpItems").unwrap();
        assert!(
            sealed > answered,
            "the item is removed only after the guest answered: {r}"
        );
        assert!(!r.contains(PW));
        let d = h.script_destroy("antspawn-run-g-0").unwrap();
        assert!(
            d.contains("antspawn-run-g-0.cred") && !d.contains("antspawn-run-g-1"),
            "{d}"
        );
        // the blob is removed AFTER the VM, so an unwritable folder cannot keep a VM alive
        assert!(
            d.find("Remove-VM").unwrap() < d.find("antspawn-run-g-0.cred").unwrap(),
            "{d}"
        );
    }

    #[test]
    fn the_provisioning_script_locks_the_folder_before_it_writes_the_secret() {
        let h = host();
        let s = h.script_provision("antspawn-run-g-0").unwrap();
        let at = |n: &str| s.find(n).unwrap_or_else(|| panic!("{n} missing in {s}"));
        let (reset, inherit, readback, write) = (
            at("/reset"),
            at("/inheritance:r"),
            at("ACL is not this user and SYSTEM only"),
            at("WriteAllText"),
        );
        assert!(
            reset < inherit && inherit < readback && readback < write,
            "{s}"
        );
        // control: a script with the read-back removed would not satisfy the order check
        assert!(
            !s.replace("ACL is not this user and SYSTEM only", "x")
                .contains("ACL is not this user")
        );
    }

    /// Runs the REAL script (Windows PowerShell) against a temp folder that starts with an extra explicit ACE, as board 503's did.
    /// It ends at the Hyper-V step (no such VM, and this account may not own the namespace), after the part under test.
    #[cfg(windows)]
    #[test]
    fn measured_the_script_leaves_user_and_system_only_and_the_blob_is_not_plaintext() {
        use crate::hyperv::PowerShell;
        let dir = std::env::temp_dir().join(format!("antspawn-prov-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let q = dir.display().to_string();
        // an extra explicit ACE for Users (S-1-5-32-545)
        let out = std::process::Command::new("icacls.exe")
            .args([q.as_str(), "/grant", "*S-1-5-32-545:(RX)"])
            .output()
            .unwrap();
        assert!(out.status.success());
        let mut h = host();
        h.cfg.secret_dir = dir.clone();
        let h = ScriptHost {
            runner: PowerShell,
            cfg: h.cfg,
        };
        let pw = super::super::guest_secret::fresh().unwrap();
        let ran = h.provision("antspawn-run-g-0", &pw); // may fail at the VM step
        let blob = dir.join("antspawn-run-g-0.cred");
        let hex = std::fs::read_to_string(&blob).unwrap_or_else(|e| {
            panic!("the blob was written before the VM step: {e}; provision said {ran:?}")
        });
        assert!(
            !hex.contains(pw.expose()) && hex.len() > 64,
            "plaintext or empty blob"
        );
        let check = PowerShell
            .run(&format!(
                "$ids = @((New-Object IO.DirectoryInfo('{q}')).GetAccessControl().GetAccessRules($true, $true, [Security.Principal.SecurityIdentifier]) | ForEach-Object {{ $_.IdentityReference.Value }} | Sort-Object -Unique)\n\
                 $me = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value\n\
                 'ACL=' + ($ids -join ',') + ';ME=' + $me\n"
            ));
        let _ = std::fs::remove_dir_all(&dir);
        let check = check.unwrap_or_else(|e| e);
        let acl = check
            .lines()
            .find(|l| l.starts_with("ACL="))
            .unwrap_or(&check)
            .to_string();
        let (ids, me) = acl.trim_start_matches("ACL=").split_once(";ME=").unwrap();
        let mut got: Vec<&str> = ids.split(',').collect();
        got.sort_unstable();
        let mut want = vec![me.trim(), "S-1-5-18"];
        want.sort_unstable();
        assert_eq!(got, want, "ACL after the script: {acl}");
    }

    // ---- the orphan sweep ----

    /// Answers the listing with `listing`; fails the destroy of any script naming `stuck`.
    struct Lister {
        listing: &'static str,
        stuck: Option<&'static str>,
        ran: Mutex<Vec<String>>,
    }
    impl Runner for Lister {
        fn run(&self, script: &str) -> Result<String, String> {
            self.ran.lock().unwrap().push(script.to_string());
            if script.contains("ForEach-Object { $_.Name }") {
                return Ok(self.listing.into());
            }
            match self.stuck {
                Some(n) if script.contains(n) => Err("locked".into()),
                _ => Ok(String::new()),
            }
        }
    }
    fn lister(listing: &'static str, stuck: Option<&'static str>) -> ScriptHost<Lister> {
        ScriptHost {
            runner: Lister {
                listing,
                stuck,
                ran: Mutex::new(Vec::new()),
            },
            cfg: host().cfg,
        }
    }

    #[test]
    fn the_sweep_removes_each_runner_leftover_once_and_nothing_else() {
        let h = lister(
            "my-laptop-vm\r\nantspawn-run-g-0\r\nantspawn-j1\nantspawn-pilot\nantspawn-run-g-x\nantspawn-run-0\nantspawn-run-a-b-12\nantspawn-run-g-0\ncore-vendor-base\n",
            None,
        );
        assert_eq!(
            h.sweep_orphans().unwrap(),
            ["antspawn-run-a-b-12", "antspawn-run-g-0"]
        );
        let ran = h.runner.ran.lock().unwrap();
        assert_eq!(ran.len(), 3, "one listing and one destroy per name");
        for other in [
            "my-laptop-vm",
            "antspawn-j1",
            "antspawn-pilot",
            "core-vendor",
        ] {
            assert!(!ran[1..].iter().any(|s| s.contains(other)), "{other}");
        }
    }

    #[test]
    fn a_leftover_that_will_not_go_is_an_error_and_the_rest_are_still_tried() {
        let h = lister(
            "antspawn-run-g-0\nantspawn-run-g-1\n",
            Some("antspawn-run-g-0"),
        );
        let e = h.sweep_orphans().unwrap_err();
        assert!(e.contains("antspawn-run-g-0: locked"), "{e}");
        assert_eq!(h.runner.ran.lock().unwrap().len(), 3);
    }

    #[test]
    fn every_name_the_backend_makes_is_one_the_sweep_recognises() {
        let (b, _) = backend(Fake::default());
        assert!(runner_vm_name(&b.vm_name(&group()).unwrap()));
    }

    // ---- the JIT transport ----

    const JIT: &str = "eyJkb19ub3RfbG9nIjoiVEhJUy1JUy1BLUpJVC1TRUNSRVQifQ==";

    /// Records the script and the stdin it was given; fails when told to, with the secret in its failure text (the worst case).
    struct Spy {
        seen: Mutex<Vec<(String, String)>>,
        reply: Result<String, String>,
    }
    impl Runner for Spy {
        fn run(&self, _: &str) -> Result<String, String> {
            Err("no".into())
        }
        fn run_with_input(&self, script: &str, input: &str) -> Result<String, String> {
            self.seen
                .lock()
                .unwrap()
                .push((script.to_string(), input.to_string()));
            self.reply.clone()
        }
    }
    fn transport(reply: Result<String, String>) -> VmTransport<Spy> {
        VmTransport {
            runner: Spy {
                seen: Mutex::new(Vec::new()),
                reply,
            },
            secret_dir: std::path::PathBuf::from(r"C:\Users\x\AppData\Local\antspawn\guests"),
            runner_dir: r"C:\runner".into(),
            net: net(),
        }
    }

    #[test]
    fn the_config_goes_on_stdin_and_in_no_script() {
        let t = transport(Ok("started\r\n".into()));
        t.deliver("antspawn-run-g-0", &Secret::new(JIT.into()))
            .unwrap();
        let seen = t.runner.seen.lock().unwrap();
        assert_eq!(seen.len(), 1);
        let (script, input) = &seen[0];
        assert_eq!(input, JIT, "the config is the stdin");
        assert!(!script.contains(JIT), "config in the script text");
        assert!(!script.contains("-AsPlainText"), "{script}");
        // control: the same check does see the config when it is present
        assert!(format!("{script}{input}").contains(JIT));
        assert!(
            script.contains("[Console]::In.ReadToEnd()")
                && script.contains("EnvironmentVariables['ACTIONS_RUNNER_INPUT_JITCONFIG']")
                && script.contains("EnvironmentVariables['HTTPS_PROXY'] = $proxy")
                && script.contains("'http://10.77.1.1:3128'")
                && script.contains("$j = $null"),
            "{script}"
        );
    }

    #[test]
    fn a_failure_never_carries_the_config() {
        let t = transport(Err(format!("powershell exited 1: bad value {JIT} here")));
        let e = t
            .deliver("antspawn-run-g-0", &Secret::new(JIT.into()))
            .unwrap_err();
        assert!(
            !e.contains(JIT) && e.contains("<redacted>"),
            "the config was not redacted"
        );
        // control: the unredacted failure did carry it
        assert!(t.runner.reply.clone().unwrap_err().contains(JIT));
    }

    #[test]
    fn an_unconfirmed_start_and_a_bad_config_are_refused() {
        let t = transport(Ok(String::new()));
        assert!(
            t.deliver("antspawn-run-g-0", &Secret::new(JIT.into()))
                .unwrap_err()
                .contains("did not confirm")
        );
        for bad in ["", "has space", "line\nbreak", "q'uote"] {
            let t = transport(Ok("started".into()));
            let e = t
                .deliver("antspawn-run-g-0", &Secret::new(bad.into()))
                .unwrap_err();
            assert!(e.contains("refused"), "{bad:?} was not refused");
            assert!(
                t.runner.seen.lock().unwrap().is_empty(),
                "{bad:?} left the host"
            );
        }
        assert!(
            transport(Ok("started".into()))
                .deliver("not-ours", &Secret::new(JIT.into()))
                .is_err()
        );
    }
}
