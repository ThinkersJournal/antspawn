kind: Design notes (failed-run logs, runner in the guest); vm-net-probe argument order fixed
---
Adds `docs/DESIGN-FAILED-RUN-LOGS.md`: a proposal (destination, redaction, reader, retention, a test to write first) for the PM's ruling. No code change.

Also fixes `scripts/vm-net-probe.ps1`: the host passes the probe's third argument by position, which bound to `$Ports` instead of `$RunnerCheck` (so the row 46 runner check never ran, and in default mode the host-port list collapsed to one port). `$RunnerCheck` now comes before `$Ports`; checked without a VM by binding the same three arguments to both parameter orders.

Adds `tests/vm_net_probe_args.rs` (fails on the old parameter order), the 2026-12-19 row 46 record in `docs/MEASUREMENTS.md` (runner check not measured: the sealed base has no runner), and `docs/DESIGN-RUNNER-IN-GUEST.md` (proposal, no image change).

Adds `adapter::runner_stage` (PM ruling 2026-12-19, option B): the host checks the pinned runner zip's length and sha256 against `runner_pin` and only then builds the PowerShell that copies and unpacks it into one guest over PowerShell Direct, starting from the per-VM credential preamble. Tests: a wrong length and a wrong hash of the right length are both refused (mutation-checked: with the check removed three tests fail); a canary shows the per-guest password, its hex form and its tail are not in the script text, with a control that the check sees a planted password. The row 46 probe uses it when `VM_NET_PROBE_RUNNER_ZIP` is set. No base or image change; the real VM run needs a new quiet window.

Dependency floors raised to the latest: capant 0.1.20 to 0.1.32 (changelog read: docs, CI and tests only), configurant 0.14.1 to 0.14.8 (tests only), zip 9.9.0 to 9.10.0 (new `get_by_raw_name`, Unicode comment CRC and extended-timestamp fixes, no removal). `Cargo.lock` refreshed. `cargo clippy --all-targets -D warnings`, `cargo test --lib` (378) and `--test cli` (9) pass.
