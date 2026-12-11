kind: dependency updates; matrix check prints its report readably
---
- `serde` 1.0.229 (yanked) to 1.0.230; `capant` 0.1.20, `configurant` 0.11.3, and the lockfile's transitive
  updates (`cc`, `cpufeatures`, `find-msvc-tools`, `hybrid-array`).
- `examples/matrix.rs` prints capant's report with `Display` instead of `Debug` when the matrix differs (patch
  offered by the capant lane).
