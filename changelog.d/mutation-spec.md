kind: Test: output names `.` and `..` are refused
---
A mutation pass on `src/spec.rs` (cargo-mutants 27.1.0, 15 mutants) found one the tests did not catch: the `.` and `..` output-name check in `JobSpec::validate` could be weakened without a test failing. A new test, `an_output_named_dot_or_dot_dot_or_empty_is_refused_and_a_plain_name_is_not`, covers it; a re-run on `validate` caught all 10 of its mutants. No code change outside the test module. Both runs are recorded in `docs/MEASUREMENTS.md`.
