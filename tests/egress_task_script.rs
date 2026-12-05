// SPDX-License-Identifier: MIT OR Apache-2.0
//! `scripts/egress-run.ps1` against a stand-in proxy (a `.cmd` that exits with a chosen code) and the dry run of
//! `scripts/adapter-task.ps1 -Task Egress`. Neither registers a task or shows that Task Scheduler runs it.
#![cfg(windows)]

use std::path::PathBuf;
use std::process::Command;

fn script(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("scripts")
        .join(name)
}

fn powershell(file: &str, args: &[&str]) -> (i32, String) {
    let out = Command::new("powershell.exe")
        .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
        .arg(script(file))
        .args(args)
        .output()
        .unwrap();
    let text =
        String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr);
    (out.status.code().unwrap(), text)
}

/// (script exit code, attempts logged) when the stand-in proxy always exits with `proxy_exit`.
fn run(proxy_exit: i32) -> (i32, usize) {
    let dir = std::env::temp_dir().join(format!(
        "antspawn-egress-run-{}-{proxy_exit}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let fake = dir.join("fake.cmd");
    std::fs::write(&fake, format!("@exit /b {proxy_exit}\r\n")).unwrap();
    let (code, text) = powershell(
        "egress-run.ps1",
        &[
            "-Config",
            "unused.toml",
            "-Exe",
            fake.to_str().unwrap(),
            "-LogDir",
            dir.to_str().unwrap(),
            "-RetryDelaySeconds",
            "0",
        ],
    );
    let log = std::fs::read_to_string(dir.join("egress-run.log")).expect(&text);
    std::fs::remove_dir_all(&dir).unwrap();
    (code, log.matches("starting the proxy").count())
}

#[test]
fn a_failed_bind_is_retried_three_times_then_reported() {
    assert_eq!(run(1), (1, 4));
}

#[test]
fn a_config_error_is_not_retried() {
    assert_eq!(run(2), (0, 1));
}

#[test]
fn the_dry_run_names_the_egress_task_and_the_adapter_stays_the_default() {
    let (code, text) = powershell(
        "adapter-task.ps1",
        &[
            "-Config",
            r"C:\x\adapter.toml",
            "-Task",
            "Egress",
            "-CheckSni",
        ],
    );
    assert_eq!(code, 0, "{text}");
    assert!(
        text.contains("AntSpawnEgress") && text.contains("egress-run.ps1"),
        "{text}"
    );
    assert!(
        text.contains("DRY RUN") && text.contains("-CheckSni"),
        "{text}"
    );

    let (code, text) = powershell("adapter-task.ps1", &["-Config", r"C:\x\adapter.toml"]);
    assert_eq!(code, 0, "{text}");
    assert!(
        text.contains("AntSpawnAdapter") && text.contains("adapter-run.ps1"),
        "{text}"
    );
    assert!(!text.contains("egress"), "{text}");
}

#[test]
fn control_an_egress_only_option_on_the_adapter_task_is_refused() {
    let (code, text) = powershell(
        "adapter-task.ps1",
        &["-Config", r"C:\x\a.toml", "-CheckSni"],
    );
    assert_ne!(code, 0, "{text}");
}
