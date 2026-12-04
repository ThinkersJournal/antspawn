kind: dependency update
---
`capant` 0.1.0 -> 0.1.15. No antspawn code changed. 0.1.15 carries four fixes to matrix handling: `write` marks values it cannot round-trip `!unwritable` (which `parse` refuses), a `yes` dated further in the future than `max_age_secs` is stale, a panicking probe is recorded `Unverified`, and `check` no longer fails on committed rows of other kinds. Verified with `cargo fmt --check`, `cargo clippy --all-targets`, `cargo test --lib` and the SPDX gate.
