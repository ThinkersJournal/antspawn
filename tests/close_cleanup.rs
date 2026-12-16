// SPDX-License-Identifier: MIT OR Apache-2.0
//! The close-time cleanup of the account's processes and scheduled tasks, in-process as the current user
//! (no elevation, no account). What may be touched is narrowed to this test's own process id and task
//! name, and a process and a task that existed BEFORE the baseline must survive. Windows only.
#![cfg(windows)]

use std::process::{Command, Stdio};

use antspawn::account_sweep::{Baseline, sweep};
use antspawn::bind::pid_alive;

const NEW_TASK: &str = "antspawn-cleanup-test-new";
const OLD_TASK: &str = "antspawn-cleanup-test-old";

fn make_task(name: &str) {
    let o = Command::new("schtasks.exe")
        .args([
            "/Create",
            "/TN",
            name,
            "/SC",
            "ONCE",
            "/ST",
            "23:59",
            "/SD",
            "01/01/2099",
            "/TR",
            "cmd.exe /c exit",
            "/F",
        ])
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
}

fn task_exists(name: &str) -> bool {
    Command::new("schtasks.exe")
        .args(["/Query", "/TN", name])
        .output()
        .unwrap()
        .status
        .success()
}

fn delete_task(name: &str) {
    let _ = Command::new("schtasks.exe")
        .args(["/Delete", "/TN", name, "/F"])
        .output();
}

fn sleeper() -> std::process::Child {
    Command::new("ping.exe")
        .args(["-n", "120", "127.0.0.1"])
        .stdout(Stdio::null())
        .spawn()
        .unwrap()
}

#[test]
fn the_cleanup_removes_what_is_new_and_keeps_what_was_there() {
    delete_task(NEW_TASK);
    delete_task(OLD_TASK);
    let mut old_proc = sleeper();
    make_task(OLD_TASK);
    let base = Baseline::take().expect("baseline");

    let mut new_proc = sleeper();
    let new_pid = new_proc.id();
    make_task(NEW_TASK);
    // Controls: before the sweep both new things are there, so a pass cannot be vacuous.
    assert!(pid_alive(new_pid), "control: the new process must run");
    assert!(task_exists(NEW_TASK), "control: the new task must exist");

    let report = sweep(
        &base,
        &|_| false,
        &|p| p == new_pid,
        &|t| t.trim_start_matches('\\') == NEW_TASK,
        4,
    )
    .expect("sweep");

    let new_dead = new_proc.try_wait().unwrap().is_some();
    let old_alive = old_proc.try_wait().unwrap().is_none();
    let (new_task, old_task) = (task_exists(NEW_TASK), task_exists(OLD_TASK));
    let _ = (new_proc.kill(), old_proc.kill());
    delete_task(NEW_TASK);
    delete_task(OLD_TASK);

    assert!(new_dead, "the new process was not ended");
    assert!(!new_task, "the new task was not deleted");
    assert!(old_alive, "a process from before the baseline was ended");
    assert!(old_task, "a task from before the baseline was deleted");
    assert!(report.is_clean(), "{report:?}");
    assert_eq!(report.killed, vec![new_pid]);
}
