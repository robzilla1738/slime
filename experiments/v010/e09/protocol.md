# E09 protocol (fixed before translation)

This file fixes the question, inputs, definitions, decision rule and controls
before any translation is attempted. Results and deviations go in `README.md`.

## Question

Can real Rust be translated into Slime a person would want to keep? First
experiment: translate Slime's own parser crate (`crates/slime-syntax`,
including its tests) into Slime and run its tests.

## Inputs (pinned)

- Base commit: `be386d0b9dade3ce6c16d885163c08ee14a66008`
  (`v0.1.0/next` when E09 was claimed).
- Source: every `fn` item in `crates/slime-syntax/src/**/*.rs`.
- Tests: every `#[test] fn` in `crates/slime-syntax/src/**/*.rs` (inline
  unit tests) and `crates/slime-syntax/tests/*.rs` (integration tests).
- Oracle: the original Rust crate's own test run at the same commit
  (`cargo test -p slime-syntax`), with its pass/fail counts recorded.
- Slime toolchain: the `slime` binary built from this worktree at the base
  commit; its SHA-256 and `--version` output are recorded with the results.

The inventory is produced by `tools/corpus.py` from the pinned source rather
than hand counted.

## Translation method

1. A deterministic mechanical translator, `tools/translate.py`, rewrites
   Rust syntax to Slime syntax with a fixed table of rules and no hand
   edits. Its output is saved under `baseline/mech/`.
2. A repair pass edits mechanical output into a compilable, runnable Slime
   port under `translated/slime/`, preserving one Slime function per Rust
   function (same name and file whenever possible). Every repair is recorded
   by its diff against `baseline/mech/`; categories are fixed below:
   - `syntax`: mechanical output does not parse.
   - `type`: Slime checker rejects inferred types, integer literals or APIs.
   - `ownership`: Slime mut/`from`/move/borrow rules reject the translation.
   - `stdlib`: Rust standard library or macro replaced with Slime equivalent.
   - `semantic-rewrite`: behaviour or data representation redesigned (for
     example, a Rust trait impl replaced by a plain function or free struct).
   - `test-harness`: change in translated tests or support shims only.
3. Translator support for a function is "no mechanical translation" if the
   translator cannot emit it without a placeholder; such a function counts
   as edited/impossible in the survival metric, never as unedited.

## Measurements

- **Functions translated without edits**: a production source `fn` counts
  only when (a) its final Slime function text is byte-identical to the
  mechanical translator output for that function (signature, body and
  preceding attributes; whitespace included), (b) the final crate's Slime
  checker accepts the enclosing module, and (c) the translated test suite
  passes. The denominator is all non-test `fn` items in `src/` (reported
  together with totals that include inline test functions and helpers).
  Because condition (b)/(c) is global, the report also gives the narrower
  per-module checker survival and per-function edit counts so partial
  progress is visible.
- **Tests passing**: translated test functions executed with the Slime CLI
  (`slime test`, engine stated) that terminate in pass over the 23 original
  Rust test functions (18 integration + 5 inline). Failures and unported
  tests are reported separately and never dropped from the denominator.
- **Reading score**: one independent reader (an agent that did not write the
  translation) rates a deterministic sample of 20 translated functions on a
  1-5 rubric (names preserved, clear structure, idiomatic Slime, no
  translation artifacts, worth keeping). The builder does not score their
  own translation as the independent score. If no independent reader is
  available in the builder session, the packet and blank sheet stay in
  `rating/` and the score is recorded as an open item for the reviewer.
- **Costs**: wall-clock time of machine and repair passes, Slime source
  lines/bytes vs Rust, binary build time if measured.
- **A01**: correctness of the translated port against the original tests
  and each failing translated test with its cause.
- **A42**: whether this evidence supports moving a real Rust service by
  translation (and what the P05 wrapper fallback would cover instead).

## Decision rule (from the E09 brief)

- Under 60% of source functions translated without edits: fallback. Wrap
  Rust crates through P05 and move only new code; Z01 keeps its 90% target
  open (not lowered).
- 60% to under 90%: conditional no-go for unattended translation; record the
  gap and which edits dominate.
- 90% or more with translated tests passing: go for Z01's approach.
- A clear no with evidence also completes E09; the target is never lowered.

## Controls

- **Passing control** (`sentinel/pass`): a small Rust module using constructs
  from `slime-syntax` (`Edition::as_str`, `IntBase::radix`, `Trivia::is_comment`)
  translated by the same mechanical translator, checked and tested by the
  same Slime CLI and measurement scripts. It must be counted as unedited
  and passing; this proves the harness can report a yes.
- **Failing control** (`sentinel/fail`): the mechanical translation of the
  real crate and a deliberately failing assertion test. The harness must
  report compile/test failures and exclude the affected functions from the
  unedited count. The failing test stays in the translated suite as a
  control that the test runner really fails on false assertions.
