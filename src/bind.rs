// SPDX-License-Identifier: MIT OR Apache-2.0
//! `bind` workspace mode (slice W4 of `docs/SESSION-PLAN.md`): an ACL grant on the real project.
//!
//! The sandbox account is given Modify on the project folder for the session's life and the grant is
//! taken away at close. W0 (`docs/MEASUREMENTS.md`, 2026-11-06) measured the two facts this rests on:
//! an explicit grant on the subtree beats the inherited deny on `C:\Projects`, and an explicit deny on
//! a subpath beats the grant, provided the deny uses exact rights (no SYNCHRONIZE, or the path becomes
//! unreadable). So protected paths that exist at open get an exact-rights deny of every write.
//!
//! Safety, in the order it matters:
//! * Denies are applied **before** the grant, so there is never a moment where a protected path is
//!   writable.
//! * A journal entry (launcher-user-owned, outside the project) is written **before** the first ACL
//!   change and removed only after removal is read back, so a launcher that dies mid-session leaves a
//!   record [`reclaim`] can act on. Reclaim is idempotent.
//! * Removal is read back, never trusted from an exit code: [`BindGrant::revoke`] fails, loudly, if the
//!   account is still named on the root or on a denied path.
//! * Two sessions on one root (or one inside the other) are refused while the first owner is alive.
//!
//! Not covered, stated rather than implied: a protected path the account creates after open (it was not
//! there to deny; [`BindGrant::new_protected_paths`] reports it so the harness sees it); everything the
//! account wrote is as trusted as the account, so a host-side run of it (tests, hooks, CI) is an escape.
//! Privileged work is never done here: the launcher's user owns the project and edits its own ACLs.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

use crate::workspace::{Policy, is_reparse};

/// The ACL operations a bind needs. The real one is [`Icacls`]; tests use a recording fake.
pub trait Acl {
    /// Explicit Modify for `who` on `path`, inherited by everything beneath it.
    fn grant_modify(&self, path: &Path, who: &str) -> Result<(), String>;
    /// Explicit deny of every write (exact rights, never SYNCHRONIZE) for `who` on `path`.
    fn deny_writes(&self, path: &Path, who: &str, is_dir: bool) -> Result<(), String>;
    /// [`Acl::deny_writes`] for many paths, stopping at the first failure. The default loops; the real
    /// one batches, because each call costs a process start.
    fn deny_writes_many(&self, paths: &[(&Path, bool)], who: &str) -> Result<(), String> {
        for (p, is_dir) in paths {
            self.deny_writes(p, who, *is_dir)?;
        }
        Ok(())
    }
    /// Deny `who` the Delete right on each of `dirs`, on the folder itself only (not inherited), so
    /// it cannot be renamed or moved away with what it holds.
    fn deny_delete_many(&self, dirs: &[&Path], who: &str) -> Result<(), String>;
    /// Remove `who`'s explicit entries beneath `root`, and take back every file and folder there
    /// that `who` owns: an owner may rewrite an access list whatever the list says. Links are never
    /// followed. A file with more than one name is left alone and named in the error, whether its other
    /// name is inside the tree or outside it (read on the real account, 2026-12-16: an outside file's
    /// explicit entry was still there after close). Not measured: the same case before this rule, and
    /// a name made outside the tree after close. An error names what could not be done: a file whose
    /// list the account cut down to itself cannot be taken back without elevation, only deleted, and
    /// that is left to the project's owner.
    fn scrub(&self, root: &Path, who: &str) -> Result<(), String>;
    /// Remove every explicit entry for `who` on `path` itself.
    fn remove(&self, path: &Path, who: &str) -> Result<(), String>;
    /// Whether `who` is still named in `path`'s access list (read back, not assumed).
    fn mentions(&self, path: &Path, who: &str) -> Result<bool, String>;
}

/// `icacls.exe`, run as the invoking user (the project's owner).
#[derive(Debug, Default, Clone, Copy)]
pub struct Icacls;

fn icacls(args: &[&std::ffi::OsStr]) -> Result<String, String> {
    let out = Command::new("icacls.exe")
        .args(args)
        .output()
        .map_err(|e| format!("cannot run icacls.exe: {e}"))?;
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    if out.status.success() {
        Ok(text)
    } else {
        Err(format!(
            "icacls failed ({}): {} {}",
            out.status,
            text.trim(),
            String::from_utf8_lossy(&out.stderr).trim()
        ))
    }
}

impl Acl for Icacls {
    fn grant_modify(&self, path: &Path, who: &str) -> Result<(), String> {
        let rule = format!("{who}:(OI)(CI)M");
        icacls(&[path.as_os_str(), "/grant".as_ref(), rule.as_ref()]).map(drop)
    }

    fn deny_writes(&self, path: &Path, who: &str, is_dir: bool) -> Result<(), String> {
        deny_script_run(&[Rule::writes(path, is_dir)], who)
    }

    /// One powershell per chunk of paths, not per path (measured 2026-11-19: ~0.7 s each).
    fn deny_writes_many(&self, paths: &[(&Path, bool)], who: &str) -> Result<(), String> {
        // A command line tops out near 32k characters; 50 paths stays far below it.
        let rules: Vec<Rule> = paths.iter().map(|(p, d)| Rule::writes(p, *d)).collect();
        for chunk in rules.chunks(50) {
            deny_script_run(chunk, who)?;
        }
        Ok(())
    }

    fn deny_delete_many(&self, dirs: &[&Path], who: &str) -> Result<(), String> {
        let rules: Vec<Rule> = dirs.iter().map(|p| Rule::pin(p)).collect();
        for chunk in rules.chunks(50) {
            deny_script_run(chunk, who)?;
        }
        Ok(())
    }

