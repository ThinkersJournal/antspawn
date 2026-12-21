// SPDX-License-Identifier: MIT OR Apache-2.0
//! Failed-run logs for the VM runner path (ROADMAP row 50, `docs/DESIGN-FAILED-RUN-LOGS.md`).
//!
//! Off unless the operator sets `collect_failed_logs = true` in `vm-host.toml`. When a runner VM fails after the runner was
//! started, the newest few `_diag` logs are read out of the guest and **redacted in memory before anything is written**: the
//! only write path is [`Sink::put`], and it is only ever handed redacted bytes. A file larger than [`MAX_FILE_BYTES`] is dropped
//! whole. Copies live under the adapter's own state folder for `failed_log_retention_days` (default
//! [`DEFAULT_RETENTION_DAYS`]; `0` keeps nothing and reads nothing). Nothing is uploaded or attached anywhere.
//!
//! Redaction removes each secret the adapter holds for the run (the guest password) in these forms: as is, base64 (standard and
//! URL-safe), hex (both cases) and percent-encoded; and it replaces every run of [`OPAQUE_RUN`] or more base64-alphabet
//! characters (a JIT config is one such run). It does **not** find a secret split across lines, re-encoded another way, or
//! embedded at another base64 alignment inside text that is shorter than a run; those limits are stated by the tests.

use std::fs;
use std::path::{Path, PathBuf};

use base64::Engine;
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE_NO_PAD};

use crate::broker_proto::valid_vm_id;

/// How long a kept copy lives unless `vm-host.toml` says otherwise. The one place the number is written.
pub const DEFAULT_RETENTION_DAYS: u64 = 7;
/// Longest retention a config may ask for.
pub const MAX_RETENTION_DAYS: u64 = 365;
/// Most run folders kept at once; the oldest go first.
pub const MAX_RUNS: usize = 20;
/// Most files read from one guest.
pub const MAX_FILES: usize = 8;
/// A file longer than this is dropped whole, never truncated.
pub const MAX_FILE_BYTES: usize = 128 * 1024;
/// A run of this many base64-alphabet characters is replaced whatever it is.
pub const OPAQUE_RUN: usize = 80;

const SECONDS_PER_DAY: u64 = 86_400;

/// One file read from the guest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogFile {
    pub name: String,
    pub bytes: Vec<u8>,
}

/// Where kept copies go. The only thing that writes; it is handed redacted bytes and nothing else.
pub trait Sink: Send + Sync {
    fn put(&self, run_dir: &Path, name: &str, bytes: &[u8]) -> Result<(), String>;
}

/// The real sink: files in a folder under the adapter's state folder.
pub struct FsSink;

impl Sink for FsSink {
    fn put(&self, run_dir: &Path, name: &str, bytes: &[u8]) -> Result<(), String> {
        fs::create_dir_all(run_dir)
            .map_err(|e| format!("cannot create {}: {e}", run_dir.display()))?;
        fs::write(run_dir.join(name), bytes)
            .map_err(|e| format!("cannot write {}: {e}", run_dir.join(name).display()))
    }
}

/// The operator's choice: on or off, how long, and where.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Keep {
    pub enabled: bool,
    pub retention_days: u64,
    pub dir: PathBuf,
}

impl Keep {
    /// Is anything to be read and kept? Off, or a retention of `0`, means no.
    pub fn active(&self) -> bool {
        self.enabled && self.retention_days > 0
    }
}

/// What one [`keep`] call did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Kept {
    pub dir: PathBuf,
    pub written: Vec<String>,
    pub dropped: Vec<String>,
}

fn hex(bytes: &[u8], upper: bool) -> String {
    use std::fmt::Write;
    bytes.iter().fold(String::new(), |mut s, b| {
        let _ = if upper {
            write!(s, "{b:02X}")
        } else {
            write!(s, "{b:02x}")
        };
        s
    })
}

