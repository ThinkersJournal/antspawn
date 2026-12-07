kind: dependency updates
---
configurant 0.11.0 (its breaking change is to the `file` secret source, which AntSpawn does not use), serde_json 1.0.157
(RUSTSEC-2026-0649/0650), capant 0.1.19, ureq 3.6.0 and compatible lockfile updates. ureq 3.6.0 makes aws-lc-rs the default
TLS provider (was ring), so builds now compile aws-lc-sys. Verified: clippy, 356 lib tests, cargo deny, one live HTTPS GET.