    fn scrub(&self, root: &Path, who: &str) -> Result<(), String> {
        // A file with more than one name may be the same file as one outside the tree: its list is
        // shared, so it is left alone and named instead.
        let shared = multi_linked(root);
        let skip: Vec<String> = shared
            .iter()
            .map(|p| format!("'{}'", ps_quote(&p.to_string_lossy())))
            .collect();
        let script = format!(
            "$w='{}'; $root='{}'; $skip=@({}); {SCRUB}",
            ps_quote(who),
            ps_quote(&root.to_string_lossy()),
            skip.join(",")
        );
        powershell(&script).map_err(|e| {
            format!(
                "could not clear `{who}` from the tree; it may still reach these, delete them: {e}"
            )
        })
    }

    fn remove(&self, path: &Path, who: &str) -> Result<(), String> {
        // Never `/T`: icacls follows junctions, and the account can make them.
        for kind in ["/remove:g", "/remove:d"] {
            icacls(&[path.as_os_str(), kind.as_ref(), who.as_ref()])?;
        }
        Ok(())
    }

    fn mentions(&self, path: &Path, who: &str) -> Result<bool, String> {
        Ok(names_explicitly(&icacls(&[path.as_os_str()])?, who))
    }
}

/// One deny entry to add: which path, which exact rights, and whether children inherit it.
struct Rule<'a> {
    path: &'a Path,
    is_dir: bool,
    rights: &'static str,
    inherit: bool,
}

impl<'a> Rule<'a> {
    /// Every write, on a protected path and everything under it. These are what W0 measured.
    fn writes(path: &'a Path, is_dir: bool) -> Self {
        Rule {
            path,
            is_dir,
            rights: "WriteData,AppendData,WriteExtendedAttributes,WriteAttributes,Delete,DeleteSubdirectoriesAndFiles",
            inherit: is_dir,
        }
    }

    /// Delete only, on a folder that holds a protected path: renaming it needs that right.
    fn pin(path: &'a Path) -> Self {
        Rule {
            path,
            is_dir: true,
            rights: "Delete",
            inherit: false,
        }
    }
}

/// Add the exact-rights deny for every rule in ONE powershell, stopping at the first failure.
fn deny_script_run(rules: &[Rule], who: &str) -> Result<(), String> {
    {
        // `icacls /deny` with these rights' names still
        // stored SYNCHRONIZE in the ACE (measured 2026-11-17, ROADMAP row 29: the account could not
        // list `.git`, so `git status` failed), so the rule goes in through `Set-Acl`, which stores
        // exactly the rights named.
        // .NET calls, not the `Get-Acl`/`Set-Acl` cmdlets: on the GitHub Windows runner the inherited
        // PSModulePath made Windows PowerShell fail to load Microsoft.PowerShell.Security (CI run
        // 44429020557), and the variable is cleared below as well.
        let mut script = format!("$ErrorActionPreference='Stop'; $w='{}'; ", ps_quote(who));
        for Rule {
            path,
            is_dir,
            rights,
            inherit,
        } in rules
        {
            let kind = if *is_dir { "Directory" } else { "File" };
            let flags = if *inherit {
                "ContainerInherit,ObjectInherit"
            } else {
                "None"
            };
            script.push_str(&format!(
                "$p='{}'; $acl=[System.IO.{kind}]::GetAccessControl($p); \
                 $r=New-Object System.Security.AccessControl.FileSystemAccessRule($w,'{rights}','{flags}','None','Deny'); \
                 $acl.AddAccessRule($r); [System.IO.{kind}]::SetAccessControl($p,$acl); ",
                ps_quote(&path.to_string_lossy())
            ));
        }
        powershell(&script).map_err(|e| format!("exact-rights deny failed {e}"))
    }
}

/// PowerShell closes a single-quoted literal on any of these five, not only the ASCII one; each is
/// held inside the literal by doubling it.
fn ps_quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if matches!(c, '\'' | '\u{2018}' | '\u{2019}' | '\u{201a}' | '\u{201b}') {
            out.push(c);
        }
        out.push(c);
    }
    out
}

fn powershell(script: &str) -> Result<(), String> {
    let out = Command::new("powershell.exe")
        .env_remove("PSModulePath")
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .output()
        .map_err(|e| format!("cannot run powershell.exe: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(format!(
            "({}): {}",
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        ))
    }
}

