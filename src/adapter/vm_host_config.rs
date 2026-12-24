// SPDX-License-Identifier: MIT OR Apache-2.0
//! `vm-host.toml`, beside the adapter config: where the runner base image and the VMs live (ROADMAP row 40). Read only when a group
//! names the `hyperv-vm` launcher. Set by whoever starts the adapter, never by a job. It holds paths and a hash, no secret: the guest
//! password is made per VM (`guest_secret`), never here.

use std::net::{Ipv4Addr, SocketAddrV4};
use std::path::{Path, PathBuf};

use serde::Deserialize;

use super::vm_backend::{GuestNet, VmHostConfig};

fn memory() -> u32 {
    4096
}
fn vcpus() -> u8 {
    2
}
fn runner_dir() -> String {
    r"C:\runner".into()
}
fn ready_s() -> u64 {
    300
}
fn retention_days() -> u64 {
    super::failed_logs::DEFAULT_RETENTION_DAYS
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VmHostFile {
    /// The read-only base disk, full path.
    pub base: String,
    /// Its SHA-256 (64 hex digits). A base nobody pinned is not booted from.
    pub base_sha256: String,
    /// Folder the adapter's account has full control of (differencing disks, VM files).
    pub vm_dir: String,
    /// The pool switch's name.
    pub switch: String,
    /// The guest's static address on the switch's /30.
    pub guest_address: Ipv4Addr,
    /// The egress proxy on the host's end of that /30 (one of the group's `egress_listen`).
    pub proxy: SocketAddrV4,
    #[serde(default = "memory")]
    pub memory_mb: u32,
    #[serde(default = "vcpus")]
    pub vcpus: u8,
    /// The runner folder in the guest (holds `run.cmd`).
    #[serde(default = "runner_dir")]
    pub runner_dir: String,
    /// Longest the guest may take to answer PowerShell Direct after start.
    #[serde(default = "ready_s")]
    pub ready_s: u64,
    /// Keep redacted copies of the runner's `_diag` logs when a runner VM fails (`docs/DESIGN-FAILED-RUN-LOGS.md`). Off unless set.
    #[serde(default)]
    pub collect_failed_logs: bool,
    /// Days a kept copy lives; `0` keeps nothing.
    #[serde(default = "retention_days")]
    pub failed_log_retention_days: u64,
}

/// `vm-host.toml` beside `config`.
pub fn path_for(config: &Path) -> PathBuf {
    config
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("vm-host.toml")
}

impl VmHostFile {
    pub fn from_toml(text: &str) -> Result<Self, String> {
        let f: VmHostFile = toml::from_str(text).map_err(|e| e.to_string())?;
        f.validate()?;
        Ok(f)
    }

    fn validate(&self) -> Result<(), String> {
        if self.base_sha256.len() != 64 || !self.base_sha256.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err("base_sha256 must be 64 hex digits".into());
        }
        for (k, v) in [
            ("base", &self.base),
            ("vm_dir", &self.vm_dir),
            ("switch", &self.switch),
            ("runner_dir", &self.runner_dir),
        ] {
            if v.trim().is_empty() {
                return Err(format!("{k} is empty"));
            }
        }
        for (k, v) in [("base", &self.base), ("vm_dir", &self.vm_dir)] {
            if !windows_absolute(v) {
                return Err(format!("{k} must be an absolute path"));
            }
        }
        if !(512..=65536).contains(&self.memory_mb) {
            return Err("memory_mb must be 512..=65536".into());
        }
        if !(1..=32).contains(&self.vcpus) {
            return Err("vcpus must be 1..=32".into());
        }
        if !(10..=1800).contains(&self.ready_s) {
            return Err("ready_s must be 10..=1800".into());
        }
        if self.failed_log_retention_days > super::failed_logs::MAX_RETENTION_DAYS {
            return Err(format!(
                "failed_log_retention_days must be 0..={}",
                super::failed_logs::MAX_RETENTION_DAYS
            ));
        }
        self.net().check()?;
        Ok(())
    }

    pub fn net(&self) -> GuestNet {
        GuestNet {
            address: self.guest_address,
            proxy: self.proxy,
        }
    }

    /// The host configuration `ScriptHost` takes.
    pub fn host(&self, secret_dir: PathBuf) -> VmHostConfig {
        VmHostConfig {
            base: self.base.clone(),
            base_sha256: self.base_sha256.clone(),
            vm_dir: self.vm_dir.clone(),
            switch: self.switch.clone(),
            net: self.net(),
            memory_mb: self.memory_mb,
            vcpus: self.vcpus,
            secret_dir,
            runner_dir: self.runner_dir.clone(),
        }
    }
}

