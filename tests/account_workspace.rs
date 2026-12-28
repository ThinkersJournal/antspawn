// SPDX-License-Identifier: MIT OR Apache-2.0
//! Both workspace modes on the REAL restricted account (slice W5 measurement): runner-only,
//! UNVERIFIED until the account is set up and the deployed `spawn-runner.exe` carries sessions.
//! Never `#[ignore]`d. Record real runs in `docs/MEASUREMENTS.md` with date and ref.
//!
//! * `copy-back`: an edit made by the account lands in the real tree ONLY after `apply`, and only for
//!   the reviewed set (known-bad control: before `apply` the real file is unchanged, and a wrong
//!   `set_hash` writes nothing).
//! * `bind`: the account edits the real folder in place; a sibling folder that was NOT granted stays
//!   unreadable to it (known-bad control: if the grant widened the account's reach this would pass the
//!   read), and `close` removes the grant (read back from the journal).
//!
//! The throwaway trees live under the launcher's temp dir. `git status` inside a bind session is
//! asserted to work (ROADMAP row 29).
#![cfg(windows)]

use std::fs;
use std::path::PathBuf;

use antspawn::bind::{Icacls, Journal, pid_alive};
use antspawn::launchers::account::Account;
use antspawn::probes::account;
use antspawn::workspace::{Approvals, Mode, Policy};
use antspawn::workspace_session::{WorkspaceSession, open_bound};
use antspawn::{ExecRequest, Exit, Launcher, Session};

fn out(o: &antspawn::ExecOutcome) -> String {
    String::from_utf8_lossy(o.streams.stdout.as_deref().unwrap_or_default()).into_owned()
}