/// Body of [`Icacls::scrub`], with `$w` (account) and `$root` already set. A folder is taken back
/// before it is listed. A link is never followed: a bind refuses links at open, so any present was
/// made during the session and only the link itself changes owner.
const SCRUB: &str = "$ErrorActionPreference='Continue'; \
    try { $sid=(New-Object System.Security.Principal.NTAccount($w)).Translate([System.Security.Principal.SecurityIdentifier]) } \
    catch { [Console]::Error.Write('no such account'); exit 1 }; \
    $st=[System.Security.Principal.SecurityIdentifier]; \
    $me=[System.Security.Principal.WindowsIdentity]::GetCurrent(); \
    $bad=New-Object System.Collections.Generic.List[string]; \
    $todo=New-Object System.Collections.Generic.Stack[string]; $todo.Push($root); \
    while ($todo.Count) { $p=$todo.Pop(); try { \
    $attr=[System.IO.File]::GetAttributes($p); \
    if ($attr -band [System.IO.FileAttributes]::ReparsePoint) { \
    $null = icacls.exe $p /setowner $me.Name /L /Q; if ($LASTEXITCODE) { $bad.Add($p) }; continue }; \
    if ($skip -contains $p) { $bad.Add($p + ' (more than one name, or its link count cannot be read)'); continue }; \
    $dir=[bool]($attr -band [System.IO.FileAttributes]::Directory); \
    $k=if ($dir) { [System.IO.Directory] } else { [System.IO.File] }; \
    $t=if ($dir) { 'System.Security.AccessControl.DirectorySecurity' } else { 'System.Security.AccessControl.FileSecurity' }; \
    $owned=$k::GetAccessControl($p,'Owner').GetOwner($st) -eq $sid; \
    if ($owned) { $o=New-Object $t; $o.SetOwner($me.User); $k::SetAccessControl($p,$o) }; \
    $d=$k::GetAccessControl($p,'Access'); \
    $mine=@($d.GetAccessRules($true,$false,$st) | Where-Object { $owned -or $_.IdentityReference -eq $sid }); \
    if ($owned -or $mine.Count) { \
    if ($owned) { $d.SetAccessRuleProtection($false,$false) }; \
    foreach ($r in $mine) { $d.RemoveAccessRuleSpecific($r) }; \
    $k::SetAccessControl($p,$d) }; \
    if ($dir) { foreach ($c in [System.IO.Directory]::GetFileSystemEntries($p)) { $todo.Push($c) } } \
    } catch { $bad.Add($p) } }; \
    if ($bad.Count) { [Console]::Error.Write(($bad | Select-Object -First 20) -join '; '); exit 1 }";

/// Files under `root` that have more than one name, or whose link count cannot be read. Links are not
/// followed. Such a file may be the same file as one outside the tree, so the scrub does not touch it.
#[cfg(windows)]
fn multi_linked(root: &Path) -> Vec<PathBuf> {
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ,
        FILE_SHARE_WRITE, GetFileInformationByHandle,
    };
    let mut found = Vec::new();
    let mut todo = vec![root.to_path_buf()];
    while let Some(dir) = todo.pop() {
        let Ok(rd) = fs::read_dir(&dir) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            let Ok(md) = fs::symlink_metadata(&p) else {
                found.push(p);
                continue;
            };
            if is_reparse(&md) {
                continue;
            }
            if md.is_dir() {
                todo.push(p);
                continue;
            }
            let f = fs::OpenOptions::new()
                .access_mode(FILE_READ_ATTRIBUTES)
                .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
                .open(&p);
            let links = f.ok().and_then(|f| {
                // SAFETY: a zeroed plain-data struct, filled by the call on a handle `f` keeps open.
                let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
                let ok = unsafe { GetFileInformationByHandle(f.as_raw_handle(), &mut info) };
                (ok != 0).then_some(info.nNumberOfLinks)
            });
            if links != Some(1) {
                found.push(p);
            }
        }
    }
    found
}

#[cfg(not(windows))]
fn multi_linked(_root: &Path) -> Vec<PathBuf> {
    Vec::new()
}

/// Whether `icacls` output has an EXPLICIT entry for `who`. An inherited one (`(I)`) belongs to a
/// parent and is not ours to remove: under `C:\Projects` the account has an inherited deny, and
/// counting it made every close of a bind there fail its read-back (measured 2026-11-19).
fn names_explicitly(text: &str, who: &str) -> bool {
    let who = who.to_ascii_lowercase();
    text.lines().any(|l| {
        let l = l.to_ascii_lowercase();
        // `<path> DOMAIN\who:(M)` on the first line, `    DOMAIN\who:(M)` after it.
        let named =
            l.contains(&format!("\\{who}:")) || l.trim_start().starts_with(&format!("{who}:"));
        named && !l.contains(":(i)")
    })
}

/// A principal name that is safe to put in an `icacls` rule.
pub fn valid_principal(who: &str) -> bool {
    !who.is_empty()
        && who.len() <= 64
        && who
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '$'))
}

/// What the launcher keeps about a live bind so a later launcher can undo it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    pub root: PathBuf,
    pub who: String,
    pub denied: Vec<PathBuf>,
    /// Folders between `root` and a denied path, each denied Delete so it cannot be moved aside.
    #[serde(default)]
    pub pinned: Vec<PathBuf>,
    /// The launcher process that owns the bind.
    pub pid: u32,
}

/// The directory of [`Entry`] files. It belongs to the launcher's user, never the account.
#[derive(Debug, Clone)]
pub struct Journal {
    dir: PathBuf,
}

static IDS: AtomicU64 = AtomicU64::new(0);

impl Journal {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Journal { dir: dir.into() }
    }

    /// `%LOCALAPPDATA%\antspawn\grants`.
    pub fn default_dir() -> Result<Self, String> {
        let base = std::env::var_os("LOCALAPPDATA")
            .ok_or("LOCALAPPDATA is not set; cannot place the grant journal")?;
        Ok(Journal::new(
            PathBuf::from(base).join("antspawn").join("grants"),
        ))
    }

    fn write(&self, e: &Entry) -> Result<PathBuf, String> {
        fs::create_dir_all(&self.dir).map_err(|x| format!("{}: {x}", self.dir.display()))?;
        let name = format!(
            "{}-{}-{}.toml",
            e.pid,
            IDS.fetch_add(1, Ordering::Relaxed),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        );
        let path = self.dir.join(name);
        let text = toml::to_string(e).map_err(|x| x.to_string())?;
        fs::write(&path, text).map_err(|x| format!("{}: {x}", path.display()))?;
        Ok(path)
    }

    /// Every entry on file; an unreadable one is returned as an error beside its path, never skipped.
    pub fn entries(&self) -> Vec<(PathBuf, Result<Entry, String>)> {
        let Ok(rd) = fs::read_dir(&self.dir) else {
            return Vec::new();
        };
        let mut v: Vec<_> = rd
            .filter_map(Result::ok)
            .map(|d| d.path())
            .filter(|p| p.extension().is_some_and(|x| x == "toml"))
            .map(|p| {
                let e = fs::read_to_string(&p)
                    .map_err(|x| x.to_string())
                    .and_then(|t| toml::from_str::<Entry>(&t).map_err(|x| x.to_string()));
                (p, e)
            })
            .collect();
        v.sort_by(|a, b| a.0.cmp(&b.0));
        v
    }
}

