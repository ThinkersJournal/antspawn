// SPDX-License-Identifier: MIT OR Apache-2.0
//! Put the pinned runner into ONE guest over PowerShell Direct (ROADMAP rows 46 and 42; PM ruling 2026-12-19: copy the
//! host-verified zip into each guest, no base or image change; `docs/DESIGN-RUNNER-IN-GUEST.md`).
//!
//! The host checks the zip's length and sha256 against [`super::runner_pin`] immediately before building the script, so a
//! zip that does not match never reaches a guest. The script carries no password: it starts from
//! [`super::guest_secret::credential_preamble`], which reads the per-VM credential from its blob inside the host's own
//! PowerShell. Nothing is written but the zip and its extraction under `C:\runner` in that guest; `config.cmd` is never run and
//! no credential goes in.

use std::fs::File;
use std::path::Path;

use super::{runner_cache, runner_pin};
use crate::hyperv::quote;

/// Where the runner's listener is in the guest once the pinned zip is unpacked into `C:\runner` (`bin/Runner.Listener.exe` in
/// the zip). The stage script's read-back and the probe's default (`scripts/vm-net-probe.ps1`) both use this path; a test holds
/// them equal.
pub const LISTENER_PATH: &str = r"C:\runner\bin\Runner.Listener.exe";

/// The PowerShell that copies and unpacks the pinned runner into guest `vm`, or an error if the zip fails the pin.
/// `preamble` is [`super::guest_secret::credential_preamble`]'s text (it defines `$cred`).
///
/// # Errors
/// The zip is missing, has the wrong length or digest, or a name cannot be quoted.
pub fn stage_script(zip: &Path, vm: &str, preamble: &str) -> Result<String, String> {
    stage_script_checked(zip, vm, preamble, runner_pin::SIZE, runner_pin::SHA256_HEX)
}

