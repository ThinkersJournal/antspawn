kind: Design notes (failed-run logs, runner in the guest); vm-net-probe argument order fixed
---
Adds `docs/DESIGN-FAILED-RUN-LOGS.md`: a proposal (destination, redaction, reader, retention, a test to write first) for the PM's ruling. No code change.

Also fixes `scripts/vm-net-probe.ps1`: the host passes the probe's third argument by position, which bound to `$Ports` instead of `$RunnerCheck` (so the row 46 runner check never ran, and in default mode the host-port list collapsed to one port). `$RunnerCheck` now comes before `$Ports`; checked without a VM by binding the same three arguments to both parameter orders.

Adds `tests/vm_net_probe_args.rs` (fails on the old parameter order), the 2026-12-19 row 46 record in `docs/MEASUREMENTS.md` (runner check not measured: the sealed base has no runner), and `docs/DESIGN-RUNNER-IN-GUEST.md` (proposal, no image change).
