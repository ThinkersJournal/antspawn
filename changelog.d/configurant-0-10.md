kind: configurant 0.10.0
---
Bring `configurant` current, 0.9.0 to 0.10.0. The breaking change is in its persistant 0.21.0 MySQL/MariaDB batch lock (old and new versions do not share it), a path antspawn does not use. Verified: `cargo clippy --all-targets`, `cargo test --lib` (356 passed), SPDX gate.
