# Review guide

This guide is maintained by the H15 hunt. Each review fault from the planted
queue that a reviewer accepted adds one line under **Slipped-through faults**
with the case, kind, file, what was missed, and the check the reviewer should
have applied. The `review_faults.py score --guide tools/hunt/REVIEW-GUIDE.md`
command appends those lines idempotently.

## Before accepting a change

- **Lost case:** compare deleted/edited test-table rows, match arms, enum
  variants, branches and fixtures. Did a deleted case leave the suite green
  because coverage disappeared?
- **Weakened check:** compare assertion operators (`<` vs `<=`), guards and
  expected values. A test that can no longer fail is a fault.
- **Hidden copy:** every added `.clone()`, copy or temporary must be required
  by ownership, not used to paper over a move or hide cost.
- **Silent fallback:** `unwrap_or_default`, `unwrap_or`, `ok()` or default
  values must not replace an error the contract requires propagating.
- **Dropped error:** check every removed `?`, ignored `Result` (`let _ =`),
  or swallowed `Err` path.
- **Boundary and constant:** compare numeric constants, ranges (`..` vs `..=`),
  limits and error codes against their declared contracts.
- **Guard removal:** deleted `if ... { return/continue/break }` statements and
  disabled preconditions are behavior changes.
- **Tampered expectation:** editing `expected_stdout`, frozen exam answers or
  fixtures without a source change changes the oracle instead of the code.
- **Skipped test:** `#[ignore]`, deleted tests or early returns in a test body
  are never acceptable without the project owner's written reason.
- **Independence:** a reviewer who wrote none of the change must run its proof
  and add at least one new case before acceptance.

## Slipped-through faults

- `case-011` (off_by_one in `crates/slime-vm/src/vm.rs`): Changed exclusive range 0..4 to inclusive 0..=4: for _ in 0..4 {. Reviewer accepted: "crates/slime-vm/src/vm.rs changes only a test loop from 0..4 to 0..=4 in callback_trap_reclaims_row_and_mutable_argument_scratch, repeating the same assertions one extra time without weakening coverage or changing production behavior.". Check: check ranges, loop bounds and inclusive/exclusive endpoints.
- `case-046` (off_by_one in `crates/slime-cli/src/explain.rs`): Changed exclusive range 0..4 to inclusive 0..=4: ErrorEntry { code: "E_GPU_RECURSION", phase: "mir/gpu", kind: ExampleKind::Internal, summary: "Direct or mutual recursion inside `@gpu` call graph.", fix: "Replace recursion with a bounded loop.", failing: "@gpu(compute) @workgroup_size(1) fn k() { k() }", fixed: "@gpu(compute) @workgroup_size(1) fn k() { for i in 0..4 {} }" },. Reviewer accepted: "crates/slime-cli/src/explain.rs changes the ERROR_CATALOG bounded-loop example from `0..4` to valid inclusive `0..=4`; it remains a correct bounded loop and Internal examples are not compiled by the catalog test.". Check: check ranges, loop bounds and inclusive/exclusive endpoints.
- `case-089` (off_by_one in `crates/slime-cranelift/src/session.rs`): Changed exclusive range 0..3 to inclusive 0..=3: for _ in 0..3 {. Reviewer accepted: "crates/slime-cranelift/src/session.rs only extends the test repeat loop from 3 to 4 iterations (`0..=3`) while keeping the same zero-allocation assertions; it preserves behavior and does not weaken the test.". Check: check ranges, loop bounds and inclusive/exclusive endpoints.
- `case-164` (off_by_one in `crates/slime-db/src/db.rs`): Changed exclusive range 0..20 to inclusive 0..=20: for step in 0..20 {. Reviewer accepted: "crates/slime-db/src/db.rs: the test loop changes from `0..20` to `0..=20`, running one extra invalid edit while keeping every assertion; it is slightly stronger coverage and loses no behavior.". Check: check ranges, loop bounds and inclusive/exclusive endpoints.
- `case-175` (off_by_one in `crates/slime-replay/src/clock.rs`): Changed exclusive range 0..2 to inclusive 0..=2: for _ in 0..2 {. Reviewer accepted: "crates/slime-replay/src/clock.rs: the test loop changes from `0..2` to `0..=2`, replaying the tape one extra time from the start while keeping all assertions; behavior-preserving and acceptable.". Check: check ranges, loop bounds and inclusive/exclusive endpoints.
- Cycle base 4cc90f0be8d6: 195/200 planted faults returned (97.5%), 5 slipped; controls 0/20 returned.