fn norm(p: &Path) -> String {
    p.to_string_lossy()
        .replace('\\', "/")
        .trim_end_matches('/')
        .to_ascii_lowercase()
}

fn overlaps(a: &Path, b: &Path) -> bool {
    let (a, b) = (norm(a), norm(b));
    a == b || a.starts_with(&format!("{b}/")) || b.starts_with(&format!("{a}/"))
}

/// Remove what `e` granted and read it back.
fn undo(e: &Entry, acl: &dyn Acl) -> Result<(), String> {
    // A path the project no longer has holds no entry to remove; the root must still exist.
    let mut paths: Vec<&Path> = vec![e.root.as_path()];
    paths.extend(e.denied.iter().chain(&e.pinned).map(PathBuf::as_path));
    let mut problems = Vec::new();
    if e.root.exists()
        && let Err(x) = acl.scrub(&e.root, &e.who)
    {
        problems.push(x);
    }
    for p in &paths {
        if p.exists()
            && let Err(x) = acl.remove(p, &e.who)
        {
            problems.push(x);
        }
    }
    for p in &paths {
        if p.exists() {
            match acl.mentions(p, &e.who) {
                Ok(false) => {}
                Ok(true) => problems.push(format!(
                    "`{}` still names `{}` after removal",
                    p.display(),
                    e.who
                )),
                Err(x) => problems.push(format!("cannot read back `{}`: {x}", p.display())),
            }
        }
    }
    if problems.is_empty() {
        Ok(())
    } else {
        Err(problems.join("; "))
    }
}

/// Undo the binds whose owner is gone. `alive` says whether a launcher pid still runs. One result per
/// entry acted on; an entry whose removal could not be proven stays on file for the next attempt.
pub fn reclaim(
    journal: &Journal,
    acl: &dyn Acl,
    alive: &dyn Fn(u32) -> bool,
) -> Vec<(PathBuf, Result<(), String>)> {
    let mut done = Vec::new();
    for (path, e) in journal.entries() {
        match e {
            Err(x) => done.push((path, Err(format!("unreadable journal entry: {x}")))),
            Ok(e) if alive(e.pid) => {
                let _ = e;
            }
            Ok(e) => {
                let r = undo(&e, acl);
                if r.is_ok() {
                    let _ = fs::remove_file(&path);
                }
                done.push((path, r));
            }
        }
    }
    done
}

/// Whether a process with this pid exists (`tasklist`; a failure to ask counts as alive, the safe
/// answer: a live owner's grant is never reclaimed from under it).
pub fn pid_alive(pid: u32) -> bool {
    let Ok(out) = Command::new("tasklist.exe")
        .args(["/FI", &format!("PID eq {pid}"), "/NH", "/FO", "CSV"])
        .output()
    else {
        return true;
    };
    if !out.status.success() {
        return true;
    }
    String::from_utf8_lossy(&out.stdout).contains(&format!("\"{pid}\""))
}

/// A live bind. Dropping it revokes (best effort); call [`BindGrant::revoke`] to learn whether the
/// removal was proven.
pub struct BindGrant {
    entry: Entry,
    journal_file: PathBuf,
    acl: Box<dyn Acl>,
    at_open: BTreeSet<String>,
    policy: Policy,
    done: bool,
}

impl BindGrant {
    /// Deny the protected paths that exist and pin the folders above them, then grant Modify on `root`.
    pub fn open(
        root: &Path,
        who: &str,
        policy: &Policy,
        journal: &Journal,
        acl: Box<dyn Acl>,
        alive: &dyn Fn(u32) -> bool,
    ) -> Result<BindGrant, String> {
        if !valid_principal(who) {
            return Err(format!("`{who}` is not a plain account name"));
        }
        let md = fs::symlink_metadata(root).map_err(|e| format!("{}: {e}", root.display()))?;
        if !md.is_dir() || is_reparse(&md) {
            return Err(format!(
                "{}: a bind root must be a real directory, not a link",
                root.display()
            ));
        }
        if root.parent().is_none() {
            return Err("a bind root must not be a drive root".into());
        }
        // Another live bind on an overlapping tree is refused; a dead owner's is reclaimed first.
        for (p, e) in journal.entries() {
            match e {
                Ok(e) if overlaps(&e.root, root) && alive(e.pid) => {
                    return Err(format!(
                        "`{}` is already bound by launcher pid {} ({}); two sessions on one root are refused",
                        e.root.display(),
                        e.pid,
                        p.display()
                    ));
                }
                Ok(e) if overlaps(&e.root, root) => {
                    undo(&e, acl.as_ref()).map_err(|x| {
                        format!("a dead launcher's bind on this root could not be removed: {x}")
                    })?;
                    let _ = fs::remove_file(&p);
                }
                _ => {}
            }
        }
        let mut denied = Vec::new();
        find_protected(root, "", policy, &mut denied)?;
        let at_open: BTreeSet<String> = denied
            .iter()
            .filter_map(|p| p.strip_prefix(root).ok())
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .collect();
        let pinned = folders_above(root, &denied);
        let entry = Entry {
            root: root.to_path_buf(),
            who: who.to_owned(),
            pinned,
            denied,
            pid: std::process::id(),
        };
        // Journal first: from here a crash leaves something to reclaim.
        let journal_file = journal.write(&entry)?;
        let mut g = BindGrant {
            entry,
            journal_file,
            acl,
            at_open,
            policy: policy.clone(),
            done: false,
        };
        if let Err(e) = g.apply() {
            let undone = g.revoke_inner();
            return Err(match undone {
                Ok(()) => e,
                Err(u) => format!("{e}; and the partial grant could not be removed: {u}"),
            });
        }
        Ok(g)
    }

