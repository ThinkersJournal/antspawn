// SPDX-License-Identifier: MIT OR Apache-2.0
//! Close-time cleanup of the account's processes and scheduled tasks.
//!
//! The runner takes a [`Baseline`] of what the account owns before a session or job starts, and
//! at the end [`sweep`]s everything the account owns that was not there at the start: its processes
//! are killed and its scheduled tasks deleted, repeated until nothing new appears.
//!
//! The runner runs as the account, so "owned by the account" is "its process token names the same user
//! as ours" (read natively: `tasklist /FI USERNAME` takes minutes on a busy box) and "visible to the
//! account's own `schtasks /Query`". A process is told apart by its id AND its start time, so a reused
//! id is never taken for the old process. Windows only; elsewhere both calls are empty.
//! Enumeration that cannot be read is an ERROR, never "nothing found": an empty answer from a failed
//! listing would read as clean.

use std::collections::BTreeSet;
#[cfg(windows)]
use std::process::Command;

/// The per-user lock a runner holds from before its baseline until after its sweep. The cleanup takes
/// "everything new that the account owns" to be this runner's, which is only true while no other runner
/// of the same account is working; the lock makes that so instead of assuming it. It lives in the
/// user's own temp folder (so it is per user) and is released by the OS when the holder ends, however.
pub fn lock_account(wait: std::time::Duration) -> Result<std::fs::File, String> {
    let path = std::env::temp_dir().join("antspawn-account-cleanup.lock");
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    let end = std::time::Instant::now() + wait;
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(std::fs::TryLockError::WouldBlock) if std::time::Instant::now() < end => {
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            Err(std::fs::TryLockError::WouldBlock) => {
                return Err(format!(
                    "another runner of this account was still working after {} s ({})",
                    wait.as_secs(),
                    path.display()
                ));
            }
            Err(std::fs::TryLockError::Error(e)) => return Err(format!("{}: {e}", path.display())),
        }
    }
}

/// What the account owned when the session began.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Baseline {
    procs: BTreeSet<Proc>,
    tasks: BTreeSet<String>,
}

/// One process: its id and the time it started (a 64-bit FILETIME), which together never repeat.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Proc {
    pub pid: u32,
    pub started: u64,
}

/// What a [`sweep`] did. `leftover` names anything still there after the last pass.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Report {
    pub killed: Vec<u32>,
    pub tasks_deleted: Vec<String>,
    pub leftover: Vec<String>,
}

impl Report {
    pub fn is_clean(&self) -> bool {
        self.leftover.is_empty()
    }
}

/// The task names in `schtasks /Query /FO CSV /NH` output (the first field), without repeated header
/// rows. A task name is a path (`\Name`, `\Folder\Name`).
pub fn parse_schtasks(csv: &str) -> BTreeSet<String> {
    csv.lines()
        .map(str::trim)
        .filter(|l| l.starts_with('"'))
        .filter_map(|l| csv_fields(l).into_iter().next())
        .filter(|n| n.starts_with('\\'))
        .collect()
}

fn csv_fields(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' if quoted && chars.peek() == Some(&'"') => {
                cur.push('"');
                chars.next();
            }
            '"' => quoted = !quoted,
            ',' if !quoted => out.push(std::mem::take(&mut cur)),
            c => cur.push(c),
        }
    }
    out.push(cur);
    out
}

