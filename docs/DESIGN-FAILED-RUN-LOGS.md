# Failed-run log collection (ROADMAP row 50)

Status: implemented as ruled (opt-in, local only; redactor, collector and caller in one change; retention a config value
defaulting to 7 days and settable to 0; the copy is redacted before it is written; VM runner path only). The code is
`src/adapter/failed_logs.rs` and its caller in `src/adapter/vm_backend.rs`; the settings are `collect_failed_logs` and
`failed_log_retention_days` in `vm-host.toml`. The text below is the proposal that was ruled on.

## The problem

When a runner VM or account run fails, the adapter reports one line (`run_one` returns `Err(String)`), already stripped of the
JIT config and the guest password by exact-string replacement (`src/adapter/vm_backend.rs`). The runner's own files (`_diag`
logs, `_work` output) stay in the guest and are destroyed with it, so a failure that is not in that one line cannot be
diagnosed after the fact.

## What a log can hold that the error line does not

- The JIT config, in the runner's own diagnostics, in a form the exact-string replace does not match (encoded, split across lines).
- Tokens a job prints or its tools echo (`GITHUB_TOKEN`-style values, package-registry tokens).
- Paths and names of the host and the owner's account.

So a copy of raw logs is a secret store until proven otherwise; the design treats it as one.

## Options

1. **Nothing** (today): error line only. Safe; failures that need the runner's log are re-run by hand.
2. **Opt-in, bounded, local only**: on failure, and only when the operator sets `collect_failed_logs = true` in the adapter
   config, copy at most N KiB of `_diag` out of the guest into a per-run directory under the adapter's own state directory, with
   the destination ACL'd to the adapter's account. Nothing is uploaded or sent anywhere.
3. **Redacted and uploaded** (to the job's check run): rejected for now; redaction by pattern cannot be shown complete, and
   the destination would be public on a public repo.

Recommendation: option 2, behind the opt-in, after the three controls below are in place.

## Rules for option 2

- **Destination:** `<state-dir>\failed-runs\<run_id>-<job_id>\`, created by the adapter; never inside a workspace or repo.
- **Redaction:** exact-string removal of every secret the adapter holds for that run (JIT config, guest password), plus a
  size cap; a file that fails the cap is dropped whole, not truncated mid-token. Pattern redaction is not claimed.
- **Reader:** the machine's owner only (ACL); a log is never attached to a PR, issue, check run or Synapse message.
- **Retention:** 7 days, deleted by the adapter's own sweep at start-up and daily; the count is capped (20 runs).
- **Test before code:** a known-bad control that plants the JIT config in several encodings in a fake `_diag` and must fail
  the redactor for the encodings it does not cover (so the limit is stated, not assumed).

## Open questions for the PM

1. Is option 2 wanted at all, or is "re-run by hand" the policy?
2. Does the owner accept a local copy of guest logs on disk for 7 days?
3. For the Windows Sandbox and account launchers (no VM disk to read), is `_diag` reachable the same way, or does this row stay VM-only?
