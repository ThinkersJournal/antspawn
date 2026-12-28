// SPDX-License-Identifier: MIT OR Apache-2.0
//! `spawn session` over the account pool: with `ANTSPAWN_POOL` set, the `account` launcher leases
//! one of the pool's accounts for each session instead of using the single account.
//!
//! The launcher id stays `account`, so the matrix check is the same one. Its `yes` rows were measured
//! on the single account; the pool accounts have **not** been measured (no live run: the accounts need
//! the elevated setup in `docs/ACCOUNT-POOL-SETUP.md`).

use std::path::Path;

use crate::launcher::{Environment, LaunchError, Launcher, Registry};
use crate::launchers::account::{AccountIdentity, ENV_ACCOUNT, ENV_TASK};
use crate::launchers::{Naive, WindowsSandbox};
use crate::pool::AccountPool;
use crate::runner::Layout;
use crate::session::Session;
use crate::spec::JobSpec;

/// `account:task,account:task,...`; unset means no pool.
pub const ENV_POOL: &str = "ANTSPAWN_POOL";

type Opener = fn(Layout, AccountIdentity) -> Result<Box<dyn Session>, LaunchError>;

/// Parse [`ENV_POOL`]. Every entry must be `account:task`: a bad entry is an error, never skipped,
/// so a typo cannot quietly shrink the pool.
///
/// # Errors
/// An empty value, or an entry that is not two non-empty names.
pub fn parse_pool(spec: &str) -> Result<Vec<AccountIdentity>, String> {
    spec.split(',')
        .map(|entry| {
            match entry.split_once(':').map(|(a, t)| (a.trim(), t.trim())) {
                Some((a, t)) if !a.is_empty() && !t.is_empty() => {
                    // The same name rule as the single-account variables.
                    AccountIdentity::from_vars(Some(a), Some(t))
                        .map_err(|_| format!("{ENV_POOL}: `{entry}` has a malformed name"))
                }
                _ => Err(format!("{ENV_POOL}: `{entry}` is not `account:task`")),
            }
        })
        .collect()
}

/// The pool's tree: `ANTSPAWN_ROOT` if set, else `%ProgramData%\antspawn-pool` (what
/// `docs/proof/PASTE-pool-accounts.ps1` makes).
pub fn pool_layout() -> Layout {
    if std::env::var_os("ANTSPAWN_ROOT").is_some() {
        return Layout::from_env();
    }
    let single = Layout::from_env();
    Layout::new(single.root.with_file_name("antspawn-pool"))
}

/// The `account` launcher backed by a pool. It serves sessions only.
#[derive(Debug)]
pub struct Pooled {
    pool: AccountPool,
    open: Opener,
}

impl Pooled {
    /// # Errors
    /// The pool is unusable (empty, repeated or invalid names).
    pub fn new(layout: Layout, members: Vec<AccountIdentity>) -> Result<Self, String> {
        Pooled::with_opener(layout, members, |l, i| {
            crate::launchers::Account::with_identity(l, i).open_session_in(None)
        })
    }

    fn with_opener(
        layout: Layout,
        members: Vec<AccountIdentity>,
        open: Opener,
    ) -> Result<Self, String> {
        let pool = AccountPool::new(layout, members).map_err(|e| e.to_string())?;
        Ok(Pooled { pool, open })
    }
}

impl Launcher for Pooled {
    fn id(&self) -> &str {
        "account"
    }

    fn provision(&self, _: &JobSpec) -> Result<Box<dyn Environment>, LaunchError> {
        Err(LaunchError::Other(format!(
            "the account pool serves sessions only; unset {ENV_POOL} to run a job"
        )))
    }

    fn open_session(&self) -> Result<Box<dyn Session>, LaunchError> {
        Ok(Box::new(self.pool.open_with(self.open)?))
    }

    // `bind_principal` stays `None` and `bind` is refused here: a grant to the leased account would
    // have to be revoked before the lease is released, or the next session on that account could
    // reach the previous project.
    fn open_session_in(&self, root: Option<&Path>) -> Result<Box<dyn Session>, LaunchError> {
        match root {
            None => self.open_session(),
            Some(_) => Err(LaunchError::Other(format!(
                "the account pool does not provide workspace mode `bind` yet; use `--workspace copy` \
                 or unset {ENV_POOL}"
            ))),
        }
    }
}

