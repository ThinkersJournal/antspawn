kind: Tests for the session protocol limits and error answer (mutation pass on `session_proto.rs`)
---
A mutation pass on `src/session_proto.rs` (34 mutants) found four that no test caught: the chunk limit's value, the error answer of `Response::into_outcome`, and the largest-frame boundary in `write_frame` and `read_frame`. Three tests now cover them; a re-run on the whole file catches all four. Two mutants still stop at the time limit rather than at a failed assertion. Results are in `docs/MEASUREMENTS.md`. No code outside the test module changed.