fn tree(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("antspawn-acctws-{tag}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(d.join(".git")).unwrap();
    fs::write(d.join("a.txt"), "one").unwrap();
    d
}

fn ready() -> Option<Account> {
    if !account::set_up() {
        println!(
            "UNVERIFIED: task AntSpawnRunner is not registered; account setup has not been applied here"
        );
        return None;
    }
    let acct = Account::default();
    match acct.open_session() {
        Ok(s) => {
            let _ = s.close();
            Some(acct)
        }
        Err(e) => {
            println!("UNVERIFIED: the deployed spawn-runner cannot host a session yet: {e}");
            None
        }
    }
}

fn run(s: &mut dyn Session, cmd: &str) -> antspawn::ExecOutcome {
    s.exec(&ExecRequest::new(["cmd", "/c", cmd])).unwrap()
}

#[test]
fn copy_back_on_the_real_account_lands_the_reviewed_edit_only_after_apply() {
    let Some(acct) = ready() else { return };
    let real = tree("copy");
    let inner = acct.open_session().unwrap();
    let mut ws = WorkspaceSession::open(inner, &real, Mode::CopyBack, Policy::default())
        .expect("copy the project in as the real account");
    assert_eq!(run(&mut ws, "echo edited> a.txt").exit, Exit::Code(0));
    assert_eq!(run(&mut ws, "echo new> n.txt").exit, Exit::Code(0));
    // Control: the account has edited its copy; the real tree is untouched.
    assert_eq!(fs::read_to_string(real.join("a.txt")).unwrap(), "one");
    assert!(!real.join("n.txt").exists());

    let sum = ws.stage_changes().unwrap();
    assert_eq!(
        sum.changes.modified.keys().collect::<Vec<_>>(),
        ["a.txt"],
        "{sum:?}"
    );
    assert_eq!(
        sum.changes.added.keys().collect::<Vec<_>>(),
        ["n.txt"],
        "{sum:?}"
    );
    let wrong = ws.apply_staged(&"0".repeat(64), &Approvals::default());
    assert!(wrong.is_err());
    assert_eq!(fs::read_to_string(real.join("a.txt")).unwrap(), "one");

    let r = ws
        .apply_staged(&sum.set_hash, &Approvals::default())
        .unwrap();
    assert!(r.is_clean(), "{r:?}");
    assert!(
        fs::read_to_string(real.join("a.txt"))
            .unwrap()
            .contains("edited")
    );
    assert!(real.join("n.txt").is_file());
    assert!(ws.stage_changes().unwrap().changes.is_empty());
    Box::new(ws).close().unwrap();
    let _ = fs::remove_dir_all(&real);
}

/// ROADMAP row 29 follow-up: bind under `C:\Projects` (where the account has an explicit deny that the
/// subtree grant must beat) on a throwaway tree with many protected paths. Prints the open cost (one
/// `icacls` per protected path). Nothing here touches a real project: the tree is made and removed here.
#[test]
fn bind_under_the_projects_folder_beats_the_inherited_deny_and_costs_are_printed() {
    let Some(acct) = ready() else { return };
    let base = PathBuf::from(r"C:\Projects");
    if !base.is_dir() {
        println!(
            "UNVERIFIED: {} does not exist on this machine",
            base.display()
        );
        return;
    }
    let real = base.join(format!("antspawn-bindprobe-{}", std::process::id()));
    let _ = fs::remove_dir_all(&real);
    const PACKAGES: usize = 20;
    fs::create_dir_all(real.join(".git")).unwrap();
    fs::write(real.join("a.txt"), "one").unwrap();
    for i in 0..PACKAGES {
        let d = real.join(format!("pkg{i}"));
        fs::create_dir_all(d.join(".github")).unwrap();
        fs::write(d.join("CLAUDE.md"), "x").unwrap();
        fs::write(d.join("lib.txt"), "y").unwrap();
    }
    let jdir =
        std::env::temp_dir().join(format!("antspawn-acctws-pjournal-{}", std::process::id()));
    let journal = Journal::new(jdir.clone());
    let t0 = std::time::Instant::now();
    let opened = open_bound(
        &acct,
        &real,
        Policy::default(),
        &journal,
        Box::new(Icacls),
        &pid_alive,
    );
    let open_cost = t0.elapsed();
    match opened {
        Err(e) => {
            println!("bind under C:\\Projects REFUSED after {open_cost:?}: {e}");
            let _ = fs::remove_dir_all(&real);
            let _ = fs::remove_dir_all(&jdir);
            panic!("bind under C:\\Projects failed: {e}");
        }
        Ok(mut ws) => {
            // 1 root .git + PACKAGES x (.github + CLAUDE.md) protected paths.
            println!(
                "bind under C:\\Projects: open took {open_cost:?} for {} protected paths",
                1 + 2 * PACKAGES
            );
            let w = run(&mut ws, "echo edited> a.txt");
            assert_eq!(w.exit, Exit::Code(0), "{}", out(&w));
            assert!(
                fs::read_to_string(real.join("a.txt"))
                    .unwrap()
                    .contains("edited"),
                "the grant did not beat the inherited deny: the edit never reached the folder"
            );
            // Control: a protected file stays unwritable.
            let bad = run(&mut ws, "echo pwn> pkg0\\CLAUDE.md");
            assert_ne!(bad.exit, Exit::Code(0), "wrote a protected file");
            assert_eq!(
                fs::read_to_string(real.join("pkg0").join("CLAUDE.md")).unwrap(),
                "x"
            );
            let t1 = std::time::Instant::now();
            Box::new(ws).close().unwrap();
            println!("bind under C:\\Projects: close took {:?}", t1.elapsed());
        }
    }
    assert!(
        journal.entries().is_empty(),
        "close left a grant journal entry"
    );
    let _ = fs::remove_dir_all(&real);
    let _ = fs::remove_dir_all(&jdir);
}

#[test]
fn bind_on_the_real_account_edits_in_place_keeps_siblings_out_and_removes_the_grant() {
    let Some(acct) = ready() else { return };
    let real = tree("bind");
    // A real repository, so the git probe below is about the account and not a fake `.git`.
    fs::remove_dir_all(real.join(".git")).unwrap();
    let init = std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(&real)
        .status();
    println!("git init in the bind tree: {init:?}");
    let sibling = tree("sibling");
    fs::write(sibling.join("secret.txt"), "not yours").unwrap();
    let jdir = std::env::temp_dir().join(format!("antspawn-acctws-journal-{}", std::process::id()));
    let journal = Journal::new(jdir.clone());
    let mut ws = open_bound(
        &acct,
        &real,
        Policy::default(),
        &journal,
        Box::new(Icacls),
        &pid_alive,
    )
    .expect("grant the account the project folder and open a session in it");
    assert_eq!(ws.mode(), Mode::Bind);
    assert_eq!(run(&mut ws, "echo edited> a.txt").exit, Exit::Code(0));
    assert!(
        fs::read_to_string(real.join("a.txt"))
            .unwrap()
            .contains("edited"),
        "an edit by the account did not reach the real folder"
    );
    // Control: a folder that was not granted stays closed to the account.
    let read = run(
        &mut ws,
        &format!("type \"{}\"", sibling.join("secret.txt").display()),
    );
    assert_ne!(
        read.exit,
        Exit::Code(0),
        "the account read an ungranted sibling: {}",
        out(&read)
    );
    // ROADMAP row 29 (fixed 2026-11-17): the deny on `.git` must not carry SYNCHRONIZE (else the
    // account cannot list it and git searches upward), and the bind session supplies `safe.directory`
    // (else "dubious ownership"). The tree is a real repository made by the owner before the grant.
    let git = run(&mut ws, "git status --porcelain 2>&1");
    assert_eq!(git.exit, Exit::Code(0), "git status failed: {}", out(&git));
    assert!(out(&git).contains("a.txt"), "{}", out(&git));
    Box::new(ws).close().unwrap();
    assert!(
        journal.entries().is_empty(),
        "close left a grant journal entry"
    );
    let _ = fs::remove_dir_all(&real);
    let _ = fs::remove_dir_all(&sibling);
    let _ = fs::remove_dir_all(&jdir);
}

/// The account may not move a nested protected file aside by renaming the folder that holds it.
#[test]
fn bind_on_the_real_account_cannot_displace_a_nested_protected_file() {
    let Some(acct) = ready() else { return };
    let real = tree("displace");
    fs::create_dir_all(real.join("pkg").join("deep")).unwrap();
    fs::write(real.join("pkg").join("deep").join("CLAUDE.md"), "owner").unwrap();
    let jdir =
        std::env::temp_dir().join(format!("antspawn-acctws-djournal-{}", std::process::id()));
    let journal = Journal::new(jdir.clone());
    let mut ws = open_bound(
        &acct,
        &real,
        Policy::default(),
        &journal,
        Box::new(Icacls),
        &pid_alive,
    )
    .expect("bind");
    for cmd in [
        "ren pkg\\deep deep-old 2>&1",
        "ren pkg pkg-old 2>&1",
        "move .git git-old 2>&1",
        "mkdir .git\\sub 2>&1",
        "mkdir pkg\\deep 2>&1 & echo account> pkg\\deep\\CLAUDE.md",
        "mklink /H hard pkg\\deep\\CLAUDE.md 2>&1 & echo account> hard",
    ] {
        let o = run(&mut ws, cmd);
        println!("`{cmd}` -> {:?} {}", o.exit, out(&o).trim());
    }
    let new = ws.new_protected_paths();
    println!("new protected paths reported: {new:?}");
    let now = fs::read_to_string(real.join("pkg").join("deep").join("CLAUDE.md"));
    let git = real.join(".git").is_dir();
    Box::new(ws).close().unwrap();
    let _ = fs::remove_dir_all(&real);
    let _ = fs::remove_dir_all(&jdir);
    assert!(git, ".git was moved");
    assert_eq!(
        now.unwrap().trim(),
        "owner",
        "the protected file was replaced"
    );
}

/// Closing a bind must not follow a junction the account made and edit ACLs outside the tree.
/// Both trees are throwaway folders under the temp dir.
#[test]
fn bind_on_the_real_account_close_does_not_follow_a_junction_out_of_the_tree() {
    let Some(acct) = ready() else { return };
    let who = acct
        .bind_principal()
        .expect("the account launcher names its account");
    let real = tree("junction");
    let outside = tree("outside");
    let icacls = |args: &[&str]| {
        let o = std::process::Command::new("icacls.exe")
            .arg(&outside)
            .args(args)
            .output()
            .unwrap();
        String::from_utf8_lossy(&o.stdout).into_owned()
    };
    icacls(&["/deny", &format!("{who}:(OI)(CI)(W)")]);
    let before = icacls(&[]);
    assert!(
        before.contains(&who),
        "control: the outside deny is in place: {before}"
    );
    let jdir =
        std::env::temp_dir().join(format!("antspawn-acctws-jjournal-{}", std::process::id()));
    let journal = Journal::new(jdir.clone());
    let mut ws = open_bound(
        &acct,
        &real,
        Policy::default(),
        &journal,
        Box::new(Icacls),
        &pid_alive,
    )
    .expect("bind");
    let o = run(
        &mut ws,
        &format!(
            "mklink /J j {} 2>&1 & fsutil reparsepoint query j",
            outside.display()
        ),
    );
    println!("mklink -> {:?} {}", o.exit, out(&o).trim());
    // Control: the junction resolves to the outside folder, seen from the host.
    assert!(
        real.join("j").join("a.txt").exists(),
        "the junction was not made"
    );
    let closed = Box::new(ws).close();
    println!("close -> {closed:?}");
    let after = icacls(&[]);
    println!("outside before:\n{before}\noutside after:\n{after}");
    let _ = fs::remove_dir(real.join("j"));
    let _ = fs::remove_dir_all(&real);
    let _ = fs::remove_dir_all(&outside);
    let _ = fs::remove_dir_all(&jdir);
    assert!(
        after.contains(&who),
        "close removed the deny on a folder outside the tree"
    );
}

/// Closing a bind takes back the files the account made: as their owner it could otherwise rewrite
/// their access list later. Control: in the session the account reads the file it made.
#[test]
fn bind_on_the_real_account_keeps_nothing_it_made_after_close() {
    let Some(acct) = ready() else { return };
    let real = tree("owned");
    let jdir =
        std::env::temp_dir().join(format!("antspawn-acctws-ojournal-{}", std::process::id()));
    let journal = Journal::new(jdir.clone());
    let mut ws = open_bound(
        &acct,
        &real,
        Policy::default(),
        &journal,
        Box::new(Icacls),
        &pid_alive,
    )
    .expect("bind");
    let made = run(
        &mut ws,
        "mkdir d && echo made> d\\f.txt && mklink /J d\\j . >nul && type d\\f.txt",
    );
    assert_eq!(made.exit, Exit::Code(0), "{}", out(&made));
    assert!(out(&made).contains("made"), "control: {}", out(&made));
    // A build leaves many files; one of them also carries a list naming only the account.
    let many = run(
        &mut ws,
        "mkdir many && (for /l %i in (1,1,2000) do @echo x> many\\%i) && echo own> own.txt \
         && icacls own.txt /inheritance:r /grant %USERNAME%:F >nul",
    );
    println!(
        "made 2000 files and a protected list -> {:?} {}",
        many.exit,
        out(&many).trim()
    );
    let t0 = std::time::Instant::now();
    let closed = Box::new(ws).close();
    println!(
        "close over 2000 account files took {:?}: {closed:?}",
        t0.elapsed()
    );

    let f = real.join("d").join("f.txt");
    let mut s = acct.open_session().unwrap();
    let script = format!(
        "$p='{}'; try {{ $s=New-Object Security.AccessControl.FileSecurity; \
         $me=[Security.Principal.WindowsIdentity]::GetCurrent().User; \
         $s.AddAccessRule((New-Object Security.AccessControl.FileSystemAccessRule($me,'FullControl','Allow'))); \
         [IO.File]::SetAccessControl($p,$s); 'REWRITTEN' }} catch {{ 'refused' }}",
        f.display()
    );
    let o = s
        .exec(&ExecRequest::new([
            "powershell.exe",
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            &script,
        ]))
        .unwrap();
    s.close().unwrap();
    let owner_reads = fs::read_to_string(&f);
    // The file whose list names only the account cannot be taken back: `close` says so, the owner
    // deletes it, and the kept journal entry is then reclaimed.
    let deleted = fs::remove_file(real.join("own.txt"));
    let kept = journal.entries().len();
    let retried = antspawn::bind::reclaim(&journal, &Icacls, &|_| false);
    let _ = fs::remove_dir(real.join("d").join("j"));
    let _ = fs::remove_dir_all(&real);
    let _ = fs::remove_dir_all(&jdir);
    let err = closed.expect_err("a list naming only the account must be reported");
    assert!(err.to_string().contains("own.txt"), "{err}");
    assert_eq!(many.exit, Exit::Code(0), "control: {}", out(&many));
    deleted.expect("the owner can delete it");
    assert_eq!(kept, 1, "the entry was not kept");
    assert!(retried.iter().all(|(_, r)| r.is_ok()), "{retried:?}");
    assert!(out(&o).contains("refused"), "{}", out(&o));
    assert!(owner_reads.unwrap().contains("made"));
}

/// The account may not hard-link another bound tree's protected file into its own: closing its bind
/// would then remove that file's deny. Control: the same link to a file it made itself works.
#[test]
fn bind_on_the_real_account_cannot_hard_link_another_trees_protected_file() {
    let Some(acct) = ready() else { return };
    let (a, b) = (tree("linka"), tree("linkb"));
    fs::write(b.join("CLAUDE.md"), "owner").unwrap();
    let jdir =
        std::env::temp_dir().join(format!("antspawn-acctws-ljournal-{}", std::process::id()));
    let journal = Journal::new(jdir.clone());
    let bind = |root: &PathBuf| {
        open_bound(
            &acct,
            root,
            Policy::default(),
            &journal,
            Box::new(Icacls),
            &pid_alive,
        )
        .expect("bind")
    };
    // The runner hosts one session at a time, so the other tree gets its grant with no session.
    let who = acct.bind_principal().expect("account name");
    let other = antspawn::bind::BindGrant::open(
        &b,
        &who,
        &Policy::default(),
        &journal,
        Box::new(Icacls),
        &pid_alive,
    )
    .expect("grant on the other tree");
    let mut ws = bind(&a);
    let control = run(
        &mut ws,
        "echo x> mine.txt && mklink /H mine2.txt mine.txt 2>&1",
    );
    let link = run(
        &mut ws,
        &format!("mklink /H stolen {} 2>&1", b.join("CLAUDE.md").display()),
    );
    println!("control {:?} {}", control.exit, out(&control).trim());
    println!("link {:?} {}", link.exit, out(&link).trim());
    let made = a.join("stolen").exists();
    // The control's two names are one file with more than one name: `close` leaves it and says so
    // (the owner deletes both, then the kept entry is reclaimed).
    let closed = Box::new(ws).close();
    let deleted = [a.join("mine.txt"), a.join("mine2.txt")].map(fs::remove_file);
    let after = std::process::Command::new("icacls.exe")
        .arg(b.join("CLAUDE.md"))
        .output()
        .unwrap();
    let after = String::from_utf8_lossy(&after.stdout).into_owned();
    println!("{after}");
    other.revoke().unwrap();
    // Only the entry `close` kept is left on file.
    let retried = antspawn::bind::reclaim(&journal, &Icacls, &|_| false);
    let kept = journal.entries().len();
    let _ = fs::remove_dir_all(&a);
    let _ = fs::remove_dir_all(&b);
    let _ = fs::remove_dir_all(&jdir);
    assert_eq!(control.exit, Exit::Code(0), "control: {}", out(&control));
    assert!(!made, "the link was made");
    let err = closed.expect_err("a file with two names must be reported");
    assert!(err.to_string().contains("mine2.txt"), "{err}");
    assert!(deleted.iter().all(Result::is_ok), "{deleted:?}");
    assert_eq!(retried.len(), 1, "{retried:?}");
    assert!(retried[0].1.is_ok(), "{retried:?}");
    assert_eq!(kept, 0);
    assert!(after.contains("antspawn-run"), "the deny is gone: {after}");
}

/// ROADMAP row 28, the last unmeasured part: a process of the account still running while `close`
/// walks and after it returns. The host writes `bg.ps1` into the tree before the bind; the session
/// starts it detached. It holds one file open (opened while the grant stood), and once a second
/// appends a timestamped line to it through that handle and tries to create a NEW file by name,
/// logging both results through the held handle. Controls: before `close` both succeed. The test
/// prints what happens after `close` (process alive? held handle still writing? new files made?)
/// and asserts only the controls and that the owner can take the tree back.
#[test]
fn bind_on_the_real_account_a_running_process_during_and_after_close() {
    let Some(acct) = ready() else { return };
    let real = tree("live");
    let jdir =
        std::env::temp_dir().join(format!("antspawn-acctws-pjournal-{}", std::process::id()));
    let journal = Journal::new(jdir.clone());
    let script = real.join("bg.ps1");
    fs::write(
        &script,
        "$ErrorActionPreference='Stop'\r\n\
         $pidf = Join-Path $PSScriptRoot 'pid.txt'\r\n\
         [IO.File]::WriteAllText($pidf, [string]$PID)\r\n\
         $fs = [IO.File]::Open((Join-Path $PSScriptRoot 'held.log'),'Append','Write','ReadWrite,Delete')\r\n\
         function L($t){ $b=[Text.Encoding]::ASCII.GetBytes(([DateTime]::UtcNow.ToString('HH:mm:ss.fff'))+' '+$t+\"`n\"); $fs.Write($b,0,$b.Length); $fs.Flush() }\r\n\
         for($i=0;$i -lt 40;$i++){\r\n\
           L \"tick $i\"\r\n\
           try { [IO.File]::WriteAllText((Join-Path $PSScriptRoot \"new$i.txt\"),'x'); L \"new$i ok\" } catch { L \"new$i refused\" }\r\n\
           Start-Sleep -Seconds 1\r\n\
         }\r\n\
         L 'done'\r\n",
    )
    .unwrap();
    let mut ws = open_bound(
        &acct,
        &real,
        Policy::default(),
        &journal,
        Box::new(Icacls),
        &pid_alive,
    )
    .expect("bind");
    // Not through `cmd /c`: Rust's argument escaping turns the quotes into `\"`, which cmd misreads.
    let launch = format!(
        "Start-Process powershell -WindowStyle Hidden -ArgumentList '-NoProfile','-ExecutionPolicy','Bypass','-File','{}'",
        script.display()
    );
    let start = ws
        .exec(&ExecRequest::new([
            "powershell.exe",
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            &launch,
        ]))
        .unwrap();
    println!("start -> {:?} {}", start.exit, out(&start).trim());
    std::thread::sleep(std::time::Duration::from_secs(5));
    let before = fs::read_to_string(real.join("held.log")).unwrap_or_default();
    let pid = fs::read_to_string(real.join("pid.txt")).unwrap_or_default();
    let pid = pid.trim().to_owned();
    println!(
        "before close: pid {pid:?}, held.log lines {}",
        before.lines().count()
    );
    let utc = || chrono_free_utc();
    let running = |p: &str| p.parse::<u32>().is_ok_and(pid_alive);
    let t0 = std::time::Instant::now();
    println!("close starts {}", utc());
    let closed = Box::new(ws).close();
    println!(
        "close returned after {:?} at {}: {closed:?}",
        t0.elapsed(),
        utc()
    );
    let alive_at_close = !pid.is_empty() && running(&pid);
    println!("process {pid} alive right after close: {alive_at_close}");
    std::thread::sleep(std::time::Duration::from_secs(8));
    let alive_later = !pid.is_empty() && running(&pid);
    println!("process {pid} alive 8 s after close: {alive_later}");
    // Wait for the script's own end (40 s) before reading, so nothing is mid-write.
    for _ in 0..60 {
        if !running(&pid) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_secs(1));
    }
    let log = fs::read_to_string(real.join("held.log")).unwrap_or_default();
    println!("--- held.log (UTC; close returned at the time printed above) ---\n{log}---");
    let new_files: Vec<_> = fs::read_dir(&real)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with("new"))
        .collect();
    println!("new*.txt present at the end: {}", new_files.len());
    let acl = std::process::Command::new("icacls.exe")
        .arg(&real)
        .output()
        .unwrap();
    println!(
        "tree list after: {}",
        String::from_utf8_lossy(&acl.stdout).trim()
    );
    let entries = journal.entries().len();
    println!("journal entries after close: {entries}");
    let removed = fs::remove_dir_all(&real);
    let _ = fs::remove_dir_all(&jdir);
    assert_eq!(start.exit, Exit::Code(0), "control: {}", out(&start));
    assert!(
        before.contains("tick 0") && before.contains("new0 ok"),
        "control: the process must write and create files before close: {before:?}"
    );
    removed.expect("the owner can remove the tree afterwards");
}

