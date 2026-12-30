# E09 evidence · Can Rust become readable Slime?

**Status:** submitted experiment, decision recorded: **fallback**.
**Implementation commit:** `00857d3f43332abf054342390cc3099357c3dafa`
(this evidence file is added in the following commit on the same branch).
**Base input snapshot:** `be386d0b9dade3ce6c16d885163c08ee14a66008`
(`v0.1.0/next` at claim).
**Work branch:** `v0.1.0/work/E09-can-rust-become-readable-slime`.

## Deliverable

Recorded under `experiments/v010/e09/` (order-owned path only):

- `protocol.md` — question, pinned inputs, definitions, decision rule and
  controls fixed before translation.
- `README.md` — experiment report: raw numbers, decision, fallback and which
  later orders it changes, costs, controls, limitations.
- `tools/` — deterministic mechanical translator (`translate.py`, rules via
  `--rules`), function/measure scripts (`corpus.py`, `measure.py`,
  `scan_mech.py`), and minimised feature probes (`probe_features.py`).
- `baseline/mech/` — mechanical Rust -> Slime output for all 9 source files
  of `crates/slime-syntax/src` plus `status.json`.
- `translated/slime/` — working Slime package: `diag` (hand-written support
  subset), `token`, `ast`, `fmt_spec`, `lexer`, partial `lib`.
- `translated/unported/` — mechanical output for `parser`, `format`,
  `incremental`, `relocate` (not repaired to a checking state).
- `sentinel/` — passing control, failing assertion control, 44 probe cases.
- `rating/` — deterministic 20-function reading packet, rubric and blank
  score sheets (independent score still open).
- `results/` — raw JSON/text results and hashes.

## Question answer

**No-go for translating existing Rust crates into Slime; use the brief's
fallback:** wrap Rust crates through P05 and move only new code; Z01 keeps
its 90% target open (not lowered).

## Expected result and pre-registered rule

Under 60% of source functions translated without edits -> fallback (P05
wrapper route, Z01 90% target stays open). 60–90% -> conditional no-go;
>=90% with translated tests passing -> go.

## Before and after results

**Before (Rust oracle at base commit):** `cargo test --locked -p slime-syntax`
exits 0: **23 passed, 0 failed** (5 unit tests in `lexer.rs`/`fmt_spec.rs`,
1 `examples_roundtrip`, 4 `formatter`, 4 `incremental`, 9 `parser_suite`).
See `experiments/v010/e09/results/rust_test.txt`.

**Mechanical baseline (before repairs):** `baseline/mech/` emits all 250
source-defined production functions (macro templates excluded) and none of
the 55 macro-generated `Relocate::shift` functions. Single-file Slime checks
produce 166 parse diagnostics touching 22 function spans across the 9 files
(per-file counts in `results/mechanical_check.json`); `parser.rs` has 68
parse errors (11 function spans) and `format.rs` 48 (6 spans), `lexer.rs` 15
(2 spans), `relocate` 35 (`macro_rules!` cannot parse). No macro-generated
functions are emitted.

**After (repaired working Slime package):**

| Metric | Observed |
| --- | ---: |
| Source-defined production functions (raw `fn` items 258 minus 5 inline tests, 1 `cfg(test)` helper, 2 `macro_rules!` templates) | 250 |
| Macro-generated production functions (`fields!` 40 + `variants!` 15) | 55 |
| Effective compiled production functions | 305 |
| Production functions in repaired, checking package | 47 / 250 (18.8% of source; 12.9% of 305 with macro) |
| Functions byte-identical to mechanical output and in checking package | **28 / 305 = 9.18%** |
| Same over source-defined production functions | **28 / 250 = 11.20%** |
| Same over repaired package functions present | **28 / 47 = 59.57%** |
| Functions needing manual edits in repaired package | 19 / 47 (lexer 16, ast 2, fmt_spec 1); see `results/edits.md` |
| Functions not in repaired package | 203 source + 55 macro-generated = 258 / 305 |
| Translated Rust tests passing | **5 / 23** (all 5 translated inline tests; 0 failed; 18 integration tests not translated) |
| Translated package check | `slime check` exit 0, 0 diagnostics |
| Translated package tests | 5 passed / 0 failed on both **VM** and **JIT** |
| Second independent reading score | **open** (packet/rubric/sheets in `rating/`; not scored by builder) |