fn percent(bytes: &[u8]) -> String {
    use std::fmt::Write;
    bytes.iter().fold(String::new(), |mut s, &b| {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            s.push(char::from(b));
        } else {
            let _ = write!(s, "%{b:02X}");
        }
        s
    })
}

/// Every spelling of `secret` that [`redact`] removes.
fn spellings(secret: &str) -> Vec<String> {
    let b = secret.as_bytes();
    let mut v = vec![
        secret.to_string(),
        STANDARD.encode(b),
        STANDARD_NO_PAD.encode(b),
        URL_SAFE_NO_PAD.encode(b),
        hex(b, false),
        hex(b, true),
        percent(b),
    ];
    v.sort();
    v.dedup();
    // the longest first, so a long spelling is not cut by a shorter one inside it
    v.sort_by_key(|s| std::cmp::Reverse(s.len()));
    v
}

fn opaque_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '+' | '/' | '=' | '-' | '_')
}

/// `text` with every held secret (in the spellings above) and every opaque run removed.
pub fn redact(text: &str, secrets: &[&str]) -> String {
    let mut out = text.to_string();
    for s in secrets.iter().filter(|s| !s.is_empty()) {
        for form in spellings(s) {
            out = out.replace(&form, "<redacted>");
        }
    }
    let mut res = String::with_capacity(out.len());
    let mut run = String::new();
    for c in out.chars() {
        if opaque_char(c) {
            run.push(c);
        } else {
            flush_run(&mut res, &mut run);
            res.push(c);
        }
    }
    flush_run(&mut res, &mut run);
    res
}

fn flush_run(res: &mut String, run: &mut String) {
    if run.len() >= OPAQUE_RUN {
        res.push_str("<redacted-token>");
    } else {
        res.push_str(run);
    }
    run.clear();
}

/// A file name that is safe to create inside the run folder: its last path component, ASCII letters, digits and `._-` only.
fn safe_name(name: &str, taken: &[String]) -> String {
    let leaf = name.rsplit(['/', '\\']).next().unwrap_or("");
    let mut s: String = leaf
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '_'
            }
        })
        .take(80)
        .collect();
    let s_trim = s.trim_start_matches('.').to_string();
    s = if s_trim.is_empty() {
        "log".into()
    } else {
        s_trim
    };
    let mut candidate = s.clone();
    let mut n = 1;
    while taken.contains(&candidate) {
        candidate = format!("{n}-{s}");
        n += 1;
    }
    candidate
}

/// Where kept copies live: `failed-runs` beside the folder of the per-VM password blobs (`guest_secret::default_dir`), in the
/// adapter's own state folder under the account's profile. No ACL is changed here: the folder inherits the profile's (the owner,
/// SYSTEM and administrators), the same place the password blobs sit.
pub fn default_dir() -> Option<PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA")?;
    Some(PathBuf::from(base).join("antspawn").join("failed-runs"))
}

/// The folder for one failed run: `<dir>\<epoch seconds>-<vm>`. The time is in the name so the sweep needs no file times.
pub fn run_dir(dir: &Path, now_secs: u64, vm: &str) -> Result<PathBuf, String> {
    if !valid_vm_id(vm) {
        return Err("refusing a failed-run folder for a name that is not one of our VMs".into());
    }
    Ok(dir.join(format!("{now_secs}-{vm}")))
}

/// Redact `files` and hand the result to `sink`. `Ok(None)` and nothing touched when the settings keep nothing.
///
/// # Errors
/// The sink failed, or `vm` is not one of our VM names.
pub fn keep(
    cfg: &Keep,
    sink: &dyn Sink,
    now_secs: u64,
    vm: &str,
    files: Vec<LogFile>,
    secrets: &[&str],
) -> Result<Option<Kept>, String> {
    if !cfg.active() {
        return Ok(None);
    }
    let _ = sweep(&cfg.dir, cfg.retention_days, now_secs); // best effort: an old copy that will not go is no reason to lose this one
    let dir = run_dir(&cfg.dir, now_secs, vm)?;
    let (mut written, mut dropped) = (Vec::new(), Vec::new());
    for f in files.into_iter().take(MAX_FILES) {
        if f.bytes.len() > MAX_FILE_BYTES {
            dropped.push(safe_name(&f.name, &[]));
            continue;
        }
        let name = safe_name(&f.name, &written);
        let clean = redact(&String::from_utf8_lossy(&f.bytes), secrets);
        sink.put(&dir, &name, clean.as_bytes())?;
        written.push(name);
    }
    Ok(Some(Kept {
        dir,
        written,
        dropped,
    }))
}