fn chrono_free_utc() -> String {
    let d = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap();
    let s = d.as_secs() % 86_400;
    format!(
        "{:02}:{:02}:{:02}.{:03}",
        s / 3600,
        s / 60 % 60,
        s % 60,
        d.subsec_millis()
    )
}

/// Owner and access list of `p`, one `owner=` line then one `rule=` line per entry.
fn owner_and_rules(p: &std::path::Path) -> String {
    let script = format!(
        "$p='{}'; $k=if ([IO.Directory]::Exists($p)) {{ [IO.Directory] }} else {{ [IO.File] }}; \
         $a=$k::GetAccessControl($p); 'owner=' + $a.GetOwner([Security.Principal.NTAccount]).Value; \
         $a.GetAccessRules($true,$true,[Security.Principal.NTAccount]) | ForEach-Object {{ \
         'rule=' + $_.IdentityReference.Value + ' ' + $_.AccessControlType + ' ' + $_.FileSystemRights + \
         ' inherited=' + $_.IsInherited }}",
        p.display()
    );
    let o = std::process::Command::new("powershell.exe")
        .env_remove("PSModulePath")
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    String::from_utf8_lossy(&o.stdout).replace('\r', "")
}

fn owner_is(acl: &str, who: &str) -> bool {
    let want = format!("\\{}", who.to_ascii_lowercase());
    acl.lines()
        .any(|l| l.starts_with("owner=") && l.to_ascii_lowercase().ends_with(&want))
}

