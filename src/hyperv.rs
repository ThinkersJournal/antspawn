// SPDX-License-Identifier: MIT OR Apache-2.0
//! The real Hyper-V [`Driver`] (slice V3 of `docs/SANDBOX-BROKER.md`).
//!
//! It acts through PowerShell, the same cmdlets `scripts/broker-v0.ps1` measured working for a
//! non-elevated Hyper-V Administrator with full control of its own disk directory. What is built
//! here without a host is the part that can be wrong in text: every script the driver would run is
//! produced by [`HyperV::script_*`] and tested as text, and the process itself is behind [`Runner`],
//! so the tests run on every CI leg with a recording runner. Nothing here has touched Hyper-V.
//!
//! Rules the scripts keep:
//! - a script goes to PowerShell on stdin, never on its command line, so nothing a caller supplied
//!   is parsed by a shell;
//! - the only values placed in a script are resolved ones (profile sizes, a slot's switch name, the
//!   configured directories) and one validated name; each goes in as a single-quoted PowerShell
//!   literal after [`quote`] refused anything that could end the literal or start a new line;
//! - `delete` is idempotent and removes only what carries the `antspawn-` prefix.

use crate::broker::{Driver, VmSpec};
use crate::broker_proto::{VM_PREFIX, valid_vm_id};
use crate::seed;

/// Every pool slot is a /30: the host takes `.1`, the guest `.2`.
const SLOT_PREFIX: u8 = 30;

/// Hands the ISO image stream IMAPI2 returns to a file. The usual helper; only the real PowerShell
/// ever compiles it, so on CI the text is all that is checked.
const ISO_WRITER: &str = "Add-Type -TypeDefinition @'
using System; using System.IO; using System.Runtime.InteropServices; using System.Runtime.InteropServices.ComTypes;
public static class AntSpawnIso {
  public static void Write(object s, string path, int block, int total) {
    IStream i = (IStream)s; byte[] buf = new byte[block]; IntPtr p = Marshal.AllocHGlobal(4);
    try { using (FileStream o = File.Create(path)) { for (int n = 0; n < total; n++) { i.Read(buf, block, p); int r = Marshal.ReadInt32(p); o.Write(buf, 0, r); } } }
    finally { Marshal.FreeHGlobal(p); }
  }
}
'@
";

/// Runs one PowerShell script and returns its standard output.
pub trait Runner {
    /// # Errors
    /// The process could not start, or exited non-zero (the text carries its stderr).
    fn run(&self, script: &str) -> Result<String, String>;

    /// Like [`Runner::run`], and `input` reaches the script's standard input (a secret goes this way: never in the script text, an
    /// argument or a file). A runner that cannot do this refuses.
    ///
    /// # Errors
    /// As `run`, or the runner cannot pass input.
    fn run_with_input(&self, _script: &str, _input: &str) -> Result<String, String> {
        Err("this runner cannot pass input to a script".into())
    }
}

/// Where the driver keeps things. Set by whoever starts the broker, never by a client.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HyperVConfig {
    /// Folder of read-only base disks, one `<image>.vhdx` per offered image.
    pub base_dir: String,
    /// Folder the broker has full control of: differencing disks and VM files.
    pub vm_dir: String,
    /// Expected SHA-256 (64 hex digits) of each offered image's base disk. An image with no entry
    /// cannot be created: a base nobody pinned is not one the broker will boot from.
    pub base_hashes: std::collections::BTreeMap<String, String>,
}

impl HyperVConfig {
    /// # Errors
    /// A hash is not 64 hex digits.
    pub fn check(&self) -> Result<(), String> {
        for (image, h) in &self.base_hashes {
            if h.len() != 64 || !h.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(format!("hash for image {image} is not 64 hex digits"));
            }
        }
        Ok(())
    }
}

pub struct HyperV<R: Runner> {
    runner: R,
    cfg: HyperVConfig,
}

/// Single-quote `s` as a PowerShell literal.
///
/// # Errors
/// Empty, or contains a control character (a newline would end the statement) or a character
/// outside printable ASCII. A quote is doubled, which is how a single-quoted literal holds one.
pub fn quote(s: &str) -> Result<String, String> {
    if s.is_empty() {
        return Err("empty value".into());
    }
    if let Some(c) = s.chars().find(|c| !(' '..='~').contains(c)) {
        return Err(format!("character {:?} not allowed in a script value", c));
    }
    Ok(format!("'{}'", s.replace('\'', "''")))
}