Every denominator is below the 60% fallback line. The 47-function repaired
subset is itself 59.57%, just under the line; over the whole crate it is
9–11%. `results/measure.json` contains the machine-computed counts and exact
unedited/edited function lists. All measurements link to the base commit and
the built slime binary hash (`results/slime_binary.sha256`,
`results/slime_sources.sha256`).

**Costs:** Rust source input 9,926 lines / 340,582 B; mechanical output 9,841
lines / 337,624 B; repaired package 3,404 lines / 99,425 B (includes 342-line
hand-written `diag.slime`); unported mechanical remainder 6,848 lines /
249,343 B. Debug `slime-cli` build from base commit 409 s. Translated test
runs: VM ~1.6 s; JIT ~59.2 s including 58.6 s compile, 38 ms run. Repair
crafting about two hours wall-clock (not harness-timed).

## Commands run (exact)

Environment: macOS ARM64 (Darwin arm64); `.swarm/env-ssd.sh` sourced per
`.swarm/BUILDER.md`; rustc/cargo 1.99.1, Homebrew Clang/LLD 23.1.8,
Python 3.14.6, Node 25.6.1; slime 0.0.10 debug binary built from the base
commit (`results/tool_versions.txt`, `results/slime_binary.sha256`).

```sh
cargo build --locked -p slime-cli                    # 409 s debug build
SLIME="$CARGO_TARGET_DIR/debug/slime"
cargo test --locked -p slime-syntax                  # 23 passed, 0 failed
python3 experiments/v010/e09/tools/translate.py      # baseline/mech
python3 experiments/v010/e09/tools/measure.py > experiments/v010/e09/results/measure.json
python3 experiments/v010/e09/tools/scan_mech.py "$SLIME" > experiments/v010/e09/results/mechanical_check.json
python3 experiments/v010/e09/tools/probe_features.py "$SLIME" > experiments/v010/e09/results/probe_features.json
$SLIME check experiments/v010/e09/translated/slime --json   # exit 0, []
$SLIME test experiments/v010/e09/translated/slime --no-record           # 5 passed, 0 failed (VM)
$SLIME test experiments/v010/e09/translated/slime --no-record --backend jit  # 5 passed, 0 failed
$SLIME check experiments/v010/e09/sentinel/translated/control.slime --json  # exit 0, []
$SLIME test experiments/v010/e09/sentinel/translated/control.slime --no-record # 1 passed
$SLIME test experiments/v010/e09/sentinel/fail/control.slime --no-record        # exit 1, 0 passed 1 failed
```

Determinism check reran `translate.py` into a temporary directory and
`diff -r` matched `baseline/mech/` byte-for-byte.

## Failing and passing controls

- **Passing control:** `sentinel/pass/control.rs` (constructs taken from the
  crate: `@derive`, `const fn`, `Self`, `match`, `&'static str`) translated
  by the same mechanical translator to `sentinel/translated/control.slime`;
  `slime check` exits 0, `slime test` 1 passed / 0 failed unedited
  (`results/controls.json`). Proves the harness can report a clean yes.
- **Failing control:** `sentinel/fail/control.slime` deliberately asserts
  `1 == 2`; `slime test` exits 1 with `AssertFailed` (0 passed, 1 failed;
  `results/controls.json`) — proves failures are reported, not hidden. The
  mechanical baseline's 166 parse diagnostics/type errors are the real
  failing translation control.