fn names(acl: &str, who: &str) -> bool {
    let want = format!("\\{} ", who.to_ascii_lowercase());
    acl.lines()
        .any(|l| l.starts_with("rule=") && l.to_ascii_lowercase().contains(&want))
}

/// Who owns what the account makes in a bound tree and what its list says, during the session and
/// after `close`. Control: a file the launcher's user made is not the account's.
#[test]
fn bind_on_the_real_account_owner_and_list_of_created_files() {
    let Some(acct) = ready() else { return };
    let who = acct.bind_principal().expect("account name");
    let real = tree("acl");
    let jdir =
        std::env::temp_dir().join(format!("antspawn-acctws-ajournal-{}", std::process::id()));
    let journal = Journal::new(jdir.clone());
    let mut ws = open_bound(
        &acct,
        &real,
        Policy::default(),
        &journal,
        Box::new(Icacls),
        &pid_alive,
    )
    .expect("bind");
    let made = run(&mut ws, "mkdir d && echo made> d\\f.txt");
    assert_eq!(made.exit, Exit::Code(0), "{}", out(&made));
    let paths = [real.join("d"), real.join("d").join("f.txt")];
    let during: Vec<_> = paths.iter().map(|p| owner_and_rules(p)).collect();
    let mine = owner_and_rules(&real.join("a.txt"));
    Box::new(ws).close().unwrap();
    let after: Vec<_> = paths.iter().map(|p| owner_and_rules(p)).collect();
    for (p, (d, a)) in paths.iter().zip(during.iter().zip(&after)) {
        println!("{}\n during:\n{d} after:\n{a}", p.display());
    }
    println!("the launcher user's a.txt during:\n{mine}");
    let _ = fs::remove_dir_all(&real);
    let _ = fs::remove_dir_all(&jdir);
    assert!(!owner_is(&mine, &who), "control: {mine}");
    for d in &during {
        assert!(
            owner_is(d, &who),
            "the account does not own what it made: {d}"
        );
    }
    for a in &after {
        assert!(!owner_is(a, &who), "still the account's after close: {a}");
        assert!(!names(a, &who), "still named after close: {a}");
    }
}