/// A multi-line text as one PowerShell expression: each line quoted, joined by a real newline.
fn quote_text(text: &str) -> Result<String, String> {
    let lines: Result<Vec<String>, String> = text
        .trim_end_matches('\n')
        .split('\n')
        .map(|l| {
            if l.is_empty() {
                Ok("''".to_string())
            } else {
                quote(l)
            }
        })
        .collect();
    Ok(format!(
        "((@({}) -join \"`n\") + \"`n\")",
        lines?.join(", ")
    ))
}

fn join(dir: &str, leaf: &str) -> String {
    format!("{}\\{}", dir.trim_end_matches('\\'), leaf)
}

impl<R: Runner> HyperV<R> {
    pub fn new(runner: R, cfg: HyperVConfig) -> Self {
        Self { runner, cfg }
    }

    fn disk(&self, id: &str) -> String {
        join(&self.cfg.vm_dir, &format!("{id}.vhdx"))
    }

    fn iso(&self, id: &str) -> String {
        join(&self.cfg.vm_dir, &format!("{id}-seed.iso"))
    }

    fn seed_dir(&self, id: &str) -> String {
        join(&self.cfg.vm_dir, &format!("{id}-seed"))
    }

    /// The cloud-init seed: the three files written to a folder, built into a `cidata` ISO with
    /// IMAPI2 (ISO 9660 plus Joliet), the folder removed, the ISO attached. Nothing here has run.
    fn script_seed(&self, spec: &VmSpec) -> Result<String, String> {
        let files = seed::files(
            &spec.id,
            &spec.pubkey,
            &spec.slot.guest_address,
            SLOT_PREFIX,
        )?;
        let dir = quote(&self.seed_dir(&spec.id))?;
        let iso = quote(&self.iso(&spec.id))?;
        let name = Self::named(&spec.id)?;
        let mut out =
            format!("$seed = {dir}\nNew-Item -ItemType Directory -Path $seed | Out-Null\n");
        for (file, text) in &files {
            out.push_str(&format!(
                "[IO.File]::WriteAllText((Join-Path $seed '{file}'), {})\n",
                quote_text(text)?
            ));
        }
        out.push_str(ISO_WRITER);
        out.push_str(&format!(
            "$fs = New-Object -ComObject IMAPI2FS.MsftFileSystemImage\n\
             $fs.FileSystemsToCreate = 3\n\
             $fs.VolumeName = 'cidata'\n\
             $fs.Root.AddTree($seed, $false)\n\
             $res = $fs.CreateResultImage()\n\
             [AntSpawnIso]::Write($res.ImageStream, {iso}, $res.BlockSize, $res.TotalBlocks)\n\
             Remove-Item -LiteralPath $seed -Recurse -Force\n\
             Add-VMDvdDrive -VMName {name} -Path {iso}\n"
        ));
        Ok(out)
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

    /// Hash check of the base first (a mismatch throws before any disk or VM exists), then a
    /// differencing disk on the image's base, a generation 2 VM on the slot's switch, no
    /// checkpoints, only the heartbeat integration service. The VM is not started.
    ///
    /// # Errors
    /// A value could not be quoted.
    pub fn script_create(&self, spec: &VmSpec) -> Result<String, String> {
        let name = Self::named(&spec.id)?;
        let base = quote(&join(&self.cfg.base_dir, &format!("{}.vhdx", spec.image)))?;
        let disk = quote(&self.disk(&spec.id))?;
        let want = self
            .cfg
            .base_hashes
            .get(&spec.image)
            .ok_or_else(|| format!("no pinned hash for image {}", spec.image))?;
        self.cfg.check()?;
        let want = quote(&want.to_ascii_uppercase())?;
        let switch = quote(&spec.slot.switch)?;
        let mem = u64::from(spec.profile.memory_mb) * 1024 * 1024;
        Ok(format!(
            "$ErrorActionPreference='Stop'\n\
             if ((Get-FileHash -Algorithm SHA256 -LiteralPath {base}).Hash -ne {want}) {{ throw 'base image does not match its pinned SHA-256' }}\n\
             New-VHD -Path {disk} -ParentPath {base} -Differencing | Out-Null\n\
             New-VM -Name {name} -Generation 2 -MemoryStartupBytes {mem} -VHDPath {disk} -SwitchName {switch} -Path {vmdir} | Out-Null\n\
             Set-VMMemory -VMName {name} -DynamicMemoryEnabled $false\n\
             Set-VMProcessor -VMName {name} -Count {cpus} -ExposeVirtualizationExtensions $false\n\
             Get-VMIntegrationService -VMName {name} | Where-Object {{ $_.Name -ne 'Heartbeat' }} | Disable-VMIntegrationService\n\
             Set-VM -Name {name} -CheckpointType Disabled\n{seed}",
            vmdir = quote(&self.cfg.vm_dir)?,
            cpus = spec.profile.vcpus,
            seed = self.script_seed(spec)?,
        ))
    }

    /// # Errors
    /// The name is not one of ours.
    pub fn script_start(&self, vm: &str) -> Result<String, String> {
        Ok(format!(
            "$ErrorActionPreference='Stop'\nStart-VM -Name {}\n",
            Self::named(vm)?
        ))
    }

    /// The power cut: no guest cooperation.
    ///
    /// # Errors
    /// The name is not one of ours.
    pub fn script_stop(&self, vm: &str) -> Result<String, String> {
        Ok(format!(
            "$ErrorActionPreference='Stop'\n$v = Get-VM -Name {n} -ErrorAction SilentlyContinue\nif ($v -and $v.State -ne 'Off') {{ Stop-VM -Name {n} -TurnOff -Force }}\n",
            n = Self::named(vm)?
        ))
    }

    /// Idempotent: a VM or disk that is already gone is success.
    ///
    /// # Errors
    /// The name is not one of ours.
    pub fn script_delete(&self, vm: &str) -> Result<String, String> {
        let n = Self::named(vm)?;
        let disk = quote(&self.disk(vm))?;
        let iso = quote(&self.iso(vm))?;
        let seeddir = quote(&self.seed_dir(vm))?;
        Ok(format!(
            "$ErrorActionPreference='Stop'\n\
             $v = Get-VM -Name {n} -ErrorAction SilentlyContinue\n\
             if ($v) {{ if ($v.State -ne 'Off') {{ Stop-VM -Name {n} -TurnOff -Force }}; Remove-VM -Name {n} -Force }}\n\
             if (Test-Path -LiteralPath {disk}) {{ Remove-Item -LiteralPath {disk} -Force }}\n\
             if (Test-Path -LiteralPath {iso}) {{ Remove-Item -LiteralPath {iso} -Force }}\n\
             if (Test-Path -LiteralPath {seeddir}) {{ Remove-Item -LiteralPath {seeddir} -Recurse -Force }}\n"
        ))
    }

    #[must_use]
    pub fn script_list() -> &'static str {
        "$ErrorActionPreference='Stop'\nGet-VM | ForEach-Object { $_.Name }\n"
    }
}