    fn apply(&mut self) -> Result<(), String> {
        let denied: Vec<(&Path, bool)> = self
            .entry
            .denied
            .iter()
            .map(|p| (p.as_path(), p.is_dir()))
            .collect();
        self.acl.deny_writes_many(&denied, &self.entry.who)?;
        // The root is pinned too, so it cannot be renamed or moved away whatever its parent's list says.
        let mut pinned: Vec<&Path> = vec![self.entry.root.as_path()];
        pinned.extend(self.entry.pinned.iter().map(PathBuf::as_path));
        self.acl.deny_delete_many(&pinned, &self.entry.who)?;
        self.acl.grant_modify(&self.entry.root, &self.entry.who)
    }

    pub fn root(&self) -> &Path {
        &self.entry.root
    }

    /// Protected paths that exist now and did not at open: the account made them, so nothing denies
    /// it writing there. The harness should treat them as untrusted.
    pub fn new_protected_paths(&self) -> Result<Vec<String>, String> {
        let mut now = Vec::new();
        find_protected(&self.entry.root, "", &self.policy, &mut now)?;
        Ok(now
            .iter()
            .filter_map(|p| p.strip_prefix(&self.entry.root).ok())
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .filter(|p| !self.at_open.contains(p))
            .collect())
    }

    /// Take the grant away and prove it: an error if the account is still on the root or a denied path.
    pub fn revoke(mut self) -> Result<(), String> {
        self.revoke_inner()
    }

    fn revoke_inner(&mut self) -> Result<(), String> {
        if self.done {
            return Ok(());
        }
        let r = undo(&self.entry, self.acl.as_ref());
        if r.is_ok() {
            self.done = true;
            let _ = fs::remove_file(&self.journal_file);
        }
        r
    }
}

impl Drop for BindGrant {
    fn drop(&mut self) {
        // On failure the journal entry stays, so `reclaim` retries.
        let _ = self.revoke_inner();
    }
}

/// Every folder strictly between `root` and one of `paths`, each once. Windows lets a folder be
/// renamed whatever its children's access lists say, so a deny on `pkg/CLAUDE.md` alone would let the
/// account move `pkg` aside and write its own `pkg/CLAUDE.md`.
fn folders_above(root: &Path, paths: &[PathBuf]) -> Vec<PathBuf> {
    let above: BTreeSet<PathBuf> = paths
        .iter()
        .flat_map(|p| {
            p.ancestors()
                .skip(1)
                .take_while(|a| *a != root && a.starts_with(root))
        })
        .map(Path::to_path_buf)
        .collect();
    above.into_iter().collect()
}