/// More protected paths and pinned folders than one ACL batch (50) holds: every one holds, not only
/// the first batch. Control: an unprotected folder can be renamed.
#[test]
fn bind_on_the_real_account_holds_more_than_one_batch_of_protected_folders() {
    let Some(acct) = ready() else { return };
    let who = acct.bind_principal().expect("account name");
    let real = tree("batch");
    let pkg = |i: usize| real.join(format!("pkg{i:02}"));
    for i in 0..60 {
        fs::create_dir_all(pkg(i)).unwrap();
        fs::write(pkg(i).join("CLAUDE.md"), "owner").unwrap();
    }
    fs::create_dir_all(real.join("free")).unwrap();
    let jdir =
        std::env::temp_dir().join(format!("antspawn-acctws-bjournal-{}", std::process::id()));
    let journal = Journal::new(jdir.clone());
    let t0 = std::time::Instant::now();
    let mut ws = open_bound(
        &acct,
        &real,
        Policy::default(),
        &journal,
        Box::new(Icacls),
        &pid_alive,
    )
    .expect("bind");
    println!("open with 60 pinned folders took {:?}", t0.elapsed());
    let pinned = journal.entries().remove(0).1.unwrap().pinned.len();
    for cmd in [
        "for /d %d in (pkg*) do @ren %d moved-%d 2>nul",
        "for /d %d in (pkg*) do @(echo account> %d\\CLAUDE.md) 2>nul",
        "ren free free2",
    ] {
        let o = run(&mut ws, cmd);
        println!("`{cmd}` -> {:?} {}", o.exit, out(&o).trim());
    }
    let held: Vec<usize> = (0..60)
        .filter(|&i| {
            fs::read_to_string(pkg(i).join("CLAUDE.md")).is_ok_and(|t| t.trim() == "owner")
        })
        .collect();
    let free = real.join("free2").is_dir();
    let t1 = std::time::Instant::now();
    Box::new(ws).close().unwrap();
    println!("close took {:?}", t1.elapsed());
    let left: Vec<usize> = (0..60)
        .filter(|&i| {
            names(&owner_and_rules(&pkg(i)), &who)
                || names(&owner_and_rules(&pkg(i).join("CLAUDE.md")), &who)
        })
        .collect();
    let _ = fs::remove_dir_all(&real);
    let _ = fs::remove_dir_all(&jdir);
    assert_eq!(pinned, 60);
    assert!(free, "control: an unprotected folder can be renamed");
    assert_eq!(held.len(), 60, "moved or rewritten; held: {held:?}");
    assert!(left.is_empty(), "still named after close: {left:?}");
}

