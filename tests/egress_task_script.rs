// SPDX-License-Identifier: MIT OR Apache-2.0
//! `scripts/egress-task.ps1` and `scripts/egress-run.ps1` (ROADMAP row 38). The task is never registered here: the dry run is
//! run, and the wrapper is run against stand-in programs to see which exit codes ask Task Scheduler for a restart.
#![cfg(windows)]

use std::path::{Path, PathBuf};
use std::process::Command;

fn script(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("scripts")
        .join(name)
}

fn powershell(file: &Path, args: &[&std::ffi::OsStr]) -> (Option<i32>, String) {
    let out = Command::new("powershell.exe")
        .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
        .arg(file)
        .args(args)
        .env_remove("PSModulePath")
        .output()
        .expect("powershell.exe runs");
    let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&out.stderr));
    (out.status.code(), text)
}

#[test]
fn dry_run_prints_the_plan_and_says_nothing_changed() {
    let (code, out) = powershell(
        &script("egress-task.ps1"),
        &["-Config".as_ref(), r"C:\x\adapter.toml".as_ref()],
    );
    assert_eq!(code, Some(0), "{out}");
    assert!(out.contains("DRY RUN (nothing is changed)"), "{out}");
    assert!(out.contains("AntSpawnEgress"), "{out}");
    assert!(out.contains("egress-run.ps1"), "{out}");
    assert!(!out.contains("PASS:"), "{out}");
}

#[test]
fn wrapper_restarts_only_for_codes_that_can_fix_themselves() {
    let dir = std::env::temp_dir().join(format!("antspawn-egress-run-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // a config error (2) must not be restarted; a bind failure (1) must be
    for (child, wrapper) in [(2, 0), (1, 1), (0, 0)] {
        let exe = dir.join(format!("exit{child}.cmd"));
        std::fs::write(&exe, format!("@exit /b {child}\r\n")).unwrap();
        let (code, out) = powershell(
            &script("egress-run.ps1"),
            &[
                "-Config".as_ref(),
                "unused.toml".as_ref(),
                "-Exe".as_ref(),
                exe.as_os_str(),
                "-LogDir".as_ref(),
                dir.as_os_str(),
            ],
        );
        assert_eq!(code, Some(wrapper), "child {child}: {out}");
        let log = std::fs::read_to_string(dir.join("egress-run.log")).unwrap();
        assert!(log.contains(&format!("ended with exit {child}")), "{log}");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}