/// Parse a run folder's name back into its time. `None` for anything that is not ours.
fn folder_time(name: &str) -> Option<u64> {
    let (t, vm) = name.split_once('-')?;
    if !valid_vm_id(vm) || t.is_empty() || !t.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    t.parse().ok()
}

/// Delete run folders older than `retention_days` (all of them when it is `0`), then the oldest beyond [`MAX_RUNS`]. Touches
/// only folders named like ours; returns how many went.
///
/// # Errors
/// The folder cannot be read, or one that had to go could not be removed.
pub fn sweep(dir: &Path, retention_days: u64, now_secs: u64) -> Result<usize, String> {
    let entries = match fs::read_dir(dir) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(e) => return Err(format!("cannot read {}: {e}", dir.display())),
    };
    let mut ours: Vec<(u64, PathBuf)> = entries
        .filter_map(Result::ok)
        .filter(|e| e.path().is_dir())
        .filter_map(|e| {
            let t = folder_time(e.file_name().to_str()?)?;
            Some((t, e.path()))
        })
        .collect();
    ours.sort();
    let keep_from = now_secs.saturating_sub(retention_days.saturating_mul(SECONDS_PER_DAY));
    let mut doomed: Vec<PathBuf> = Vec::new();
    let mut live = Vec::new();
    for (t, p) in ours {
        if retention_days == 0 || t < keep_from {
            doomed.push(p);
        } else {
            live.push(p);
        }
    }
    while live.len() > MAX_RUNS {
        doomed.push(live.remove(0));
    }
    let mut failed = Vec::new();
    for p in &doomed {
        if let Err(e) = fs::remove_dir_all(p) {
            failed.push(format!("{}: {e}", p.display()));
        }
    }
    if failed.is_empty() {
        Ok(doomed.len())
    } else {
        Err(format!("could not remove: {}", failed.join("; ")))
    }
}