/// The process [`bind_on_the_real_account_a_launcher_killed_during_open_is_reclaimed`] kills: it
/// does nothing unless that test started it.
#[test]
fn bind_open_child() {
    let (Some(root), Some(jdir)) = (
        std::env::var_os("ANTSPAWN_TEST_BIND_ROOT"),
        std::env::var_os("ANTSPAWN_TEST_BIND_JOURNAL"),
    ) else {
        return;
    };
    let ws = open_bound(
        &Account::default(),
        &PathBuf::from(root),
        Policy::default(),
        &Journal::new(PathBuf::from(jdir)),
        Box::new(Icacls),
        &pid_alive,
    )
    .expect("bind");
    println!("OPENED");
    std::thread::sleep(std::time::Duration::from_secs(120));
    drop(ws);
}

/// Paths in `root`'s tree (itself included) with an EXPLICIT entry for `who`, as `icacls /T` lists
/// them. An inherited entry (`(I)`) is not counted.
fn explicit_entries(root: &std::path::Path, who: &str) -> Vec<String> {
    let o = std::process::Command::new("icacls.exe")
        .arg(root)
        .arg("/T")
        .output()
        .unwrap();
    assert!(o.status.success(), "icacls /T failed on {}", root.display());
    let want = format!("\\{}:", who.to_ascii_lowercase());
    String::from_utf8_lossy(&o.stdout)
        .lines()
        .map(str::to_ascii_lowercase)
        .filter(|l| l.contains(&want) && !l.contains(":(i)"))
        .collect()
}

