kind: dependency update
---
Direct dependencies brought current: `configurant` 0.5.33 -> 0.8.14, `clap` 4.6.7 -> 4.6.10, `toml` 1.1.8 -> 1.2.3, `ureq` 3.5.0 -> 3.5.2, `zip` 9.0.5 -> 9.9.0, `windows-sys` 0.61.2 -> 0.101.0, with the lockfile updated to match. No antspawn code changed. Verified on Windows with `cargo fmt --check`, `cargo clippy --all-targets`, `cargo test --lib`, a build of the integration tests, `cargo deny check` and the SPDX gate.
