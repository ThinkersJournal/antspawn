kind: egress proxy can run as a scheduled task
---
`scripts/adapter-task.ps1 -Task Egress` registers `AntSpawnEgress`, which runs the new `scripts/egress-run.ps1` (`spawn-egress` per `adapter.toml`; a failed bind is retried 3 times, a config error is not). Dry run by default; `-Apply` was not run. Also restores Windows paths that had become control bytes in two docs and one script comment, with a test that refuses them.