fn stage_script_checked(
    zip: &Path,
    vm: &str,
    preamble: &str,
    size: u64,
    hex: &str,
) -> Result<String, String> {
    let f = File::open(zip).map_err(|e| format!("runner zip `{}`: {e}", zip.display()))?;
    runner_cache::verify_reader(f, size, hex).map_err(|e| e.to_string())?;
    let zip = quote(&zip.display().to_string())?;
    let vm = quote(vm)?;
    Ok(format!(
        "$ErrorActionPreference='Stop'\n{preamble}\
         $s = New-PSSession -VMName {vm} -Credential $cred\n\
         try {{\n\
         Invoke-Command -Session $s -ScriptBlock {{ New-Item -ItemType Directory -Force C:\\stage, C:\\runner | Out-Null }}\n\
         Copy-Item -ToSession $s -Path {zip} -Destination 'C:\\stage\\runner.zip' -Force\n\
         Invoke-Command -Session $s -ScriptBlock {{ & (Join-Path $env:windir 'System32\\tar.exe') -xf C:\\stage\\runner.zip -C C:\\runner; if ($LASTEXITCODE -ne 0) {{ throw 'unpack failed' }}; Remove-Item C:\\stage -Recurse -Force; Write-Output ('runner staged: ' + (Test-Path '{LISTENER_PATH}')) }}\n\
         }} finally {{ Remove-PSSession $s }}\n"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    // SHA-256("abc"), a published test vector.
    const ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    const PRE: &str = "$cred = Get-Cred\n";

    fn zip_with(bytes: &[u8]) -> (std::path::PathBuf, std::path::PathBuf) {
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let d = std::env::temp_dir().join(format!("antspawn-stage-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let p = d.join("runner.zip");
        std::fs::write(&p, bytes).unwrap();
        (d, p)
    }

    #[test]
    fn a_zip_that_matches_the_pin_gets_a_script() {
        let (d, p) = zip_with(b"abc");
        let s = stage_script_checked(&p, "antspawn-run-g-0", PRE, 3, ABC).unwrap();
        assert!(
            s.contains("New-PSSession -VMName 'antspawn-run-g-0'")
                && s.contains("Copy-Item -ToSession"),
            "{s}"
        );
        assert!(s.contains(PRE), "the credential preamble is first");
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn the_read_back_looks_where_the_zip_puts_the_listener_and_the_probe_agrees() {
        let (d, p) = zip_with(b"abc");
        let s = stage_script_checked(&p, "antspawn-run-g-0", PRE, 3, ABC).unwrap();
        // the zip keeps the listener in `bin\`
        assert!(s.contains(&format!("Test-Path '{LISTENER_PATH}'")), "{s}");
        assert!(
            LISTENER_PATH.ends_with(r"\bin\Runner.Listener.exe"),
            "{LISTENER_PATH}"
        );
        assert!(
            !s.contains(r"C:\runner\Runner.Listener.exe"),
            "the read-back names the top of C:\\runner: {s}"
        );
        // the probe script's default is the same path
        let probe = include_str!("../../scripts/vm-net-probe.ps1");
        let line = probe
            .lines()
            .find(|l| l.contains("$RunnerExe"))
            .expect("the probe declares RunnerExe");
        assert!(line.contains(&format!("'{LISTENER_PATH}'")), "{line}");
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn the_pinned_zip_keeps_the_listener_in_bin_when_it_is_on_this_box() {
        let zip =
            std::path::PathBuf::from(r"C:\vmimages\installers\actions-runner-win-x64-2.338.1.zip");
        let Ok(f) = File::open(&zip) else {
            eprintln!("UNVERIFIED: {} is not on this box", zip.display());
            return;
        };
        if runner_cache::verify_reader(f, runner_pin::SIZE, runner_pin::SHA256_HEX).is_err() {
            eprintln!("UNVERIFIED: {} does not match the pin", zip.display());
            return;
        }
        let mut a = zip::ZipArchive::new(File::open(&zip).unwrap()).unwrap();
        let names: Vec<String> = a
            .file_names()
            .map(|n| n.expect("a readable entry name").to_string())
            .collect();
        drop(
            a.by_name("run.cmd")
                .expect("control: run.cmd is at the top"),
        );
        let want = LISTENER_PATH
            .trim_start_matches(r"C:\runner\")
            .replace('\\', "/");
        assert_eq!(want, "bin/Runner.Listener.exe");
        assert!(names.contains(&want), "{want} is not in the pinned zip");
        assert!(
            !names.iter().any(|n| n == "Runner.Listener.exe"),
            "the listener is also at the top"
        );
    }

    #[test]
    fn a_wrong_length_is_refused_before_any_script() {
        let (d, p) = zip_with(b"abcd");
        let e = stage_script_checked(&p, "antspawn-run-g-0", PRE, 3, ABC).unwrap_err();
        assert!(e.contains("4 bytes"), "{e}");
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn a_wrong_hash_of_the_right_length_is_refused() {
        let (d, p) = zip_with(b"abd");
        let e = stage_script_checked(&p, "antspawn-run-g-0", PRE, 3, ABC).unwrap_err();
        assert!(e.contains("sha256"), "{e}");
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn a_missing_zip_is_refused_and_the_real_pin_refuses_a_small_file() {
        assert!(
            stage_script(Path::new(r"C:\no\such\runner.zip"), "antspawn-run-g-0", PRE).is_err()
        );
        let (d, p) = zip_with(b"abc");
        assert!(
            stage_script(&p, "antspawn-run-g-0", PRE).is_err(),
            "the real pin accepted 3 bytes"
        );
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn the_script_holds_no_password_in_any_form() {
        // canary: a fresh per-guest password exists in this process; the script built for that guest must not carry it
        let pw = super::super::guest_secret::fresh().unwrap();
        let pw = pw.expose().to_string();
        let (d, p) = zip_with(b"abc");
        let pre = super::super::guest_secret::credential_preamble(
            Path::new(r"C:\Users\x\AppData\Local\antspawn\guests"),
            "antspawn-run-g-0",
        )
        .unwrap();
        let s = stage_script_checked(&p, "antspawn-run-g-0", &pre, 3, ABC).unwrap();
        let hex: String = pw.bytes().map(|b| format!("{b:02x}")).collect();
        for form in [pw.as_str(), hex.as_str(), &pw[4..]] {
            assert!(!s.contains(form), "the password is in the script text");
        }
        assert!(
            !s.contains("-AsPlainText") && !s.contains("ConvertTo-SecureString"),
            "{s}"
        );
        // control: the check does see the password when it is there
        assert!(format!("{s}{pw}").contains(&pw));
        let _ = std::fs::remove_dir_all(d);
    }
}