/// Read and check the file beside `config`. A missing file is an error naming where it should be.
pub fn load(config: &Path) -> Result<VmHostFile, String> {
    let path = path_for(config);
    let text = std::fs::read_to_string(&path).map_err(|e| {
        format!(
            "a `hyperv-vm` group needs {} ({}): base, base_sha256, vm_dir, switch",
            path.display(),
            e.kind()
        )
    })?;
    VmHostFile::from_toml(&text).map_err(|e| format!("{}: {e}", path.display()))
}

/// These are Windows host paths, so judge them as such on every platform:
/// a drive letter and separator (`C:\x`), or a UNC path (`\\host\share`).
fn windows_absolute(v: &str) -> bool {
    let b = v.as_bytes();
    let drive = b.len() >= 3
        && b[0].is_ascii_alphabetic()
        && b[1] == b':'
        && (b[2] == b'\\' || b[2] == b'/');
    drive || v.starts_with("\\\\")
}

#[cfg(test)]
mod tests {
    use super::*;

    const OK: &str = r#"
base = 'C:\vmimages\pilot\core-vendor-base.vhdx'
base_sha256 = "4E6F8F78DE851B9DCFB0685BBC5126E9726B63E0B74F3E34F8D8088E39EA6C0B"
vm_dir = 'C:\vmimages\pilot-run'
switch = "antspawn-pool-1"
guest_address = "10.77.1.2"
proxy = "10.77.1.1:3128"
"#;

    #[test]
    fn a_minimal_file_takes_the_defaults() {
        let f = VmHostFile::from_toml(OK).unwrap();
        assert_eq!((f.memory_mb, f.vcpus, f.ready_s), (4096, 2, 300));
        assert_eq!(f.runner_dir, r"C:\runner");
        // failed-run logs are off, and the retention is the one constant
        assert!(!f.collect_failed_logs);
        assert_eq!(
            f.failed_log_retention_days,
            crate::adapter::failed_logs::DEFAULT_RETENTION_DAYS
        );
        assert_eq!(f.failed_log_retention_days, 7);
    }

    #[test]
    fn failed_run_logs_are_opt_in_and_retention_zero_and_the_ceiling_are_accepted() {
        let on = VmHostFile::from_toml(&format!(
            "{OK}collect_failed_logs = true\nfailed_log_retention_days = 0\n"
        ))
        .unwrap();
        assert!(on.collect_failed_logs);
        assert_eq!(on.failed_log_retention_days, 0);
        let max = crate::adapter::failed_logs::MAX_RETENTION_DAYS;
        let at =
            VmHostFile::from_toml(&format!("{OK}failed_log_retention_days = {max}\n")).unwrap();
        assert_eq!(at.failed_log_retention_days, max);
        let over = VmHostFile::from_toml(&format!("{OK}failed_log_retention_days = {}\n", max + 1))
            .unwrap_err();
        assert!(over.contains("failed_log_retention_days"), "{over}");
        assert!(VmHostFile::from_toml(&format!("{OK}failed_log_retention_days = -1\n")).is_err());
        assert!(VmHostFile::from_toml(&format!("{OK}collect_failed_logs = \"yes\"\n")).is_err());
    }

    #[test]
    fn each_bad_value_is_refused_by_name() {
        for (from, to, what) in [
            ("4E6F8F78", "ZZ", "base_sha256"),
            ("antspawn-pool-1", "", "switch is empty"),
            ("10.77.1.2", "10.77.2.2", "one /30"),
            (
                r"C:\vmimages\pilot-run",
                "rel/dir",
                "vm_dir must be an absolute",
            ),
        ] {
            let bad = if what == "base_sha256" {
                OK.replace(
                    "4E6F8F78DE851B9DCFB0685BBC5126E9726B63E0B74F3E34F8D8088E39EA6C0B",
                    "4E6F",
                )
            } else {
                OK.replace(from, to)
            };
            let e = VmHostFile::from_toml(&bad).unwrap_err();
            assert!(e.contains(what), "{what}: {e}");
        }
        // control: a key nobody declared is refused, a secret-looking one included
        let e = VmHostFile::from_toml(&format!("{OK}password = \"x\"\n")).unwrap_err();
        assert!(e.contains("password"), "{e}");
        assert!(
            VmHostFile::from_toml(OK).is_ok(),
            "control: the good file loads"
        );
    }

    #[test]
    fn a_missing_file_names_where_it_belongs() {
        let e = load(Path::new(r"C:\definitely\not\here\adapter.toml")).unwrap_err();
        assert!(e.contains("vm-host.toml") && e.contains("hyperv-vm"), "{e}");
    }
}
