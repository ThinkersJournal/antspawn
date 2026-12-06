kind: the adapter removes orphaned runner VMs at start
---
`spawn adapter --status-file` now destroys runner VMs, differencing disks and password blobs that an earlier adapter left (names `antspawn-run-<group>-<n>` only), after it takes the single-instance lock and before it starts. One that cannot be removed stops the start. Tested with a fake runner; the listing script ran once on this host against a planted disk file; removal of a real orphan VM is not measured.

`configurant` moves from 0.8.14 to 0.9.0. Its breaking change is in the PersistAnt types and TLS default; `persistant` is not in this lockfile.
