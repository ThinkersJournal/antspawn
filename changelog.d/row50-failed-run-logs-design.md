kind: Design notes (failed-run logs, runner in the guest); vm-net-probe argument order fixed
---
Adds `docs/DESIGN-FAILED-RUN-LOGS.md`: a proposal (destination, redaction, reader, retention, a test to write first) for the PM's ruling. No code change.

`scripts/vm-net-probe.ps1` takes `$RunnerCheck` before `$Ports` (the host passes the probe's third argument by position); pinned by `tests/vm_net_probe_args.rs`.

Adds `tests/vm_net_probe_args.rs` (fails on the old parameter order), the 2026-12-19 row 46 record in `docs/MEASUREMENTS.md` (runner check not measured: the sealed base has no runner), and `docs/DESIGN-RUNNER-IN-GUEST.md` (proposal, no image change).

Adds `adapter::runner_stage` (PM ruling 2026-12-19, option B): the host checks the pinned runner zip's length and sha256 against `runner_pin` and only then builds the PowerShell that copies and unpacks it into one guest over PowerShell Direct, starting from the per-VM credential preamble. Tests: a wrong length and a wrong hash of the right length are both refused (mutation-checked: with the check removed three tests fail); a canary shows the per-guest password, its hex form and its tail are not in the script text, with a control that the check sees a planted password. The row 46 probe uses it when `VM_NET_PROBE_RUNNER_ZIP` is set. No base or image change; the real VM run needs a new quiet window.

Dependency floors raised to the latest: capant 0.1.20 to 0.1.32 (changelog read: docs, CI and tests only), configurant 0.14.1 to 0.14.8 (tests only), zip 9.9.0 to 9.10.0 (new `get_by_raw_name`, Unicode comment CRC and extended-timestamp fixes, no removal). `Cargo.lock` refreshed. `cargo clippy --all-targets -D warnings`, `cargo test --lib` (378) and `--test cli` (9) pass.

Tests only: loopback tests for `HttpGithub::delete_runner` and the installation token exchange behind `installation_permissions` (the exchange and the permission parsing are split out so they can be tested without an RSA key; the local test server now reads a request body to its Content-Length), and binary tests in `tests/cli.rs` for `spawn providers`, `spawn matrix` and `spawn adapter --check` (unreadable and malformed config). Mutation-checked: DELETE changed to GET, and `lacks:` renamed, each fail a test. Removing the `sort()` in the permission parser did not fail a test (the JSON map is already ordered), so that sort is not claimed as tested.

Adds `tests/streams.rs` `account::*` (runner-only, prints `UNVERIFIED` and returns where the account setup is absent): the stdout and stderr tails and a job's exit 2 through the real restricted account, with a silent-job control. Run on this box 2026-12-19: 4 of 4 passed (`docs/MEASUREMENTS.md`).

ROADMAP: row 28's "Unmeasured" list reconciled with `docs/MEASUREMENTS.md` (rename/mkdir, junction out of the tree and a launcher killed mid-bind are measured; four items remain); the lapsed ETAs in rows 33, 36 and 40 replaced by "no date" and a named releaser; rows 10 and 11 name who releases them (CireSnave through board 467).

configurant raised again, 0.14.8 to 0.15.0 (breaking in `Config::value`, which this crate does not call; it reads through `config.get` and `row.get`): nothing broke. `redactant` moved 0.1.17 to 0.1.21 in the lock. clippy `-D warnings`, `test --lib` (394), `--test cli` (13), `--test vm_net_probe_args` (3), `cargo deny` and the SPDX gate all pass.

Mutation run on `src/egress.rs` (cargo-mutants 27.1.0, one job, `--lib`, main ffa3a6f plus this branch before this change): 175 mutants, 122 caught, 43 missed, 7 unviable, 3 timeouts, in about 2 hours. Twelve tests added for the misses (size limits, wildcard and host-name boundaries, which addresses count as public, `now`, the `Listener` debug text, the head limit, whole-record reads, the handshake length bytes, the tunnel limit, the first-record name check, the relay's byte count); `admit` and `first_record_for` were taken out of `handle` unchanged so they can be tested. Two kinds of survivor are expected and not claimed as tested: `|` versus `^` on the handshake length (the three byte fields share no bits) and the relay buffer size (`16 * 1024` against `16 + 1024` changes only the chunk size).