impl<R: Runner> Driver for HyperV<R> {
    fn create(&mut self, spec: &VmSpec) -> Result<(), String> {
        let s = self.script_create(spec)?;
        self.runner.run(&s).map(|_| ())
    }
    fn start(&mut self, vm: &str) -> Result<(), String> {
        let s = self.script_start(vm)?;
        self.runner.run(&s).map(|_| ())
    }
    fn stop(&mut self, vm: &str) -> Result<(), String> {
        let s = self.script_stop(vm)?;
        self.runner.run(&s).map(|_| ())
    }
    fn delete(&mut self, vm: &str) -> Result<(), String> {
        let s = self.script_delete(vm)?;
        self.runner.run(&s).map(|_| ())
    }
    fn list(&self) -> Result<Vec<String>, String> {
        let out = self.runner.run(Self::script_list())?;
        Ok(out
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(String::from)
            .collect())
    }
}

/// Runs scripts with `powershell.exe -NoProfile -NonInteractive -EncodedCommand <base64 UTF-16LE>`. Not `-Command -` with the script
/// on stdin: sent whole, a multi-line script there ends at once with exit 0 and no output (measured 2026-11-22: a readiness wait
/// with a `while` returned in 0.6 s having done nothing; the same text piped line by line ran). The encoded script is on the command
/// line, so a script must never carry a secret (none does: credentials are read from a DPAPI file inside the script).
pub struct PowerShell;