/// The launchers `spawn session` chooses from: [`crate::launchers::registry`], except that a set
/// [`ENV_POOL`] replaces the single account with the pool.
///
/// # Errors
/// A malformed pool, or a pool set together with the single-account variables.
pub fn session_registry() -> Result<Registry, String> {
    let Some(value) = std::env::var_os(ENV_POOL) else {
        return Ok(crate::launchers::registry());
    };
    let value = value
        .to_str()
        .ok_or_else(|| format!("{ENV_POOL} is not valid text"))?;
    if [ENV_ACCOUNT, ENV_TASK]
        .iter()
        .any(|k| std::env::var_os(k).is_some())
    {
        return Err(format!(
            "{ENV_POOL} and {ENV_ACCOUNT}/{ENV_TASK} are both set; set one or the other"
        ));
    }
    let pooled = Pooled::new(pool_layout(), parse_pool(value)?)?;
    Ok(Registry::new(
        vec![Box::new(Naive), Box::new(pooled), Box::new(WindowsSandbox)],
        crate::matrix::parse(crate::launchers::MATRIX).expect("committed matrix parses"),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{ExecOutcome, ExecRequest};
    use crate::session_proto::FileInfo;

    /// Answers `get` with the account it was opened as, so a test can see which one was leased.
    struct Fake(String);

    impl Session for Fake {
        fn exec(&mut self, _: &ExecRequest) -> Result<ExecOutcome, LaunchError> {
            Err(LaunchError::Other("fake".into()))
        }
        fn close(self: Box<Self>) -> Result<(), LaunchError> {
            Ok(())
        }
        fn put(&mut self, _: &str, _: u64, _: &[u8]) -> Result<u64, LaunchError> {
            Err(LaunchError::Other("fake".into()))
        }
        fn get(&mut self, _: &str, _: u64, _: u64) -> Result<(Vec<u8>, bool), LaunchError> {
            Ok((self.0.clone().into_bytes(), true))
        }
        fn list(&mut self, _: Option<&str>) -> Result<(Vec<FileInfo>, bool), LaunchError> {
            Ok((Vec::new(), true))
        }
    }

    fn fake(l: Layout, i: AccountIdentity) -> Result<Box<dyn Session>, LaunchError> {
        // The tree handed to the account launcher is that account's own.
        assert!(l.root.ends_with(&i.account), "{}", l.root.display());
        Ok(Box::new(Fake(i.account)))
    }

    #[cfg(windows)]
    fn broken(_: Layout, _: AccountIdentity) -> Result<Box<dyn Session>, LaunchError> {
        Err(LaunchError::Other("no runner".into()))
    }

    fn members() -> Vec<AccountIdentity> {
        parse_pool("p1:T1, p2:T2").unwrap()
    }

    fn root(tag: &str) -> Layout {
        let d = std::env::temp_dir().join(format!("antspawn-pooled-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        Layout::new(d)
    }

    #[test]
    fn a_pool_is_parsed_whole_or_refused() {
        assert_eq!(
            members(),
            [
                AccountIdentity::new("p1", "T1"),
                AccountIdentity::new("p2", "T2")
            ]
        );
        for bad in [
            "", "p1", "p1:T1,", "p1:T1,p2", ":T1", "p1:", "p 1:T1", "p1:T1:x",
        ] {
            assert!(parse_pool(bad).is_err(), "{bad:?}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn each_session_takes_its_own_account_and_the_extra_one_is_refused() {
        let layout = root("lease");
        let p = Pooled::with_opener(layout.clone(), members(), fake).unwrap();
        let who =
            |s: &mut Box<dyn Session>| String::from_utf8(s.get("x", 0, 9).unwrap().0).unwrap();
        let mut a = p.open_session().unwrap();
        let mut b = p.open_session().unwrap();
        assert_eq!((who(&mut a), who(&mut b)), ("p1".into(), "p2".into()));
        let e = p.open_session().err().expect("a third session").to_string();
        assert!(e.contains("pool exhausted"), "{e}");
        a.close().unwrap();
        // Positive control: the open that was refused now works, on the freed account.
        assert_eq!(who(&mut p.open_session().unwrap()), "p1");
        drop(b);
        let _ = std::fs::remove_dir_all(layout.root);
    }

    #[cfg(windows)]
    #[test]
    fn a_session_that_fails_to_open_does_not_keep_the_account() {
        let layout = root("fail");
        let one = parse_pool("p1:T1").unwrap();
        let p = Pooled::with_opener(layout.clone(), one, broken).unwrap();
        for _ in 0..2 {
            let e = p.open_session().err().expect("no runner").to_string();
            assert!(e.contains("no runner"), "{e}");
        }
        let _ = std::fs::remove_dir_all(layout.root);
    }

    #[test]
    fn bind_is_refused_and_no_account_is_offered_for_a_grant() {
        let p = Pooled::with_opener(root("bind"), members(), fake).unwrap();
        assert_eq!(p.bind_principal(), None);
        let e = p
            .open_session_in(Some(Path::new("x")))
            .err()
            .expect("bind")
            .to_string();
        assert!(e.contains("bind"), "{e}");
    }
}
