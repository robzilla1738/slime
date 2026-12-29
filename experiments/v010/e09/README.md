# E09 · Can Rust become readable Slime? Experiment record

**Status:** complete as an experiment; decision recorded below. Not a feature;
no scorecard target is lowered.

- **Base input snapshot:** `be386d0b9dade3ce6c16d885163c08ee14a66008`
  (`v0.1.0/next` when E09 was claimed).
- **Question:** can real Rust be translated into Slime a person would want to
  keep? First experiment per brief: translate `crates/slime-syntax` and run
  its tests.
- **Protocol (fixed before translation):** [`protocol.md`](protocol.md).
- **Raw numbers:** [`results/measure.json`](results/measure.json),
  [`results/mechanical_check.json`](results/mechanical_check.json),
  [`results/probe_features.json`](results/probe_features.json),
  [`results/slime_test_vm.txt`](results/slime_test_vm.txt),
  [`results/slime_test_jit.txt`](results/slime_test_jit.txt),
  [`results/rust_test.txt`](results/rust_test.txt),
  [`results/controls.json`](results/controls.json),
  [`results/edits.md`](results/edits.md).
- **Machine / tools:** macOS ARM64 (Darwin arm64), rustc/cargo 1.99.1,
  Homebrew Clang/LLD 23.1.8, Python 3.14.6, Node 25.6.1, slime 0.0.10
  debug build from the base commit (SHA-256 in
  `results/slime_binary.sha256`; see `results/tool_versions.txt`). Exact
  commands and results are in the evidence file
  `docs/v0.1.0/evidence/orders/E09/README.md`.

## Decision

**Fallback: no-go for translating existing Rust crates into Slime; wrap Rust
crates through P05 and move only new code. Z01 keeps its 90% target open (not
lowered).**

The pre-registered rule was: under 60% of source functions translated without
edits -> fallback. Every denominator is below 60%:

| Measure | Result |
| --- | ---: |
| Effective compiled production functions in the crate (250 source + 55 macro-generated) | 305 |
| Source-defined production functions (excl. 5 inline tests, 1 test helper, 2 macro templates) | 250 |
| Functions mechanically emitted as Slime text | 250 / 250 (100% emitted, not accepted) |
| Functions with inability to emit at all (macro-generated `Relocate::shift` impls) | 55 / 55 (0%) |
| Production functions kept byte-identical **and** in the repaired, checking package | **28 / 305 = 9.18%** |
| Same 28 over source-defined production functions | **28 / 250 = 11.20%** |
| Same 28 over the 47 functions actually present in the repaired package | **28 / 47 = 59.57%** |
| Mechanical baseline parse errors (all files, single-file Slime check) | 166 diagnostics touching 22 function spans; macro module fails |
| Translated Rust tests passing | **5 / 23** (all 5 translated tests; 0 failed; 18 not translated) |
| Original Rust tests passing at base | 23 / 23 (5 unit, 1 examples, 4 formatter, 4 incremental, 9 parser) |
| Second independent reading score | **open** — packet/rubric/blank sheet in `rating/`; builder sessions may not spawn independent subagents |

Even the most generous denominator (only functions in the four repaired
modules) is below the 60% line (59.57%). Counting the whole crate, which is
the question asked, survival is 9–11%. The fallback therefore triggers
clearly.

### Fallback and which later orders it changes

- **P05 (`rust-bridge`, needs P04/P01, unblocks Z01):** becomes the path for
  existing Rust crates. Keep Rust modules behind P05 safe borrowed wrappers
  over Cargo boundaries; Slime only takes new code. Evidence for P05 should
  be a real Rust service (A42) with wrapper bindings, not a translation.
- **Z01 (`rust-translator`, needs P05 ... E09):** keep the 90% function
  target open, but do not plan unattended Rust -> Slime conversion of existing
  crates on this evidence. Before any translator work, scope Slime language
  gaps found below (macro expansion / declarative macros, recursive `Box`
  derives, static/OnceLock, ownership view/take/from and builder patterns,
  `*` deref/Box field access, char/str/std APIs, `as`, byte literals, string
  brace escaping). Z01 should assume a wrapper-first migration plus new Slime
  code, and treat any full-crate translator as a separate design once those
  gaps and a smaller no-macro/no-Box-derive target crate are chosen.
- **A42 (`Real code moves over`):** not advanced by translation. Moving one
  real Rust service requires the P05 wrapper route or a new Slime service;
  this experiment does not count as A42 evidence.
