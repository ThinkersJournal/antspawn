kind: the adapter removes orphaned runner VMs at start; egress proxy task scripts
---
`spawn adapter --status-file` now destroys runner VMs, differencing disks and password blobs that an earlier adapter left (names `antspawn-run-<group>-<n>` only), after it takes the single-instance lock and before it starts. One that cannot be removed stops the start. Tested with a fake runner; the listing script ran once on this host against a planted disk file; removal of a real orphan VM is not measured.

`scripts/egress-task.ps1` registers `spawn-egress` as an at-logon task for the current user (dry run by default); `scripts/egress-run.ps1` restarts it for a bind failure or crash, not for a config error. Tested: the dry run and the wrapper's exit codes against stand-in programs. The task has not been registered and the proxy has not run under it.