/// Longest encoded script: the Windows command line is 32767 characters.
const MAX_ENCODED: usize = 30_000;

impl PowerShell {
    fn exec(script: &str, input: Option<&str>) -> Result<String, String> {
        use base64::Engine;
        use std::io::Write;
        use std::process::{Command, Stdio};
        let utf16: Vec<u8> = script.encode_utf16().flat_map(u16::to_le_bytes).collect();
        let encoded = base64::engine::general_purpose::STANDARD.encode(utf16);
        if encoded.len() > MAX_ENCODED {
            return Err(format!(
                "script too long for a command line ({} encoded characters)",
                encoded.len()
            ));
        }
        let mut child = Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-EncodedCommand", &encoded])
            .stdin(if input.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("cannot start powershell.exe: {e}"))?;
        if let Some(text) = input {
            let mut stdin = child.stdin.take().ok_or("no stdin")?;
            if let Err(e) = stdin.write_all(text.as_bytes()) {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("writing the input: {}", e.kind()));
            }
        }
        let out = child
            .wait_with_output()
            .map_err(|e| format!("waiting: {e}"))?;
        if out.status.success() {
            Ok(String::from_utf8_lossy(&out.stdout).into_owned())
        } else {
            Err(format!(
                "powershell exited {}: {}",
                out.status,
                String::from_utf8_lossy(&out.stderr).trim()
            ))
        }
    }
}