- **A01 (`Correctness`):** for the translated subset, the 5 inline tests
  pass on VM and JIT like the Rust originals; the full 23-test suite is not
  translated and no full-crate correctness is claimed. No new defect is
  introduced into the product (experiment files only).
- Other Z01 dependants (Z02, Z03, Z05, Y12) inherit Z01's prerequisite status
  unchanged. No plan target or `docs/v0.1.0/plan.json` entry is edited here.

## What was actually built

- [`baseline/mech/`](baseline/mech/): deterministic mechanical translation
  (`tools/translate.py`) of all `crates/slime-syntax/src/**/*.rs`: 9 files,
  9,841 lines / 337,624 B (Rust source 9,926 lines / 340,582 B), plus
  `status.json`. Rules are documented in `translate.py --rules`. It maps
  syntax-level Rust to Slime (attributes, derives, `::` -> `.`, lifetimes and
  reference markers dropped, `vec!`/simple `assert*`/`matches!`, captured
  `format!` to interpolation, string brace doubling, `const fn`, byte chars,
  postfix numeric `as`, `Self` -> impl target, `for mut`, `impl Into<T>`).
  It deliberately leaves unsupported macros and constructs in place; the
  mechanical baseline is reproducible byte-for-byte (rerun `translate.py`;
  SHA-256s in `results/slime_sources.sha256`).
- [`translated/slime/`](translated/slime/): a working Slime package that
  compiles and runs tests: `token.slime` (7 functions, all 7 unedited),
  `ast.slime` (9 functions; 7 unedited, 2 ownership edits; 64 `@derive`
  attributes removed at type level), `fmt_spec.slime` (5 functions; 4
  unedited, `parse` rewritten; 2 inline tests), `lexer.slime` (24 production
  functions; 8 unedited, 16 edited; 3 inline tests), partial `lib.slime`
  (2/4 functions: `Edition.as_str`, `Edition.parse` unedited; `Display::fmt`
  and `FromStr::from_str` omitted), plus a hand-written 342-line
  `diag.slime` support subset of `slime-diagnostics`. Adds 12 helper
  functions not in the Rust denominator (11 in lexer/fmt_spec: `char_len`,
  character-class helpers, hex parse, scalar->char; plus `Edition.to_string`
  in lib) and rewrote 5 inline tests as Slime `test` blocks.
- [`translated/unported/`](translated/unported/): mechanical output for
  `parser`, `format`, `incremental`, `relocate` kept separate; not part of the
  checking package.
- [`sentinel/`](sentinel/): passing control (Rust module -> mechanical
  translator -> Slime check/test passes unedited), failing assertion control
  (exits 1), and minimised feature probes.

## What a repair cost (edits, not just syntax)

`results/edits.md` records all 19 edited production functions by category and
the type/support edits. Dominant costs:

- **Ownership is not a token rewrite:** `&self`/`&'a str`/`&mut self`/returned
  references become Slime `self`/`str`/`mut self`/view + `take` + `from`
  clauses where needed; owned Rust parameters (`String`) must become `take`;
  `mut self` builders returning `Self` are rejected (`E_MOVE_OUT_OF_BORROW`)
  and must consume/destructure/rebuild; `for &mut` moves to `for mut`; moving
  a matched variant payload needs one consumption path (`E_USE_AFTER_MOVE`);
  nested `self.diagnostics.push(... self.span_from(...))` hits
  `E_ALIAS_CONFLICT`.
- **Missing std surface:** `char::len_utf8`/`is_ascii_*`/`is_whitespace`,
  `str::get(range)`, `.to_owned()`, `u8::from_str_radix`, `u32::from_str_radix`,
  `char::from_u32`, `u32::to_char`, `u8::MAX`, `Option::is_some_and`, iterator
  `take_while`/`filter`/`map`/`collect` on temporaries, `Vec == Vec`, tuple
  struct constructors, `Vec<char>` `.next()` on temporary receivers.
- **Recursive AST derives:** Slime rejects `@derive(Clone, PartialEq)` on the
  64 AST declarations with `E0208` because `Box<T>` / recursive-field shapes
  are not supported by the derive checker. Hand-writing structural
  `Clone`/`PartialEq` over the recursive AST was not attempted; incremental
  tests depend on `Module.clone()` and `assert_eq!(module, ...)`, so they
  cannot run without that rewrite or language change.
- **Macros:** `incremental/relocate.rs` uses `macro_rules! fields` (40 type
  impls) and `macro_rules! variants` (15 enum impls) = **55 generated
  `Relocate::shift` functions**. Slime has no `macro_rules!` equivalent; the
  file fails to parse (`$` -> E0001) and expanding by hand is 55 exhaustive
  matches over every AST field.