/// Parse the host script's output: one `FILE <name> <base64>` line per file. Lines of any other shape are ignored.
pub fn parse_output(out: &str) -> Vec<LogFile> {
    out.lines()
        .filter_map(|l| {
            let rest = l.trim().strip_prefix("FILE ")?;
            let (name, b64) = rest.split_once(' ').unwrap_or((rest, ""));
            let bytes = STANDARD.decode(b64.trim()).ok()?;
            Some(LogFile {
                name: name.to_string(),
                bytes,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    const PW: &str = "Zx9-canary-PASSWORD-4f2a/ab+cd=";

    type Writes = std::sync::Arc<Mutex<Vec<(PathBuf, String, Vec<u8>)>>>;

    fn spy_sink() -> (Spy, Writes) {
        let w = std::sync::Arc::new(Mutex::new(Vec::new()));
        (Spy(w.clone()), w)
    }
    struct Spy(Writes);
    impl Sink for Spy {
        fn put(&self, d: &Path, n: &str, b: &[u8]) -> Result<(), String> {
            self.0.lock().unwrap().push((d.into(), n.into(), b.into()));
            Ok(())
        }
    }

    fn cfg(days: u64) -> Keep {
        Keep {
            enabled: true,
            retention_days: days,
            dir: PathBuf::from(r"C:\state\failed-runs"),
        }
    }

    fn tmp(tag: &str) -> PathBuf {
        use std::sync::atomic::{AtomicU32, Ordering};
        static N: AtomicU32 = AtomicU32::new(0);
        let p = std::env::temp_dir().join(format!(
            "antspawn-failedlogs-{tag}-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = fs::remove_dir_all(&p);
        p
    }

    fn file(name: &str, text: &str) -> LogFile {
        LogFile {
            name: name.into(),
            bytes: text.as_bytes().to_vec(),
        }
    }

    #[test]
    fn the_default_retention_is_seven_days_and_is_written_once() {
        assert_eq!(DEFAULT_RETENTION_DAYS, 7);
        assert_eq!(MAX_RUNS, 20);
        assert_eq!(MAX_FILES, 8);
        assert_eq!(MAX_FILE_BYTES, 128 * 1024);
        assert_eq!(OPAQUE_RUN, 80);
        const { assert!(DEFAULT_RETENTION_DAYS <= MAX_RETENTION_DAYS) };
    }

    #[test]
    fn a_planted_secret_is_absent_in_every_spelling_the_redactor_claims() {
        let b = PW.as_bytes();
        let spelled = [
            PW.to_string(),
            STANDARD.encode(b),
            STANDARD_NO_PAD.encode(b),
            URL_SAFE_NO_PAD.encode(b),
            hex(b, false),
            hex(b, true),
            percent(b),
        ];
        for s in &spelled {
            let text = format!("before {s} after\nline two {s}\n");
            // control: the planted text does carry the spelling
            assert!(text.contains(s.as_str()), "plant failed for {s}");
            let out = redact(&text, &[PW]);
            assert!(!out.contains(s.as_str()), "{s} survived: {out}");
            assert!(out.contains("before <redacted> after"), "{out}");
        }
    }

    #[test]
    fn the_limits_are_stated_a_split_or_rotated_secret_is_not_found() {
        let (a, b) = PW.split_at(10);
        let split = format!("{a}\n{b}");
        let out = redact(&split, &[PW]);
        assert!(
            out.contains(a) && out.contains(b),
            "a split secret is claimed found: {out}"
        );
        let rot: String = PW.chars().rev().collect();
        assert!(
            redact(&rot, &[PW]).contains(&rot),
            "a reversed secret is claimed found"
        );
    }

    #[test]
    fn a_jit_shaped_token_is_removed_without_being_named() {
        let jit = STANDARD.encode(vec![7u8; 600]);
        let text = format!("config: {jit} end");
        assert!(jit.len() > OPAQUE_RUN);
        let out = redact(&text, &[]);
        assert_eq!(out, "config: <redacted-token> end");
        // control: a run one short of the limit stays; a 64-hex digest stays
        let short = "a".repeat(OPAQUE_RUN - 1);
        assert_eq!(redact(&short, &[]), short);
        let sha = "ab".repeat(32);
        assert_eq!(redact(&sha, &[]), sha);
        let exact = "a".repeat(OPAQUE_RUN);
        assert_eq!(redact(&exact, &[]), "<redacted-token>");
    }

    #[test]
    fn an_empty_secret_removes_nothing() {
        assert_eq!(redact("some text", &[""]), "some text");
    }

    #[test]
    fn retention_zero_and_off_keep_nothing_and_touch_no_sink() {
        let (spy, writes) = spy_sink();
        let files = || vec![file("Runner.log", &format!("pw {PW}"))];
        let mut zero = cfg(0);
        assert_eq!(
            keep(&zero, &spy, 1_000, "antspawn-run-g-0", files(), &[PW]),
            Ok(None)
        );
        zero.retention_days = 7;
        zero.enabled = false;
        assert_eq!(
            keep(&zero, &spy, 1_000, "antspawn-run-g-0", files(), &[PW]),
            Ok(None)
        );
        assert!(writes.lock().unwrap().is_empty(), "a sink was written");
        // control: the same call with the switch on and 7 days does write
        let on = cfg(7);
        let k = keep(&on, &spy, 1_000, "antspawn-run-g-0", files(), &[PW])
            .unwrap()
            .unwrap();
        assert_eq!(k.written, ["Runner.log"]);
        assert_eq!(writes.lock().unwrap().len(), 1);
    }

    #[test]
    fn the_sink_is_only_ever_handed_redacted_bytes() {
        let (spy, writes) = spy_sink();
        let raw = format!("start {PW} {} end", STANDARD.encode(PW));
        keep(
            &cfg(7),
            &spy,
            5_000,
            "antspawn-run-g-1",
            vec![
                file("Runner_1.log", &raw),
                file("Worker_1.log", "nothing here"),
            ],
            &[PW],
        )
        .unwrap();
        let w = writes.lock().unwrap();
        assert_eq!(w.len(), 2);
        for (_, name, bytes) in w.iter() {
            let t = String::from_utf8_lossy(bytes);
            assert!(
                !t.contains(PW) && !t.contains(&STANDARD.encode(PW)),
                "{name}: {t}"
            );
        }
        assert_eq!(
            String::from_utf8_lossy(&w[0].2),
            "start <redacted> <redacted> end"
        );
        assert_eq!(
            w[0].0,
            PathBuf::from(r"C:\state\failed-runs").join("5000-antspawn-run-g-1")
        );
    }

    #[test]
    fn on_disk_no_raw_log_and_no_stray_file_exists() {
        let dir = tmp("disk");
        let k = Keep {
            enabled: true,
            retention_days: 7,
            dir: dir.clone(),
        };
        let raw = format!("secret {PW} tail");
        let out = keep(
            &k,
            &FsSink,
            9_000,
            "antspawn-run-g-2",
            vec![file("a.log", &raw)],
            &[PW],
        )
        .unwrap()
        .unwrap();
        let mut seen = Vec::new();
        fn walk(p: &Path, seen: &mut Vec<PathBuf>) {
            for e in fs::read_dir(p).unwrap().flatten() {
                if e.path().is_dir() {
                    walk(&e.path(), seen);
                } else {
                    seen.push(e.path());
                }
            }
        }
        walk(&dir, &mut seen);
        assert_eq!(
            seen,
            [out.dir.join("a.log")],
            "only the redacted copy exists"
        );
        assert_eq!(
            fs::read_to_string(&seen[0]).unwrap(),
            "secret <redacted> tail"
        );
        for p in &seen {
            assert!(
                !fs::read(p)
                    .unwrap()
                    .windows(PW.len())
                    .any(|w| w == PW.as_bytes())
            );
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_file_over_the_cap_is_dropped_whole_and_the_cap_itself_is_kept() {
        let (spy, writes) = spy_sink();
        let at = LogFile {
            name: "at.log".into(),
            bytes: vec![b'a'; MAX_FILE_BYTES],
        };
        let over = LogFile {
            name: "over.log".into(),
            bytes: vec![b'a'; MAX_FILE_BYTES + 1],
        };
        let k = keep(&cfg(7), &spy, 1, "antspawn-run-g-3", vec![at, over], &[])
            .unwrap()
            .unwrap();
        assert_eq!(k.written, ["at.log"]);
        assert_eq!(k.dropped, ["over.log"]);
        assert_eq!(writes.lock().unwrap().len(), 1);
    }

    #[test]
    fn only_the_first_few_files_are_read_and_names_cannot_escape_the_folder() {
        let (spy, writes) = spy_sink();
        let mut files: Vec<LogFile> = (0..MAX_FILES + 3)
            .map(|i| file(&format!("f{i}.log"), "x"))
            .collect();
        files[0] = file(r"..\..\evil name?.log", "x");
        files[1] = file("f2.log", "dup");
        files[2] = file("....", "x");
        let k = keep(&cfg(7), &spy, 1, "antspawn-run-g-4", files, &[])
            .unwrap()
            .unwrap();
        assert_eq!(k.written.len(), MAX_FILES);
        let names: Vec<&str> = k.written.iter().map(String::as_str).collect();
        assert_eq!(names[0], "evil_name_.log");
        assert_eq!(names[1], "f2.log");
        assert_eq!(names[2], "log");
        for (d, n, _) in writes.lock().unwrap().iter() {
            assert!(!n.contains(['/', '\\']) && !n.starts_with('.'), "{n}");
            assert_eq!(d.parent().unwrap(), Path::new(r"C:\state\failed-runs"));
        }
        // a repeated name gets a prefix instead of overwriting
        let again = vec![file("same.log", "1"), file("same.log", "2")];
        let k2 = keep(&cfg(7), &spy, 2, "antspawn-run-g-4", again, &[])
            .unwrap()
            .unwrap();
        assert_eq!(k2.written, ["same.log", "1-same.log"]);
    }

    #[test]
    fn a_name_that_is_not_one_of_our_vms_is_refused() {
        let (spy, writes) = spy_sink();
        for bad in [
            "",
            "other-vm",
            "antspawn-run/../x",
            "antspawn-run-g-0\\..\\x",
        ] {
            let r = keep(&cfg(7), &spy, 1, bad, vec![file("a.log", "x")], &[]);
            assert!(r.is_err(), "{bad:?} was accepted");
        }
        assert!(writes.lock().unwrap().is_empty());
    }

    #[test]
    fn the_sweep_removes_by_age_by_count_and_only_our_folders() {
        let dir = tmp("sweep");
        let day = SECONDS_PER_DAY;
        let now = 100 * day;
        let mk = |name: &str| {
            let p = dir.join(name);
            fs::create_dir_all(&p).unwrap();
            fs::write(p.join("a.log"), "x").unwrap();
            p
        };
        let old = mk(&format!("{}-antspawn-run-g-1", now - 8 * day));
        let edge = mk(&format!("{}-antspawn-run-g-2", now - 7 * day));
        let fresh = mk(&format!("{}-antspawn-run-g-3", now - day));
        let stranger = mk("notes");
        let odd = mk(&format!("{}-not-ours", now - 30 * day));
        let file_not_dir = dir.join(format!("{}-antspawn-run-g-9", now - 30 * day));
        fs::write(&file_not_dir, "x").unwrap();
        assert_eq!(sweep(&dir, 7, now), Ok(1));
        assert!(!old.exists() && edge.exists() && fresh.exists());
        assert!(stranger.exists() && odd.exists() && file_not_dir.exists());
        // retention 0 removes every one of ours and still only ours
        assert_eq!(sweep(&dir, 0, now), Ok(2));
        assert!(!edge.exists() && !fresh.exists());
        assert!(stranger.exists() && odd.exists() && file_not_dir.exists());
        // a missing folder is nothing to do
        assert_eq!(sweep(&dir.join("absent"), 7, now), Ok(0));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_sweep_keeps_at_most_the_newest_twenty() {
        let dir = tmp("count");
        let now = 50 * SECONDS_PER_DAY;
        for i in 0..MAX_RUNS + 3 {
            fs::create_dir_all(dir.join(format!("{}-antspawn-run-g-{i}", now - 1000 + i as u64)))
                .unwrap();
        }
        assert_eq!(sweep(&dir, 7, now), Ok(3));
        let left = fs::read_dir(&dir).unwrap().count();
        assert_eq!(left, MAX_RUNS);
        assert!(
            !dir.join(format!("{}-antspawn-run-g-0", now - 1000))
                .exists(),
            "the oldest stayed"
        );
        assert!(
            dir.join(format!("{}-antspawn-run-g-22", now - 1000 + 22))
                .exists(),
            "the newest went"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn keep_sweeps_old_copies_before_it_writes() {
        let dir = tmp("keepsweep");
        let now = 100 * SECONDS_PER_DAY;
        let old = dir.join(format!("{}-antspawn-run-g-1", now - 30 * SECONDS_PER_DAY));
        fs::create_dir_all(&old).unwrap();
        let k = Keep {
            enabled: true,
            retention_days: 7,
            dir: dir.clone(),
        };
        keep(
            &k,
            &FsSink,
            now,
            "antspawn-run-g-5",
            vec![file("a.log", "x")],
            &[],
        )
        .unwrap();
        assert!(!old.exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_host_script_output_is_parsed_and_noise_is_ignored() {
        let out = format!(
            "noise line\nFILE Runner_1.log {}\nFILE empty.log \nFILE bad.log !!notbase64!!\n  FILE Worker.log {}  \n",
            STANDARD.encode("hello"),
            STANDARD.encode("a b\nc")
        );
        let v = parse_output(&out);
        assert_eq!(
            v,
            vec![
                LogFile {
                    name: "Runner_1.log".into(),
                    bytes: b"hello".to_vec()
                },
                LogFile {
                    name: "empty.log".into(),
                    bytes: vec![]
                },
                LogFile {
                    name: "Worker.log".into(),
                    bytes: b"a b\nc".to_vec()
                },
            ]
        );
        assert!(parse_output("").is_empty());
    }

    #[test]
    fn the_state_folder_sits_beside_the_password_folder() {
        // `guests` and `failed-runs` are both children of `%LOCALAPPDATA%\antspawn`
        let d = default_dir();
        assert_eq!(
            d.as_deref().and_then(Path::parent),
            crate::adapter::guest_secret::default_dir()
                .as_deref()
                .and_then(Path::parent)
        );
        if let Some(d) = d {
            assert_eq!(d.file_name().and_then(|n| n.to_str()), Some("failed-runs"));
        }
    }

    #[test]
    fn active_needs_both_the_switch_and_a_nonzero_retention() {
        for (on, days, want) in [
            (true, 7, true),
            (true, 1, true),
            (true, 0, false),
            (false, 7, false),
            (false, 0, false),
        ] {
            let k = Keep {
                enabled: on,
                retention_days: days,
                dir: PathBuf::new(),
            };
            assert_eq!(k.active(), want, "{on} {days}");
        }
    }

    #[test]
    fn the_spellings_are_exact_not_merely_present() {
        assert_eq!(hex(&[0xab, 0x01, 0xff], false), "ab01ff");
        assert_eq!(hex(&[0xab, 0x01, 0xff], true), "AB01FF");
        assert_eq!(percent(b"a-._~ /+"), "a-._~%20%2F%2B");
        assert_eq!(percent(b"Zz09"), "Zz09");
    }

    #[test]
    fn a_taken_name_gets_the_next_free_number() {
        let taken = vec!["a.log".to_string(), "1-a.log".to_string()];
        assert_eq!(safe_name("a.log", &taken), "2-a.log");
        assert_eq!(safe_name("b.log", &taken), "b.log");
        let three = vec![
            "a.log".to_string(),
            "1-a.log".to_string(),
            "2-a.log".to_string(),
        ];
        assert_eq!(safe_name("a.log", &three), "3-a.log");
    }

    #[test]
    fn a_folder_time_is_plain_digits_and_a_valid_vm_name() {
        assert_eq!(folder_time("1700-antspawn-run-g-1"), Some(1700));
        for bad in [
            "+5-antspawn-run-g-1",
            "-antspawn-run-g-1",
            "12a-antspawn-run-g-1",
            "1700-not-ours",
            "1700",
        ] {
            assert_eq!(folder_time(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_sweep_of_something_unreadable_is_an_error_and_only_a_missing_folder_is_nothing() {
        let dir = tmp("sweep-file");
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("not-a-folder");
        fs::write(&file, "x").unwrap();
        assert!(sweep(&file, 7, 100 * SECONDS_PER_DAY).is_err());
        assert_eq!(sweep(&dir.join("absent"), 7, 100 * SECONDS_PER_DAY), Ok(0));
    }
}
