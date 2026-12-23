kind: Test: the router's finished-job report
---
A mutation pass on `src/adapter/routing.rs` (cargo-mutants 27.1.0, 6 mutants) found one the tests did not catch: `RoutingDispatch::finished` replaced by an empty list. A new test, `what_every_launcher_finished_is_reported_once_in_launcher_order`, covers it; a re-run on `finished` catches it. No code change outside the test module. The run is recorded in `docs/MEASUREMENTS.md`.
