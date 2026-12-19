kind: Design note: failed-run log collection (ROADMAP row 50)
---
Adds `docs/DESIGN-FAILED-RUN-LOGS.md`: a proposal (destination, redaction, reader, retention, a test to write first) for the PM's ruling. No code change.

Also fixes `scripts/vm-net-probe.ps1`: the host passes the probe's third argument by position, which bound to `$Ports` instead of `$RunnerCheck` (so the row 46 runner check never ran, and in default mode the host-port list collapsed to one port). `$RunnerCheck` now comes before `$Ports`; checked without a VM by binding the same three arguments to both parameter orders.