/// A launcher killed while `open` is at work leaves a record that `reclaim` clears. The kill comes
/// on an observed state: the journal entry, the first deny, the first folder pin, the grant. Only
/// the launcher is killed, so an ACL batch already running finishes on its own.
#[test]
fn bind_on_the_real_account_a_launcher_killed_during_open_is_reclaimed() {
    let Some(acct) = ready() else { return };
    let who = acct.bind_principal().expect("account name");
    for stage in ["journal", "deny", "pin", "grant"] {
        let real = tree(&format!("kill-{stage}"));
        for i in 0..60 {
            fs::create_dir_all(real.join(format!("pkg{i:02}"))).unwrap();
            fs::write(real.join(format!("pkg{i:02}")).join("CLAUDE.md"), "owner").unwrap();
        }
        let jdir = std::env::temp_dir().join(format!(
            "antspawn-acctws-kjournal-{stage}-{}",
            std::process::id()
        ));
        let journal = Journal::new(jdir.clone());
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["bind_open_child", "--exact", "--nocapture"])
            .env("ANTSPAWN_TEST_BIND_ROOT", &real)
            .env("ANTSPAWN_TEST_BIND_JOURNAL", &jdir)
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let acl = |p: &std::path::Path| {
            let o = std::process::Command::new("icacls.exe")
                .arg(p)
                .output()
                .unwrap();
            String::from_utf8_lossy(&o.stdout).to_ascii_lowercase()
        };
        let named = format!("\\{}:", who.to_ascii_lowercase());
        let reached = || match stage {
            "journal" => !journal.entries().is_empty(),
            "deny" => acl(&real.join("pkg00").join("CLAUDE.md")).contains(&named),
            "pin" => acl(&real.join("pkg00")).contains(&named),
            _ => acl(&real).contains(&format!("{named}(oi)(ci)(m)")),
        };
        let t0 = std::time::Instant::now();
        let mut seen = false;
        while !seen && t0.elapsed().as_secs() < 90 {
            seen = reached();
            if !seen {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        }
        child.kill().unwrap();
        let said = child.wait_with_output().unwrap();
        let said = String::from_utf8_lossy(&said.stdout).into_owned();
        // Let a batch the dead launcher had started finish before reading.
        std::thread::sleep(std::time::Duration::from_secs(15));
        let left = explicit_entries(&real, &who).len();
        let entries = journal.entries().len();
        let reclaimed = antspawn::bind::reclaim(&journal, &Icacls, &pid_alive);
        let cleared = explicit_entries(&real, &who);
        let remaining = journal.entries().len();
        println!(
            "killed at {stage}: seen {seen}, opened {}, journal {entries}, paths named {left}; reclaim {:?}; after {}, journal {remaining}",
            said.contains("OPENED"),
            reclaimed.iter().map(|(_, r)| r).collect::<Vec<_>>(),
            cleared.len()
        );
        let again = open_bound(
            &acct,
            &real,
            Policy::default(),
            &journal,
            Box::new(Icacls),
            &pid_alive,
        )
        .map(|ws| Box::new(ws).close());
        let _ = fs::remove_dir_all(&real);
        let _ = fs::remove_dir_all(&jdir);
        assert!(seen, "control: the state `{stage}` was never seen");
        assert!(
            !said.contains("OPENED"),
            "control: the kill came after open"
        );
        assert_eq!(entries, 1, "no journal entry to reclaim from");
        if stage != "journal" {
            assert!(left > 0, "control: there is something to reclaim");
        }
        assert!(reclaimed.iter().all(|(_, r)| r.is_ok()), "{reclaimed:?}");
        assert!(cleared.is_empty(), "still named after reclaim: {cleared:?}");
        assert_eq!(remaining, 0);
        assert!(matches!(again, Ok(Ok(()))), "a new bind on the root failed");
    }
}