#[cfg(windows)]
fn run(program: &str, args: &[&str]) -> Result<String, String> {
    let o = Command::new(program)
        .args(args)
        .output()
        .map_err(|e| format!("{program}: {e}"))?;
    if !o.status.success() {
        return Err(format!(
            "{program} {}: {} {}",
            args.join(" "),
            o.status,
            String::from_utf8_lossy(&o.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&o.stdout).into_owned())
}

#[cfg(windows)]
mod native {
    //! Process listing and killing through the OS, by token owner.
    use std::collections::BTreeSet;

    use windows_sys::Win32::Foundation::{
        CloseHandle, FILETIME, HANDLE, INVALID_HANDLE_VALUE, LocalFree,
    };
    use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
    use windows_sys::Win32::Security::{GetTokenInformation, TOKEN_QUERY, TOKEN_USER, TokenUser};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, GetProcessTimes, OpenProcess, OpenProcessToken,
        PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE, QueryFullProcessImageNameW,
        TerminateProcess,
    };

    use super::Proc;

    /// The SID text of the token's user.
    fn token_user(token: HANDLE) -> Option<String> {
        let mut len = 0u32;
        // SAFETY: a size query: a null buffer of length 0 makes the call report the length it needs.
        unsafe { GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut len) };
        if len == 0 {
            return None;
        }
        let mut buf = vec![0u8; len as usize];
        // SAFETY: `buf` is `len` writable bytes, as the size query asked.
        let ok = unsafe {
            GetTokenInformation(token, TokenUser, buf.as_mut_ptr().cast(), len, &mut len)
        };
        if ok == 0 {
            return None;
        }
        // SAFETY: on success `buf` begins with a TOKEN_USER whose SID points into `buf`.
        let sid = unsafe { (*buf.as_ptr().cast::<TOKEN_USER>()).User.Sid };
        let mut text: *mut u16 = std::ptr::null_mut();
        // SAFETY: `sid` is a valid SID; the string it makes is LocalAlloc'd and freed below.
        if unsafe { ConvertSidToStringSidW(sid, &mut text) } == 0 || text.is_null() {
            return None;
        }
        let mut n = 0;
        // SAFETY: `text` is a NUL-terminated wide string.
        while unsafe { *text.add(n) } != 0 {
            n += 1;
        }
        // SAFETY: `n` code units were just counted before the NUL.
        let out = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(text, n) });
        // SAFETY: `text` came from ConvertSidToStringSidW and is freed once.
        unsafe { LocalFree(text.cast()) };
        Some(out)
    }

    pub(super) fn own_sid() -> Result<String, String> {
        let mut token: HANDLE = std::ptr::null_mut();
        // SAFETY: our own process handle; `token` receives a handle closed below.
        if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
            return Err("could not open our own token".into());
        }
        let sid = token_user(token);
        // SAFETY: `token` was opened above.
        unsafe { CloseHandle(token) };
        sid.ok_or_else(|| "could not read our own user".into())
    }

    fn start_time(h: HANDLE) -> Option<u64> {
        let z = FILETIME {
            dwLowDateTime: 0,
            dwHighDateTime: 0,
        };
        let (mut c, mut e, mut k, mut u) = (z, z, z, z);
        // SAFETY: `h` is a live process handle; the four out-pointers are valid FILETIMEs.
        if unsafe { GetProcessTimes(h, &mut c, &mut e, &mut k, &mut u) } == 0 {
            return None;
        }
        Some((u64::from(c.dwHighDateTime) << 32) | u64::from(c.dwLowDateTime))
    }

    /// Every process whose token user is ours. A process that cannot be opened is somebody else's
    /// (ours always can), so it is not listed; the listing itself failing is an error.
    pub fn mine() -> Result<BTreeSet<Proc>, String> {
        let me = own_sid()?;
        // SAFETY: a plain snapshot call; the handle is closed below.
        let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
        if snap == INVALID_HANDLE_VALUE {
            return Err("could not snapshot the process list".into());
        }
        let mut out = BTreeSet::new();
        // SAFETY: an all-zero PROCESSENTRY32W is a valid empty value; `dwSize` is set as the API needs.
        let mut e: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
        e.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        // SAFETY: `snap` is a live snapshot and `e` a properly sized entry.
        let mut more = unsafe { Process32FirstW(snap, &mut e) } != 0;
        while more {
            let pid = e.th32ProcessID;
            if pid != 0 {
                // SAFETY: opening by id with the least right that reads the token and times.
                let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
                if !h.is_null() {
                    let mut token: HANDLE = std::ptr::null_mut();
                    // SAFETY: `h` is live; `token` receives a handle closed below.
                    if unsafe { OpenProcessToken(h, TOKEN_QUERY, &mut token) } != 0 {
                        if token_user(token).as_deref() == Some(me.as_str())
                            && let Some(started) = start_time(h)
                        {
                            out.insert(Proc { pid, started });
                        }
                        // SAFETY: `token` was opened above.
                        unsafe { CloseHandle(token) };
                    }
                    // SAFETY: `h` was opened above.
                    unsafe { CloseHandle(h) };
                }
            }
            // SAFETY: as for Process32FirstW.
            more = unsafe { Process32NextW(snap, &mut e) } != 0;
        }
        // SAFETY: `snap` was created above.
        unsafe { CloseHandle(snap) };
        Ok(out)
    }

    /// The full path of the executable of process `pid`, if it can be read.
    pub fn image(pid: u32) -> Option<String> {
        // SAFETY: opening by id with the least right that reads the image name.
        let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if h.is_null() {
            return None;
        }
        let mut buf = [0u16; 1024];
        let mut n = buf.len() as u32;
        // SAFETY: `buf` has `n` writable code units; `n` receives the length written.
        let ok = unsafe { QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut n) };
        // SAFETY: `h` was opened above.
        unsafe { CloseHandle(h) };
        (ok != 0).then(|| String::from_utf16_lossy(&buf[..n as usize]))
    }

    /// Terminate `p` if the process with that id still started when it did.
    pub fn kill(p: Proc) -> Result<(), String> {
        // SAFETY: opening by id with the rights this function uses.
        let h = unsafe {
            OpenProcess(
                PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION,
                0,
                p.pid,
            )
        };
        if h.is_null() {
            return Err(format!("process {} is gone or not ours", p.pid));
        }
        let r = if start_time(h) == Some(p.started) {
            // SAFETY: `h` is live and has PROCESS_TERMINATE.
            if unsafe { TerminateProcess(h, 1) } == 0 {
                Err(format!("process {} would not end", p.pid))
            } else {
                Ok(())
            }
        } else {
            Err(format!("process {} is gone (its id was reused)", p.pid))
        };
        // SAFETY: `h` was opened above.
        unsafe { CloseHandle(h) };
        r
    }
}