/// Protected paths under `root` (files and directories), not descending into one. A link anywhere is
/// an error: a deny on a link would not protect what it points to.
fn find_protected(
    root: &Path,
    rel: &str,
    policy: &Policy,
    out: &mut Vec<PathBuf>,
) -> Result<(), String> {
    let dir = if rel.is_empty() {
        root.to_path_buf()
    } else {
        root.join(rel)
    };
    let rd = fs::read_dir(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut names: Vec<String> = rd
        .map(|e| e.map(|e| e.file_name().to_string_lossy().into_owned()))
        .collect::<Result<_, _>>()
        .map_err(|e| format!("{}: {e}", dir.display()))?;
    names.sort();
    for name in names {
        let child = if rel.is_empty() {
            name.clone()
        } else {
            format!("{rel}/{name}")
        };
        let abs = dir.join(&name);
        let md = fs::symlink_metadata(&abs).map_err(|e| format!("{}: {e}", abs.display()))?;
        if is_reparse(&md) {
            return Err(format!(
                "`{child}` is a symlink or reparse point; a bind cannot protect what it points to"
            ));
        }
        if policy.is_protected(&child) {
            out.push(abs);
        } else if md.is_dir() {
            find_protected(root, &child, policy, out)?;
        }
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    #[derive(Default, Clone)]
    pub(crate) struct Fake {
        pub(crate) log: Rc<RefCell<Vec<String>>>,
        /// Paths that still "mention" the account after removal (a removal that did not take).
        pub(crate) sticky: Rc<RefCell<BTreeSet<String>>>,
        pub(crate) state: Rc<RefCell<BTreeSet<String>>>,
        pub(crate) fail_grant: bool,
        pub(crate) fail_scrub: bool,
    }

    impl Acl for Fake {
        fn grant_modify(&self, p: &Path, _: &str) -> Result<(), String> {
            if self.fail_grant {
                return Err("grant refused".into());
            }
            self.log.borrow_mut().push(format!("grant {}", p.display()));
            self.state.borrow_mut().insert(norm(p));
            Ok(())
        }
        fn deny_writes(&self, p: &Path, _: &str, _: bool) -> Result<(), String> {
            self.log.borrow_mut().push(format!("deny {}", p.display()));
            self.state.borrow_mut().insert(norm(p));
            Ok(())
        }
        fn deny_delete_many(&self, dirs: &[&Path], _: &str) -> Result<(), String> {
            for p in dirs {
                self.log.borrow_mut().push(format!("pin {}", p.display()));
                self.state.borrow_mut().insert(norm(p));
            }
            Ok(())
        }
        fn scrub(&self, p: &Path, _: &str) -> Result<(), String> {
            if self.fail_scrub {
                return Err("still owns a file".into());
            }
            self.log.borrow_mut().push(format!("scrub {}", p.display()));
            Ok(())
        }
        fn remove(&self, p: &Path, _: &str) -> Result<(), String> {
            self.log
                .borrow_mut()
                .push(format!("remove {}", p.display()));
            if !self.sticky.borrow().contains(&norm(p)) {
                self.state.borrow_mut().remove(&norm(p));
            }
            Ok(())
        }
        fn mentions(&self, p: &Path, _: &str) -> Result<bool, String> {
            Ok(self.state.borrow().contains(&norm(p)))
        }
    }

    fn dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("antspawn-bind-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn project(tag: &str) -> (PathBuf, Journal) {
        let root = dir(&format!("{tag}-root"));
        fs::create_dir_all(root.join("src")).unwrap();
        fs::create_dir_all(root.join(".git")).unwrap();
        fs::create_dir_all(root.join("sub/.github")).unwrap();
        fs::write(root.join("CLAUDE.md"), "x").unwrap();
        fs::write(root.join("src/a.rs"), "x").unwrap();
        (root, Journal::new(dir(&format!("{tag}-journal"))))
    }

    fn open(root: &Path, j: &Journal, f: &Fake) -> Result<BindGrant, String> {
        BindGrant::open(
            root,
            "antspawn-run",
            &Policy::default(),
            j,
            Box::new(f.clone()),
            &|_| true,
        )
    }

    #[test]
    fn denies_come_before_the_grant_and_cover_every_protected_path() {
        let (root, j) = project("order");
        let f = Fake::default();
        let g = open(&root, &j, &f).unwrap();
        let log = f.log.borrow().clone();
        let last = log.last().unwrap();
        assert!(last.starts_with("grant "), "{log:?}");
        let denied: Vec<_> = log.iter().filter(|l| l.starts_with("deny ")).collect();
        assert_eq!(denied.len(), 3, "{log:?}"); // .git, sub/.github, CLAUDE.md
        assert!(log.iter().position(|l| l.starts_with("deny ")).unwrap() < log.len() - 1);
        assert!(
            !log.iter().any(|l| l.contains("src")),
            "src is not protected"
        );
        assert_eq!(j.entries().len(), 1, "the journal is written");
        g.revoke().unwrap();
        assert!(j.entries().is_empty(), "revoke clears the journal");
    }

    #[test]
    fn folders_holding_a_protected_path_are_pinned_before_the_grant_and_released_after() {
        let (root, j) = project("pin");
        fs::create_dir_all(root.join("a/b")).unwrap();
        fs::write(root.join("a/b/CLAUDE.md"), "x").unwrap();
        let f = Fake::default();
        let g = open(&root, &j, &f).unwrap();
        let pinned = j.entries().remove(0).1.unwrap().pinned;
        // `sub` holds `sub/.github`; `a` and `a/b` hold the nested file. `src` does not.
        assert_eq!(
            pinned,
            [root.join("a"), root.join("a").join("b"), root.join("sub")]
        );
        let log = f.log.borrow().clone();
        assert!(log.last().unwrap().starts_with("grant "), "{log:?}");
        // Those three, and the root itself, which is pinned first.
        let pins: Vec<_> = log.iter().filter(|l| l.starts_with("pin ")).collect();
        assert_eq!(pins.len(), 4, "{log:?}");
        assert_eq!(*pins[0], format!("pin {}", root.display()), "{log:?}");
        g.revoke().unwrap();
        assert!(f.state.borrow().is_empty(), "{:?}", f.state.borrow());
    }

    #[test]
    fn files_with_more_than_one_name_are_found_and_single_ones_are_not() {
        let (root, _j) = project("links");
        let outside = dir("links-out");
        fs::write(outside.join("o.txt"), "x").unwrap();
        fs::hard_link(outside.join("o.txt"), root.join("second-name.txt")).unwrap();
        let found = multi_linked(&root);
        if cfg!(windows) {
            assert_eq!(found, [root.join("second-name.txt")], "{found:?}");
        }
        // Control: the plain files of the project are not named.
        assert!(!found.contains(&root.join("src").join("a.rs")));
    }

    #[test]
    fn read_back_counts_explicit_entries_and_ignores_inherited_ones() {
        let explicit = "C:\\p H\\antspawn-run:(OI)(CI)(M)\n   BUILTIN\\Administrators:(I)(F)\n";
        assert!(names_explicitly(explicit, "antspawn-run"));
        let first_line = "C:\\p\\a TUF\\antspawn-run:(N)\n   X\\cires:(I)(F)\n";
        assert!(
            names_explicitly(first_line, "antspawn-run"),
            "explicit deny on line 1"
        );
        // Control: a parent's deny, inherited, is not something a removal could take away.
        let inherited = "C:\\p\\a TUF\\antspawn-run:(I)(OI)(CI)(N)\n   X\\cires:(I)(F)\n";
        assert!(!names_explicitly(inherited, "antspawn-run"));
        assert!(!names_explicitly("C:\\p X\\cires:(F)\n", "antspawn-run"));
    }

    #[test]
    fn revoke_is_read_back_and_a_removal_that_did_not_take_is_an_error_that_keeps_the_journal() {
        let (root, j) = project("sticky");
        let f = Fake::default();
        let g = open(&root, &j, &f).unwrap();
        f.sticky.borrow_mut().insert(norm(&root));
        let e = g.revoke().unwrap_err();
        assert!(e.contains("still names"), "{e}");
        assert_eq!(
            j.entries().len(),
            1,
            "an unproven removal stays reclaimable"
        );
    }

    #[test]
    fn revoke_scrubs_the_tree_and_a_failure_keeps_the_journal() {
        let (root, j) = project("scrub");
        let f = Fake::default();
        open(&root, &j, &f).unwrap().revoke().unwrap();
        let want = format!("scrub {}", root.display());
        assert!(f.log.borrow().contains(&want), "{:?}", f.log.borrow());
        let f = Fake {
            fail_scrub: true,
            ..Fake::default()
        };
        let e = open(&root, &j, &f).unwrap().revoke().unwrap_err();
        assert!(e.contains("still owns"), "{e}");
        assert_eq!(j.entries().len(), 1, "stays reclaimable");
        assert!(f.state.borrow().is_empty(), "the grant is still removed");
    }

    /// A link made in a bound tree must not turn the removal on anything outside it, and a link to
    /// its own tree must not make it walk forever. Real `icacls` and PowerShell; the built-in
    /// Guests group stands in for the account.
    #[cfg(windows)]
    #[test]
    fn removal_does_not_follow_a_junction_out_of_the_tree_or_round_it() {
        let root = dir("follow-root");
        let out = dir("follow-out");
        fs::write(out.join("CLAUDE.md"), "x").unwrap();
        fs::create_dir_all(root.join("d")).unwrap();
        fs::write(root.join("d/a"), "x").unwrap();
        let deny = |p: &Path| icacls(&[p.as_os_str(), "/deny".as_ref(), "Guests:(W)".as_ref()]);
        deny(&out.join("CLAUDE.md")).unwrap();
        deny(&root.join("d/a")).unwrap();
        for (link, to) in [
            (root.join("out"), &out),
            (root.join("d").join("loop"), &root),
        ] {
            let made = Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(&link)
                .arg(to)
                .output()
                .unwrap();
            assert!(made.status.success(), "control: the junction is made");
        }
        let t0 = std::time::Instant::now();
        Icacls.scrub(&root, "Guests").unwrap();
        Icacls.remove(&root, "Guests").unwrap();
        let took = t0.elapsed();
        let outside = Icacls.mentions(&out.join("CLAUDE.md"), "Guests").unwrap();
        let inside = Icacls.mentions(&root.join("d/a"), "Guests").unwrap();
        let _ = fs::remove_dir(root.join("out"));
        let _ = fs::remove_dir(root.join("d").join("loop"));
        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&out);
        assert!(!inside, "control: the entry inside the tree is removed");
        assert!(
            outside,
            "an entry outside the tree was removed through a link"
        );
        assert!(took.as_secs() < 60, "took {took:?}");
    }

    #[test]
    fn a_failed_grant_is_undone_and_leaves_no_journal() {
        let (root, j) = project("failgrant");
        let f = Fake {
            fail_grant: true,
            ..Fake::default()
        };
        let e = open(&root, &j, &f).err().unwrap();
        assert_eq!(e, "grant refused");
        assert!(f.state.borrow().is_empty(), "the denies were removed again");
        assert!(j.entries().is_empty());
    }

    #[test]
    fn a_crashed_launchers_grant_is_reclaimed_and_a_live_ones_is_not() {
        let (root, j) = project("crash");
        let f = Fake::default();
        let g = open(&root, &j, &f).unwrap();
        std::mem::forget(g); // the launcher dies: no Drop, no revoke
        assert!(!f.state.borrow().is_empty());
        // Control: while the owner lives, reclaim leaves it alone.
        let r = reclaim(&j, &f, &|_| true);
        assert!(r.is_empty());
        assert!(!f.state.borrow().is_empty());
        // Owner gone:
        let r = reclaim(&j, &f, &|_| false);
        assert_eq!(r.len(), 1);
        assert!(r[0].1.is_ok());
        assert!(f.state.borrow().is_empty(), "nothing names the account");
        assert!(j.entries().is_empty());
    }

    #[test]
    fn two_sessions_on_one_root_or_nested_roots_are_refused_while_the_owner_lives() {
        let (root, j) = project("two");
        let f = Fake::default();
        let _g = open(&root, &j, &f).unwrap();
        let e = open(&root, &j, &f).err().unwrap();
        assert!(e.contains("already bound"), "{e}");
        let e = open(&root.join("src"), &j, &f).err().unwrap();
        assert!(e.contains("already bound"), "{e}");
        // A sibling is a different root and is fine.
        let other = dir("two-other");
        assert!(open(&other, &j, &f).is_ok());
    }

    #[test]
    fn a_dead_owners_bind_on_the_same_root_is_reclaimed_by_the_next_open() {
        let (root, j) = project("dead");
        let f = Fake::default();
        std::mem::forget(open(&root, &j, &f).unwrap());
        let g = BindGrant::open(
            &root,
            "antspawn-run",
            &Policy::default(),
            &j,
            Box::new(f.clone()),
            &|_| false,
        )
        .unwrap();
        assert_eq!(
            j.entries().len(),
            1,
            "the old entry is gone, the new one is on file"
        );
        g.revoke().unwrap();
        assert!(f.state.borrow().is_empty());
    }

    #[test]
    fn a_protected_path_made_after_open_is_reported() {
        let (root, j) = project("late");
        let f = Fake::default();
        let g = open(&root, &j, &f).unwrap();
        assert!(g.new_protected_paths().unwrap().is_empty());
        fs::create_dir_all(root.join("src/.claude")).unwrap();
        assert_eq!(g.new_protected_paths().unwrap(), ["src/.claude"]);
    }

    #[test]
    fn odd_principals_and_roots_are_refused() {
        let (root, j) = project("odd");
        let f = Fake::default();
        for who in ["", "a:b", "a b", "x\"y", "a(OI)", "dom\\u"] {
            let e = BindGrant::open(
                &root,
                who,
                &Policy::default(),
                &j,
                Box::new(f.clone()),
                &|_| true,
            );
            assert!(e.is_err(), "`{who}` must be refused");
        }
        assert!(open(&root.join("missing"), &j, &f).is_err());
        assert!(
            open(&root.join("CLAUDE.md"), &j, &f).is_err(),
            "a file is not a root"
        );
        assert!(f.log.borrow().is_empty(), "nothing was touched");
    }

    #[test]
    fn a_link_in_the_project_is_refused_before_any_acl_change() {
        let (root, j) = project("link");
        let out = dir("link-out");
        #[cfg(windows)]
        let made = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(root.join("j"))
            .arg(&out)
            .output()
            .is_ok_and(|o| o.status.success());
        #[cfg(not(windows))]
        let made = std::os::unix::fs::symlink(&out, root.join("j")).is_ok();
        assert!(made, "the control needs a junction or symlink");
        let f = Fake::default();
        let e = open(&root, &j, &f).err().unwrap();
        assert!(e.contains("reparse"), "{e}");
        assert!(f.log.borrow().is_empty());
    }

    /// PowerShell ends a single-quoted literal at U+2018, U+2019, U+201A and U+201B as well as at
    /// `'`, and all four are legal in a file name. A path must stay data: the deny lands on that very
    /// path and nothing named in it runs.
    #[cfg(windows)]
    #[test]
    fn a_path_with_any_powershell_quote_character_stays_data() {
        let quotes = ['\'', '\u{2018}', '\u{2019}', '\u{201a}', '\u{201b}'];
        for (i, c) in quotes.into_iter().enumerate() {
            let tag = format!("antspawn-quote-{}-{i}", std::process::id());
            let marker = std::env::current_dir()
                .unwrap()
                .join(format!("{tag}.marker"));
            let _ = fs::remove_file(&marker);
            let root = dir(&format!("quote-{i}"));
            let odd = root.join(format!("a{c};Set-Content {tag}.marker 1;{c}b"));
            fs::create_dir_all(&odd).unwrap();
            let r = Icacls.deny_writes(&odd, "Guests", true);
            let ran = marker.exists();
            let acl = icacls(&[odd.as_os_str()]);
            let _ = icacls(&[odd.as_os_str(), "/remove:d".as_ref(), "Guests".as_ref()]);
            let _ = fs::remove_file(&marker);
            let _ = fs::remove_dir_all(&root);
            assert!(!ran, "U+{:04X}: text in the path ran", u32::from(c));
            r.unwrap_or_else(|e| panic!("U+{:04X}: {e}", u32::from(c)));
            let acl = acl.unwrap();
            assert!(acl.contains("DENY"), "U+{:04X}: {acl}", u32::from(c));
        }
    }

    /// The real `icacls` on a throwaway tree, with the built-in Guests group standing in for the
    /// account (it exists on every box and nothing here relies on it). Proves the rule text is
    /// accepted, that the grant and the exact-rights deny show up, and that removal reads back.
    #[cfg(windows)]
    #[test]
    fn real_icacls_grants_denies_and_removes_with_read_back() {
        let (root, j) = project("real");
        let g = BindGrant::open(
            &root,
            "Guests",
            &Policy::default(),
            &j,
            Box::new(Icacls),
            &|_| true,
        )
        .unwrap();
        let on_root = icacls(&[root.as_os_str()]).unwrap();
        assert!(on_root.contains("Guests:(OI)(CI)(M)"), "{on_root}");
        let on_git = icacls(&[root.join(".git").as_os_str()]).unwrap();
        let git_line = on_git
            .lines()
            .find(|l| l.contains("Guests:(DENY)") || l.contains("Guests:(OI)(CI)(DENY)"))
            .unwrap_or_else(|| panic!("no deny on .git: {on_git}"));
        assert!(git_line.contains("DENY"), "{git_line}");
        // icacls prints `W` whether or not SYNCHRONIZE is stored, so read the exact rights back.
        let ps = Command::new("powershell.exe")
            .env_remove("PSModulePath")
            .args(["-NoProfile", "-Command"])
            .arg(format!(
                "([System.IO.Directory]::GetAccessControl('{}')).Access | Where-Object {{ $_.IdentityReference -like '*Guests*' -and $_.AccessControlType -eq 'Deny' }} | ForEach-Object {{ $_.FileSystemRights }}",
                root.join(".git").display()
            ))
            .output()
            .unwrap();
        let rights = String::from_utf8_lossy(&ps.stdout).into_owned();
        assert!(
            rights.contains("Write") && rights.contains("Delete"),
            "{rights}"
        );
        assert!(
            !rights.contains("Synchronize"),
            "deny kept SYNCHRONIZE: {rights}"
        );
        let on_file = icacls(&[root.join("CLAUDE.md").as_os_str()]).unwrap();
        assert!(on_file.contains("DENY"), "{on_file}");
        g.revoke().unwrap();
        for p in [root.clone(), root.join(".git"), root.join("CLAUDE.md")] {
            let t = icacls(&[p.as_os_str()]).unwrap();
            assert!(!t.contains("Guests:"), "{}: {t}", p.display());
        }
        assert!(j.entries().is_empty());
    }
}