- **Parser/format blockers:** checked in `translated/unported/` mechanical
  output and minimised probes (`results/probe_features.json`):
  `static`/`OnceLock` in `Parser::cur` (no static item/OnceLock), `*` deref
  and `Box<T>` field access (`E0306`), `write!`/`writeln!` and
  `std::fmt::Write`, `std::mem::discriminant`/`take`, `std::ops::Range`,
  `format!` with positional args, `macro_rules!`, and 68 parse + 1003
  single-file diagnostics for `parser.rs`; 48 parse + 123 diagnostics for
  `format.rs`. These are real code shapes, not pathological cases: they form
  the crate's core parser/formatter logic.

Probe matrix summary (`results/probe_features.json`, 44 minimised cases):
Slime accepts `Box` recursion without derives, `Box` coercion by value,
`impl Display for X` marker impl, associated consts in `impl`, `for mut`
element mutation, bound `Vec<char>.next()`, doubled-brace strings, `str`
slicing return, `matches!` or-patterns, `take self` builder rebuild. Slime
rejects `Box` field access, recursive `Box` derives, `macro_rules!`, `static`
in fn, `*` deref, `as` cast, `const fn`, `impl Trait` params, tuple-struct
constructor calls, positional `format!`, `write!`, char class methods,
`u32::to_char` (u8 only), `str.get`, `.to_owned()`, `i64.from`, `u8.MAX`,
`OnceLock`, `mut self` returning `Self`, reusing an `Option` after a
by-value `Some` pattern, and single literal `{` in strings.

## Controls

- **Passing control** `sentinel/pass/control.rs` -> translator ->
  `sentinel/translated/control.slime`: `slime check` exits 0; `slime test`
  1 passed / 0 failed unedited (`results/controls.json`). It uses
  `const fn`, `Self`, derive attrs, `match`, `&'static str` from the crate.
- **Failing control** `sentinel/fail/control.slime` (`assert 1 == 2`):
  `slime test` exits 1 with `AssertFailed`; recorded in
  `results/controls.json`. The harness reports failures rather than hiding
  them.
- **Baseline failing control:** mechanical crate output does not check in
  Slime: 166 parse diagnostics across 22 function spans plus type errors;
  `translated/slime` is the partial repaired package, not a claimed full
  translation.

## Costs

- Rust source input: 9,926 lines / 340,582 B across `crates/slime-syntax`.
- Mechanical output: 9,841 lines / 337,624 B (roughly 1:1 line shape before
  any repair).
- Repaired working package: 3,404 lines / 99,425 B including 342-line
  hand-written `diag.slime`; unported mechanical remainder: 6,848 lines /
  249,343 B. Manual repair pass edits: 19 production functions + type-level
  derive removal + 12 helper functions + 6 test/support edits; see
  `results/edits.md`.
- Toolchain build (`cargo build --locked -p slime-cli`, debug, shared target):
  409 s on this machine. Original Rust crate tests: 23 passed in ~0.3 s.
  Translated package tests: 5 passed; VM ~1.6 s, JIT ~59.2 s including 58.6 s
  compile and 38 ms run. Wall-clock repair crafting was roughly two hours; no
  harness timer was used for that figure.

## What is still not true / open risks

- The whole parser crate is not translated and no full-crate Slime test run
  exists: `parser`, `format`, `incremental`, `relocate` (and `Display`/
  `FromStr` in `lib`) are unported; 18 of 23 tests were never translated.
- `translated/slime` has no structural `Clone`/`PartialEq` on AST types;
  correctness is proven only by the 5 inline tests passing on VM and JIT.
  Native, Wasm and GPU were not run for these translated tests.
- `diag.slime` is a hand-written subset (`render_diagnostics_human/json` are
  minimal test-support renderers, not the full `slime-diagnostics` renderer).
- Lexer Unicode whitespace uses a hand-copied Unicode White_Space range table
  in Slime; non-ASCII/error recovery fuzz coverage was not translated, so
  beyond the 5 tests residual risk remains.
- **Second independent reading score is open.** The deterministic 20-function
  packet (`rating/packet.md`), rubric (`rating/rubric.md`) and blank sheets are
  ready; an independent agent/reviewer who did not write the translation must
  fill `rating/score_sheet.json` before reading `baseline/mech/` or `results/`.
  The fallback decision is already forced by the pre-registered survival and
  test numbers; the reading score is additional readability evidence, not a
  gate that could raise survival.
- A42 is not demonstrated and Z01's 90% target remains unproven/open. This
  experiment runs no product feature and does not change any scorecard target.