#[cfg(windows)]
fn list_procs() -> Result<BTreeSet<Proc>, String> {
    native::mine()
}

#[cfg(not(windows))]
fn list_procs() -> Result<BTreeSet<Proc>, String> {
    Ok(BTreeSet::new())
}

#[cfg(windows)]
fn list_tasks() -> Result<BTreeSet<String>, String> {
    // No task at all makes `schtasks` exit non-zero with a notice on stderr; that is an empty set.
    match run("schtasks.exe", &["/Query", "/FO", "CSV", "/NH"]) {
        Ok(t) => Ok(parse_schtasks(&t)),
        Err(e) if e.contains("no scheduled tasks") || e.contains("There are no") => {
            Ok(BTreeSet::new())
        }
        Err(e) => Err(e),
    }
}

#[cfg(not(windows))]
fn list_tasks() -> Result<BTreeSet<String>, String> {
    Ok(BTreeSet::new())
}

#[cfg(windows)]
fn kill(p: Proc) -> Result<(), String> {
    native::kill(p)
}

#[cfg(not(windows))]
fn kill(_: Proc) -> Result<(), String> {
    Ok(())
}

#[cfg(windows)]
fn delete_task(name: &str) -> Result<(), String> {
    run("schtasks.exe", &["/Delete", "/TN", name, "/F"]).map(|_| ())
}

#[cfg(not(windows))]
fn delete_task(_: &str) -> Result<(), String> {
    Ok(())
}

impl Baseline {
    /// Read what the account owns now. Fails when either listing cannot be read: a session must not start
    /// on a baseline it could not take, because its end could not then tell what is new.
    pub fn take() -> Result<Baseline, String> {
        Ok(Baseline {
            procs: list_procs()?,
            tasks: list_tasks()?,
        })
    }

    /// A baseline from known sets (tests).
    #[cfg(test)]
    pub fn of(procs: &[Proc], tasks: &[&str]) -> Baseline {
        Baseline {
            procs: procs.iter().copied().collect(),
            tasks: tasks.iter().map(|t| (*t).to_owned()).collect(),
        }
    }
}

/// Is process `pid` running the same executable as this process? The runner spares these in its own
/// cleanup: a second runner waiting for the account's lock is a runner, not something a job left behind.
/// Only the real runner image matches (its folder is writable by administrators only), and a copy of it
/// started by a job does nothing a job could not do itself.
pub fn is_own_image(pid: u32) -> bool {
    #[cfg(windows)]
    {
        let (Some(theirs), Ok(ours)) = (native::image(pid), std::env::current_exe()) else {
            return false;
        };
        theirs.eq_ignore_ascii_case(&ours.to_string_lossy())
    }
    #[cfg(not(windows))]
    {
        let _ = pid;
        false
    }
}