- **Minimised probes:** 44 accepted/rejected cases in
  `results/probe_features.json` with source under `sentinel/probes/`.
  Accepted: recursive `Box` type declarations, `Box` coercion by value,
  marker `impl Display`, associated consts, `for mut` element mutation,
  bound `Vec<char>.next()`, doubled-brace strings, `str` slicing return,
  `matches!` or-patterns, `take self` builder rebuild. Rejected: recursive
  `Box` derives (`E0208`), `Box` field access (`E0306`), `macro_rules!`
  (`E0101`), `static` in fn (`E0101`), `*` deref (`E0101`), `as` cast
  (`E0101`), `const fn` (`E0101`), `impl Trait` params (`E0101`), tuple
  struct constructor (`E0308`), positional `format!`/`write!` (`E0101`),
  char class methods/`u32::to_char`/`str.get`/`.to_owned()`/`b.is_ascii_digit()`
  (`E0310`), `i64.from` (`E0310`), `u8.MAX`-style max absent, `OnceLock`
  (`E0211`), `mut self` returning `Self` (`E_MOVE_OUT_OF_BORROW`), `Option`
  reuse after by-value `Some` pattern (`E_USE_AFTER_MOVE`), single literal
  `{` in string (`E0102`), `Vec == Vec` (`E0405`), temporary
  `.chars().next()` (`E0405`).

## Review gates A01 and A42

- **A01:** translated subset matches the original Rust tests on the 5
  translated inline tests (5/5 VM and JIT); no wrong output observed in the
  translated package. Full-crate correctness is **not** proven: 18 tests
  were not translated, AST `Clone`/`PartialEq` not implemented, and
  `diag.slime` renderers are minimal test-support subsets.
- **A42:** not demonstrated by translation. This experiment supports moving
  one real Rust service only through the P05 wrapper route (or moving new
  code only); record A42 as open and dependent on P05.

## Later orders changed by this decision

- **Z01:** do not assume unattended Rust -> Slime translation of existing
  crates. Take P05 wrappers for existing Rust plus new Slime code; keep the
  90% function target open; resolve documented language gaps (macro
  expansion/declarative macros, recursive `Box` derives, static/OnceLock,
  ownership view/take/from and builders, `*` deref/`Box` field access, char/
  str/std APIs, `as`, byte literals, literal brace escaping) before any
  translator work on a no-macro/no-Box-derive target crate.
- **P05:** becomes the fallback path for existing crates and the enabler for
  A42/A21 evidence.
- **A42:** remains unproven; must be evidenced with P05 wrappers or a new
  Slime service, not this translation.
- **A01:** no new product defect; translated subset correctness limited to 5
  tests; full crate not qualified.
- Z02/Z03/Z05/Y12 inherit Z01's status; no scorecard target or plan entry is
  changed or lowered.

## What is still not true (open items)

- `parser.rs`, `format.rs`, `incremental.rs`, `relocate.rs` and two `lib.rs`
  trait-impl functions (`Display::fmt`, `FromStr::from_str`) are unported;
  the whole parser crate does not compile or run its 18 integration tests in
  Slime, so no full-crate test pass exists.
- AST structural `Clone`/`PartialEq` over recursive `Box` fields is not
  implemented; incremental tests cannot run without it or a language/derive
  change.
- `diag.slime` is a hand-written support subset, not a translation of
  `slime-diagnostics`; diagnostics renderers are minimal.
- Native, Wasm and GPU engines were not exercised for the translated tests
  (VM and JIT only). Unicode whitespace classification was hand-copied into
  a helper; untranslated fuzz/error-recovery tests leave residual risk.
- **Second independent reading score is open.** `rating/packet.md` (20
  deterministic functions), `rating/rubric.md`, `rating/score_sheet.json` and
  `.md` are ready for an independent agent that did not write the
  translation. The reviewer should not read `baseline/mech/` or `results/`
  before scoring. This missing proof is recorded, not fabricated.
- A42 and Z01's 90% target remain open; this experiment counts as evidence
  only, never as a feature.