impl Runner for PowerShell {
    fn run(&self, script: &str) -> Result<String, String> {
        Self::exec(script, None)
    }
    fn run_with_input(&self, script: &str, input: &str) -> Result<String, String> {
        Self::exec(script, Some(input))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::broker::Slot;
    use crate::broker_proto::Profile;
    use std::cell::RefCell;

    struct Rec(RefCell<Vec<String>>, String);
    impl Runner for Rec {
        fn run(&self, script: &str) -> Result<String, String> {
            self.0.borrow_mut().push(script.to_string());
            Ok(self.1.clone())
        }
    }

    fn cfg() -> HyperVConfig {
        HyperVConfig {
            base_dir: r"C:\ProgramData\antspawn\base".into(),
            vm_dir: r"C:\ProgramData\antspawn\vms".into(),
            base_hashes: [("ubuntu-24".to_string(), "ab".repeat(32))].into(),
        }
    }
    fn spec() -> VmSpec {
        VmSpec {
            id: "antspawn-j1".into(),
            image: "ubuntu-24".into(),
            profile: Profile {
                name: "small".into(),
                memory_mb: 1024,
                vcpus: 2,
                disk_gb: 8,
            },
            slot: Slot {
                switch: "antspawn-sw0".into(),
                host_address: "10.77.0.1".into(),
                guest_address: "10.77.0.2".into(),
            },
            pubkey: KEY.into(),
        }
    }
    /// A real-shaped ed25519 key (type string, 32 bytes of 7): passes `validate_pubkey`.
    const KEY: &str =
        "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcH me@host";
    fn hv(out: &str) -> HyperV<Rec> {
        HyperV::new(Rec(RefCell::new(vec![]), out.into()), cfg())
    }

    #[test]
    fn quote_doubles_a_quote_and_refuses_a_newline() {
        assert_eq!(quote("a'b").unwrap(), "'a''b'");
        assert!(quote("a\nb").is_err());
        assert!(quote("a\u{e9}").is_err());
        assert!(quote("").is_err());
    }

    /// PowerShell also ends a single-quoted literal at these four; here they are refused outright.
    #[test]
    fn quote_and_vm_id_refuse_the_typographic_quote_characters() {
        for n in [0x2018_u32, 0x2019, 0x201a, 0x201b] {
            let c = char::from_u32(n).unwrap();
            assert!(quote(&format!("a{c}b")).is_err(), "U+{n:04X}");
            assert!(!valid_vm_id(&format!("antspawn-a{c}b")), "U+{n:04X}");
        }
    }

    #[test]
    fn create_script_uses_resolved_values() {
        let s = hv("").script_create(&spec()).unwrap();
        assert!(s.contains("-Differencing"));
        assert!(s.contains(r"'C:\ProgramData\antspawn\base\ubuntu-24.vhdx'"));
        assert!(s.contains(&format!("-MemoryStartupBytes {}", 1024u64 * 1024 * 1024)));
        assert!(s.contains("-Count 2"));
        assert!(s.contains("-SwitchName 'antspawn-sw0'"));
        assert!(s.contains("-CheckpointType Disabled"));
        // The seed: three files, a `cidata` ISO, attached; the key's blob is in, its comment is not.
        assert!(s.contains("'cidata'") && s.contains("Add-VMDvdDrive -VMName 'antspawn-j1'"));
        assert!(
            s.contains("'user-data'")
                && s.contains("'meta-data'")
                && s.contains("'network-config'")
        );
        assert!(s.contains("AAAAC3NzaC1lZDI1NTE5AAAAIAcH"));
        assert!(
            !s.contains("me@host"),
            "the key comment never reaches the script"
        );
        assert!(s.contains("- 10.77.0.2/30"));
        assert!(s.find("Add-VMDvdDrive").unwrap() > s.find("New-VM ").unwrap());
    }

    #[test]
    fn a_bad_key_stops_create_before_anything_runs_and_delete_removes_the_seed() {
        let mut sp = spec();
        sp.pubkey = "ssh-ed25519 AAAA".into();
        let mut d = hv("");
        assert!(d.create(&sp).is_err());
        assert!(d.runner.0.borrow().is_empty());
        let s = hv("").script_delete("antspawn-j1").unwrap();
        assert!(s.contains("antspawn-j1-seed.iso") && s.contains("antspawn-j1-seed'"));
    }

    #[test]
    fn the_hash_is_checked_before_any_disk_is_made() {
        let s = hv("").script_create(&spec()).unwrap();
        let h = s.find("Get-FileHash").unwrap();
        assert!(h < s.find("New-VHD").unwrap());
        assert!(s.contains(&format!("'{}'", "AB".repeat(32))));
        assert!(s.contains("throw"));
    }

    #[test]
    fn an_image_without_a_pinned_hash_or_with_a_bad_one_is_refused() {
        let mut sp = spec();
        sp.image = "other".into();
        assert!(
            hv("")
                .script_create(&sp)
                .unwrap_err()
                .contains("no pinned hash")
        );
        let mut d = hv("");
        d.cfg.base_hashes.insert("ubuntu-24".into(), "zz".into());
        assert!(d.create(&spec()).is_err());
        assert!(d.runner.0.borrow().is_empty());
    }

    #[test]
    fn a_name_without_our_prefix_is_refused_before_anything_runs() {
        let mut d = hv("");
        assert!(d.delete("my-laptop-vm").is_err());
        assert!(d.stop("antspawn-x'; calc").is_err());
        assert!(d.runner.0.borrow().is_empty());
    }

    #[test]
    fn delete_is_idempotent_by_construction() {
        let s = hv("").script_delete("antspawn-j1").unwrap();
        assert!(s.contains("if ($v)"));
        assert!(s.contains("Test-Path -LiteralPath"));
        assert!(s.contains("Remove-VM"));
    }

    #[test]
    fn a_hostile_image_or_switch_cannot_end_the_literal() {
        let mut sp = spec();
        sp.image = "x'; Remove-VM *; '".into();
        assert!(
            hv("").script_create(&sp).is_err(),
            "an unpinned image never gets a script"
        );
        let mut d = hv("");
        d.cfg.base_hashes.insert(sp.image.clone(), "ab".repeat(32));
        let s = d.script_create(&sp).unwrap();
        assert!(
            s.contains("x''; Remove-VM *; ''"),
            "quote doubled inside one literal"
        );
        sp.slot.switch = "a\nRemove-VM *".into();
        assert!(d.script_create(&sp).is_err());
    }

    #[test]
    fn list_splits_lines_and_drops_blanks() {
        let d = hv("antspawn-a\r\n\r\nmy-laptop-vm\n");
        assert_eq!(d.list().unwrap(), vec!["antspawn-a", "my-laptop-vm"]);
    }
}