/// Kill every process of ours that was not in the baseline (never one `spare` names, this process, or the ids
/// `only_pid` refuses), and delete every scheduled task that was not. `only_*` narrow what may be
/// touched, for a test run as a user whose other processes must be left alone: the runner passes
/// `|_| true`. Repeats until a pass finds nothing new or `passes` is spent; what is still there then is
/// `leftover`.
pub fn sweep(
    base: &Baseline,
    spare: &dyn Fn(u32) -> bool,
    only_pid: &dyn Fn(u32) -> bool,
    only_task: &dyn Fn(&str) -> bool,
    passes: usize,
) -> Result<Report, String> {
    let me = std::process::id();
    let fresh = |base: &Baseline| -> Result<(Vec<Proc>, Vec<String>), String> {
        let procs = list_procs()?
            .into_iter()
            .filter(|p| !base.procs.contains(p) && p.pid != me && !spare(p.pid) && only_pid(p.pid))
            .collect();
        let tasks = list_tasks()?
            .into_iter()
            .filter(|t| !base.tasks.contains(t) && only_task(t))
            .collect();
        Ok((procs, tasks))
    };
    let mut report = Report::default();
    for _ in 0..passes.max(1) {
        let (procs, tasks) = fresh(base)?;
        if procs.is_empty() && tasks.is_empty() {
            return Ok(report);
        }
        for p in procs {
            // One that is already gone (its parent's tree went first) is not a failure.
            match kill(p) {
                Ok(()) => report.killed.push(p.pid),
                Err(e) if e.contains("is gone") => {}
                Err(e) => report.leftover.push(e),
            }
        }
        for t in tasks {
            match delete_task(&t) {
                Ok(()) => report.tasks_deleted.push(t),
                Err(e) => report.leftover.push(format!("task {t}: {e}")),
            }
        }
    }
    // Spent without a clean pass: what is there now is what is left.
    let (procs, tasks) = fresh(base)?;
    report.leftover = procs
        .into_iter()
        .map(|p| format!("process {}", p.pid))
        .chain(tasks.into_iter().map(|t| format!("task {t}")))
        .collect();
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schtasks_rows_give_their_names_without_repeated_headers() {
        let t = "\"\\Job one\",\"N/A\",\"Ready\"\r\n\"TaskName\",\"Next Run Time\",\"Status\"\r\n\"\\Dir\\Two\",\"12/17/2026\",\"Running\"\r\n";
        assert_eq!(
            parse_schtasks(t),
            BTreeSet::from(["\\Job one".to_owned(), "\\Dir\\Two".to_owned()])
        );
        assert!(parse_schtasks("INFO: There are no scheduled tasks.\r\n").is_empty());
    }

    #[test]
    fn a_quoted_comma_and_a_doubled_quote_stay_inside_their_field() {
        assert_eq!(
            csv_fields("\"a,b\",\"c\"\"d\",\"e\""),
            vec!["a,b", "c\"d", "e"]
        );
    }

    #[test]
    fn a_second_holder_waits_out_its_time_and_gets_the_lock_once_the_first_lets_go() {
        // The lock is per user, so another test in this binary may hold it: take it first, then expect.
        let first = lock_account(std::time::Duration::from_secs(60)).unwrap();
        let err = lock_account(std::time::Duration::from_millis(300)).unwrap_err();
        assert!(err.contains("another runner"), "{err}");
        drop(first);
        lock_account(std::time::Duration::from_secs(60))
            .expect("free again after the first is dropped");
    }

    #[test]
    fn a_holder_that_is_waited_for_gets_the_lock_when_it_lets_go_inside_the_wait() {
        let first = lock_account(std::time::Duration::from_secs(60)).unwrap();
        let t0 = std::time::Instant::now();
        let releaser = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(700));
            drop(first);
        });
        let got = lock_account(std::time::Duration::from_secs(30));
        let waited = t0.elapsed();
        releaser.join().unwrap();
        assert!(
            got.is_ok(),
            "it must wait for a holder that lets go in time"
        );
        assert!(
            waited >= std::time::Duration::from_millis(600),
            "it took the lock before the holder let go ({waited:?})"
        );
        drop(got);
    }

    #[test]
    fn a_holder_that_never_lets_go_is_waited_for_the_whole_time_and_then_refused() {
        let first = lock_account(std::time::Duration::from_secs(60)).unwrap();
        let t0 = std::time::Instant::now();
        let err = lock_account(std::time::Duration::from_millis(900)).unwrap_err();
        let waited = t0.elapsed();
        assert!(err.contains("another runner"), "{err}");
        assert!(
            waited >= std::time::Duration::from_millis(800)
                && waited < std::time::Duration::from_secs(20),
            "it must wait out its time, not give up at once or never: {waited:?}"
        );
        drop(first);
    }

    #[cfg(windows)]
    #[test]
    fn the_process_listing_holds_this_process_and_its_child_but_not_the_systems() {
        let mut child = std::process::Command::new("ping.exe")
            .args(["-n", "30", "127.0.0.1"])
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let listed = list_procs().unwrap();
        let me = std::process::id();
        let mine = listed.iter().find(|p| p.pid == me).copied();
        let kid = listed.iter().find(|p| p.pid == child.id()).copied();
        let _ = child.kill();
        let _ = child.wait();
        let (mine, kid) = (
            mine.expect("this process is listed"),
            kid.expect("its child is listed"),
        );
        // The System process (pid 4) belongs to another user, so it is not ours.
        assert!(
            listed.iter().all(|p| p.pid != 4),
            "the System process was listed as ours"
        );
        // Start times are FILETIMEs of now (2012 to 2100), the child's after its parent's.
        let (lo, hi) = (130_000_000_000_000_000u64, 160_000_000_000_000_000u64);
        assert!((lo..hi).contains(&mine.started), "{}", mine.started);
        assert!((lo..hi).contains(&kid.started), "{}", kid.started);
        assert!(
            kid.started > mine.started,
            "a child started before its parent"
        );
        // The same process read twice gives the same start time (so a reused id is told apart).
        assert_eq!(
            list_procs().unwrap().iter().find(|p| p.pid == me),
            Some(&mine)
        );
    }

    #[cfg(windows)]
    #[test]
    fn our_own_user_as_read_from_the_token_is_the_one_whoami_reports() {
        // `whoami /user /fo csv /nh` prints "DOMAIN\\name","S-1-5-21-..." : an independent source.
        let o = std::process::Command::new("whoami.exe")
            .args(["/user", "/fo", "csv", "/nh"])
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&o.stdout).into_owned();
        let sid = csv_fields(text.trim())
            .into_iter()
            .nth(1)
            .expect("a SID column");
        assert!(sid.starts_with("S-1-"), "{text}");
        assert_eq!(native::own_sid().unwrap(), sid);
    }

    #[cfg(windows)]
    #[test]
    fn a_process_image_is_its_executable_and_only_this_executable_is_our_own_image() {
        let me = std::process::id();
        let ours = std::env::current_exe().unwrap();
        let img = native::image(me).expect("this process has an image");
        assert!(
            img.eq_ignore_ascii_case(&ours.to_string_lossy()),
            "{img} vs {}",
            ours.display()
        );
        assert!(is_own_image(me));
        let mut child = std::process::Command::new("ping.exe")
            .args(["-n", "30", "127.0.0.1"])
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let theirs = native::image(child.id());
        let own = is_own_image(child.id());
        let _ = child.kill();
        let _ = child.wait();
        assert!(
            theirs.is_some_and(|t| t.to_ascii_lowercase().ends_with("ping.exe")),
            "a child's image is its own executable"
        );
        assert!(!own, "another executable was taken for ours");
    }

    #[cfg(windows)]
    #[test]
    fn a_process_that_started_when_it_did_is_killed_and_one_that_did_not_is_refused() {
        let mut child = std::process::Command::new("ping.exe")
            .args(["-n", "30", "127.0.0.1"])
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let real = list_procs()
            .unwrap()
            .into_iter()
            .find(|p| p.pid == child.id())
            .expect("child listed");
        let wrong = Proc {
            started: real.started + 1,
            ..real
        };
        let refused = kill(wrong).unwrap_err();
        assert!(refused.contains("is gone"), "{refused}");
        assert!(
            child.try_wait().unwrap().is_none(),
            "a process with another start time was killed"
        );
        kill(real).expect("the real one is killed");
        let code = child.wait().unwrap();
        assert!(
            !code.success(),
            "terminated with exit code 1, not a normal ping end"
        );
    }

    #[test]
    fn the_report_is_clean_only_without_leftovers() {
        let mut r = Report::default();
        assert!(r.is_clean());
        r.leftover.push("process 1".into());
        assert!(!r.is_clean());
    }

    #[test]
    fn a_baseline_of_known_sets_compares_equal_to_itself() {
        let (a, b) = (Proc { pid: 1, started: 5 }, Proc { pid: 2, started: 6 });
        assert_eq!(
            Baseline::of(&[a, b], &["\\t"]),
            Baseline::of(&[b, a], &["\\t"])
        );
    }
}
