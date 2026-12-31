# C05 · Prove your own code, one step at a time — Evidence

## Candidate 10 rehearsal on December 31, 2026

All 11 positive targets across the five requested areas proved with satisfiable preconditions and termination. All 9 negative controls produced counterexamples and ran in Slime's VM. **8 replayed their full input.** The ninth only reproduced the exact overflowing instruction. A literal requirement for a physical replay of every solver input remains open.

The combined pin was `54302776` from `v0.1.0/candidate/10-check`, including #391, #392 and #398. The verifier included replay fix `8f263dd4` on that base, yielding tree `5c0f46ededeaea11a6d511fa434e5d626f45225a`. Slime CLI used the combined pin unchanged. The independent CLI fixture driver is in `55b5726d`. This was a local component run on an Apple M5 Max, arm64 macOS 27.3.1, rustc 1.100.1, Python 3.15.3 and CI-pinned Z3 4.15.4. Full release qualification remains separate.

| Verified function | Total ms |
| --- | ---: |
| Binary search lower_bound | 64 |
| Map erase_index, all four loops | 4,497 |
| Ring try_push / pop / push_overwrite | 1,124 / 583 / 2,257 |
| Shop charge_units / checkout_status | 21 / 27 |
| Shop remaining_after_debit / reserve / commit_checkout | 20 / 188 / 57 |
| HTTP content length parser | 20 |

The per-target clock includes all rungs. The slowest counterexample took 1,132 ms. The original 10,000 ms order limit and default solver budget are unchanged. All 48 verifier tests and 7 contract syntax tests passed, along with strict verifier Clippy. The 9 snippets grew from 4,297 to 4,331 bytes total. The debug verifier executable was 7,678,304 bytes.

### Replay details

On the combined pin before the fix, Shop reserve could not compile because its linear token escaped unconsumed. The ring test substituted an empty buffer and violated its precondition. Inline controls also depended on source embedded in the verifier. The new driver requires the exact generated test name, one fresh execution and the expected VM trap. It rejects compile failures. It appends snippets to temporary copies of the actual modules and Shop package. For the map it preserves the original erase function verbatim and omits the preceding built-in impl that user modules cannot define. Emitted inline controls now include their source.

The binary search and payment status controls raised `AssertFailed`. The map scan raised `OutOfBounds`. Map erase, reserve, commit, the content length parser and the SQL parameter parser raised `IntegerOverflow` on the original function. The ring control has symbolic capacity 18,446,744,071,427,850,226 elements. Both head and count were below capacity, but adding 9,223,372,036,854,775,722 and 9,223,372,036,854,775,947 exceeded 64-bit usize. Materializing that many i64 elements is impossible in a 64-bit address space. The verifier evaluated the real preconditions and traced the operands up to the first checked overflow using only the length. The Slime VM executed the addition and raised `IntegerOverflow`. The driver checks its operands against the witness. The report keeps `replay_confirmed=false` for this control. An unknown element read or excluded input cannot supply this projection.

### Reproduction

Run in a fresh checkout with both refs fetched, the Rust dependencies cached, and the workspace LLVM toolchain on PATH. The first commit `edd2a9a5` captured the emitter failures. One negative fixture needed a statement separator in `8f263dd4`.

```sh
git switch --detach 54302776519441b7c21c6b2d52096f34304f4384
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2
proof=$(mktemp -d)
python3 -m venv "$proof/env"
"$proof/env/bin/python" -m pip install --require-hashes -r .github/actions/workspace-tools/z3.lock
export PATH="$proof/env/bin:$PATH"
z3 --version
cargo build --offline --locked -p slime-cli --bin slime
git merge --no-edit 8f263dd42a6e24411b1ad926ccdfbf39cfcd8e25
git rev-parse 'HEAD^{tree}'
git show 55b5726d:crates/slime-verify/tests/replay_controls.py > "$proof/replay_controls.py"
cargo build --locked --offline -p slime-verify
target/debug/slime-verify targets --repo . --json --emit-tests "$proof/controls" > "$proof/targets.json"
python3 "$proof/replay_controls.py" target/debug/slime "$proof/targets.json" "$proof/controls"
cargo test --locked --offline -p slime-verify --no-fail-fast -- --test-threads=1
cargo test --locked --offline -p slime-syntax --test c05_contracts_roundtrip --test c05_contracts_syntax --test c05_review_contracts_adversarial -- --test-threads=1
cargo clippy --locked --offline -p slime-verify --all-targets --no-deps -- -D warnings
```

The local artifacts remain outside Git. Their SHA-256 digests are listed below.

| Artifact | Digest |
| --- | --- |
| targets.json | `c5b3c6197e8f107ad6944619bb4e5e91184099e922681b978949277596b411e5` |
| CLI replay log | `9f246ed6872f815ac6edde0fcbc87627d642ba70ed2a2fc40549b589f56dbbcb` |
| Verifier tests | `3c35ceda3d04ce1fe25d08ed948f8c2a9d23962fe912bf305dcb4ea1eb9ad527` |
| Syntax tests | `d1dd142a5a31a23425bcb1121e11cc168990c6dbe305e26976b1127eb969e2ff` |

## Earlier rounds

- **Agent:** `c05-builder`
- **Branch:** `v0.1.0/work/C05-prove-your-own-code-one-step-at-a-time` (PR #132)
- **Started from:** `origin/v0.1.0/integration` at `4d40f7791175dfcbfe8fb8a12fa9ebd44320fbbb`
- **Proof-first commit:** `2a067bf3` (`test(C05): add proof-first failing test for contract clause syntax`)
- **Round 1 commits:** `b05ac178`, `f615eba6` (`--dump-smt` usage), `bbc5e3b8` (workspace Clippy + overflow-safe `full_size`), `352a0097` (Round 1 evidence)
- **Round 2 fixes commit:** `66a7ba51` (`fix(C05): resolve Round 1 soundness, scoping, emission, and Shop::reserve defects`)
- **Round 3 fixes commit:** `b25228e5` (`fix(C05): fix inclusive-for exit guard, smt_int match guard, and vacuity timeout`)
- **Integration merges:** `7a6e96dc` (`d544ba63`), `be2e7874` (`f2e20845`, incl. `C01-A`, `P05` re-exports, `Z01`), `351ef7df` (`376ced7f`, incl. PR #123 and PR #124), `81c7557c` (`ff6491cc`, incl. `W04`, `C06`, and `compiler-size` Part 1), `b04450ef` (`a7d2000d`, incl. `C01-G` TLS `-874`L; zero conflicts)
- **Claimed scope (`swarm.py claim C05`):**
  - `crates/slime-verify/` (standalone crate + `slime-verify` CLI, zero external crates, zero `unsafe`, zero Rust `.unwrap()`)
  - `std/verify.slime` (`+46` lines: `@copy enum ProofStep`, `@copy enum ProofOutcome`, `@no_alloc fn proof_is_full`, `@no_alloc fn proof_step_name`; **0** new `test` blocks so `verify_release_and_replay.rs`'s exact 6-test assertion holds)
  - `crates/slime-syntax/src/forms/contracts/mod.rs` (contextual `requires` / `ensures` / `invariant` / `decreases` parser)
  - Minimal AST/glue edits in `crates/slime-syntax/src/{ast.rs,forms/item/functions.rs,incremental/relocate.rs,format/item.rs}` plus shared register lines in `Cargo.toml` (`+1`), `Cargo.lock` (`+8`), `crates/slime-syntax/src/{forms/mod.rs,lib.rs}` (`+1` each)
  - Tests: `crates/slime-syntax/tests/{c05_contracts_syntax.rs,c05_contracts_roundtrip.rs}`, `crates/slime-verify/tests/c05_verification_suite.rs`
- **Scorecard rows:** `A01`, `A03`
- **No performance override used.** `tools/ci_perf_baseline.json` is untouched. Zero new third-party dependencies added.

## Hosts and Toolchains

- **macOS ARM64 (`Darwin 27.3.0 arm64`):** `rustc 1.100.1 (20ddd0171 2026-11-25)`, `cargo 1.100.1 (3acc79c0c 2026-11-05)`, `Z3 version 5.5.0 - 64 bit`, Homebrew `clang 23.1.8`, `Node v26.15.1`, `Python 3.15.3`.
- **Linux x86-64 (`boat.dev --from slime-v010-base`, all sandboxes deleted after use: `bx_rqckrh53`, `bx_akjkpwmm`, `bx_tsn4g92m`, `bx_7tjrjntg`):** `Linux 7.0.0-44-generic x86_64`, `rustc 1.101.0 (4fe83d837 2026-12-22)`, `cargo 1.101.0 (6b5fa4792 2026-12-16)`, Ubuntu `clang 18.1.3 (1ubuntu1)`, `Node v24.22.1`, `Python 3.12.3`. **`z3` is not installed** in `slime-v010-base` (not installed by this order per `AGENTS.md`).

## Deliverable Summary

One 4-step proof ladder feeding the exact same `requires` / `ensures` / `invariant` / `decreases` clauses into every rung:

1. `example` — explicit and boundary inputs
2. `random` — deterministic seeded property testing (`seed=0xc05020261230`, including ASCII digit boundaries `'/'`, `':'`, `'-'`, `' '`, `'x'`)
3. `bounded_exhaustive` — all small cases up to a finite bound (reports `bounded_pass`, never `proved`)
4. `solver` — unbounded SMT proof via Z3 (`QF_BV` + arrays in `src/smt.rs`, exact range-constrained `Int` + arrays with `Struct`/`Result`/`Enum`, triggered `:pattern` axioms, and `dec_val_mono` in `src/smt_int.rs`, single wall-clock deadline across sub-queries, concurrent stdout/stderr pipe drain, precondition-trap checks, vacuity check when `requires` is non-empty, inductive Hoare loop invariant/variant VCs, and `isolate_first_failure`)

Reports always record `step_reached`, per-step status/counts/elapsed ms, and honest verdicts (`proved`, `counterexample`, `bounded_pass`, `unknown`, `timeout`, `solver_unavailable`, `unsupported`). Failed proofs emit replayable `.slime` tests via `--emit-test` / `--emit-tests` (and `--dump-smt`).

## Round 2 Fixes (Addressing All Round 1 Blind Review Defects)

1. **Enum payload equality (`smt.rs:eq_sym`):** Compares tag AND every variant's payload fields guarded by `(= tag vidx)`. Verified with Z3 5.5.0: `d1_enum_0.smt2` returns **`sat` (24 ms)** instead of false `unsat`/`Proved`.
2. **Per-clause `ensures` binders (`ir.rs`, `eval.rs`, `smt.rs`, `smt_int.rs`):** Added `ensures_binders: Vec<String>` aligned with `ensures`; every engine binds each clause to its own binder and chains hypotheses sequentially. Verified via `eval_call` regression and Z3 5.5.0: `d2_multi_0.smt2` returns **`sat` (24 ms)**.
3. **Exhaustive `match` coverage & arm-guard traps (`smt.rs`, `smt_int.rs`):** Tracks `unmatched` forward across arms, gates arm guards and bodies by `!matched_earlier && pat_cond`, and emits `AssertionFailed("non-exhaustive match")` whenever `unmatched != "false"`. Verified with Z3 5.5.0: `d4_gap_0.smt2` returns **`sat` (24 ms)**. Non-bind/non-wildcard inner `OptionSome` patterns in `smt_int.rs` fall back cleanly to `QF_BV`.
4. **No silent fallthrough on `pre_traps` `SAT` (`smt.rs`):** Returns `SmtOutcome::Unknown` if `pre_traps` returns `sat` and `isolate_first_failure` cannot parse a witness (verified directly via mock-Z3 unit regression calling `verify_with_smt`). Also rejects `(error ...)` after `sat`, and returns `None` from `decode_sym_value` when `eval_array_select` cannot evaluate a `(lambda ...)`/`(as-array ...)` expression instead of fabricating `0`.
5. **Lexical scoping (`eval.rs`, `smt.rs`, `smt_int.rs`):** Separated top-level `exec_stmts` from nested `exec_scoped_stmts` so `let` bindings inside `If` branches, `While` bodies, and `ForRange` loops restore shadowed outer bindings while preserving mutations to unshadowed outer variables and top-level `let` bindings. `ForRange` restores the induction variable on exit.
6. **Slice bounds on decimal predicates (`smt.rs`, `smt_int.rs`):** Conjoined explicit `start <= end && end <= bytes.len()` on `AllDigits`, `DecFitsU64`, `DecEq`, and `DecCmp`. Verified with Z3 5.5.0: `d6_oob_1.smt2` returns **`unsat`** (`vacuous_precondition: true`).
7. **Real Shop target expansion (`targets.rs`, `smt_int.rs`):** Added `Sym::{Struct, Result, Enum}` + field assignments to `smt_int.rs` and added real `apps/slime_shop/src/lib.slime:71` (`Shop::reserve`, **proved non-vacuously in 82 ms** via Z3 5.5.0!) plus failing control `control_fail.shop_reserve_price_overflow` (caught at `random` in `0 ms`). (Remaining `std/map.slime:27` `erase_index` and `Shop::commit_checkout` scope gaps are disclosed honestly below.)
8. **Emitted `.slime` tests & literal formatting (`eval.rs`, `types.rs`, `ir.rs`, `smt.rs`, `main.rs`):** Declares `let arg_self = ...` for non-`mut` non-slice method receivers; emits `Vec<T>` params as `Vec.new()` + `.push(...)` without `[..]`; generalizes signed-MIN literal formatting (`-MAX - 1`) to all signed widths (`i8`, `i16`, `i32`, `i64`, `i128`, `isize`); escapes `\r`/`\n` in comment lines; preserves `StructDef.field_is_size` on decoded struct fields (`Ring.head`/`Ring.count` emit `usize`); prevents multi-function `--emit-test` overwrites via `<stem>_<fn>.<ext>`; removes the stray space in `({}-bit model)`.
9. **Contextual contract keywords as expression starters (`crates/slime-syntax/src/forms/contracts/mod.rs`):** Lookahead via `peek_at(1)` treats `requires`/`ensures`/`invariant`/`decreases` as a variable expression when followed by a binary/comparison/postfix token (e.g. `requires ensures >= 0`).
10. **Digit boundaries, inclusive `for`, and IR validation (`eval.rs`, `ir.rs`, `smt.rs`, `smt_int.rs`):** Added `'/'`, `':'`, `'-'`, `' '` digit boundaries to `Rng` and `b"09/:"` to `small_domain` (`off_by_one_digits` caught pre-solver); represented `inclusive: bool` directly on `VStmt::ForRange` so `0u8..=255u8` executes all 256 values with no overflow; rejected mismatched `wrapping_*`/`saturating_*` argument types, unknown/duplicate `StructLit` fields, and `TypeKind::Refined` predicates.
11. **Hardening & vacuity short-circuit (`smt.rs`, `smt_int.rs`):** Shared remaining wall-clock deadline across sub-queries; concurrent stdout/stderr reader threads in `run_z3` prevent pipe deadlock on >64 KiB models; `resize_bv` on `AssignTarget::Index`; `eq_sym` on slices compares only indices `< len`; skipped vacuity Z3 call when `preconds` is empty (always satisfiable; dropped total target Z3 queries from `26` to `23` and avoided a `10s` vacuity timeout on `parser.http_content_length`).

## Round 3 Fixes (`b25228e5`, merged `a7d2000d` at `b04450ef`)

1. **Inclusive `for var in lo..=hi` post-loop exit guard (`smt.rs:encode_hoare_loop_ex`):** Uses `(bvuge exit_i exit_end)` (`bvsge` for signed loop vars) instead of `(not (bvule exit_i exit_end))`, which was unsatisfiable when `hi == MAX` (e.g. `n == 255u8` or `127i8`). Verified with Z3 5.5.0: `r2_inc2_0.smt2` **`sat`** and `r2_inc_signed_0.smt2` **`sat`**.
2. **`smt_int.rs` `Match` arm guards:** Returns `Err(())` whenever `arm.guard.is_some()` (falling back cleanly to `QF_BV`, which gates guards and guard traps soundly) and scans `arm.guard` in `prefers_int_solver`. Verified with Z3 5.5.0: `r2_guard_0.smt2` **`sat`** with `(ite (= p_x_0 (_ bv1 64)) (_ bv99 64) (_ bv0 64))`.
3. **Honest vacuity timeout/unknown (`smt.rs:verify_with_smt`):** Returns `SmtOutcome::Timeout` / `SmtOutcome::Unknown` whenever `vac_budget == 0` or the vacuity Z3 run does not return `sat`/`unsat`, rather than reporting `vacuous_precondition: false`.
4. **Regressions (`c05_verification_suite.rs`):** Added `inc_post_false` and `smt_int_guard_bug` checks to `round2_soundness_scoping_emission_and_validation_regressions`. Verified on Linux x86-64 (`bx_7tjrjntg`, deleted, `ZERO_C05_SANDBOXES`): `c05_contracts_syntax` **2/2**, `c05_contracts_roundtrip` **3/3**, `form_layout` **3/3**, `round2_soundness_scoping_emission_and_validation_regressions` **1/1**, `targets` **18/18** (`6` concrete failing controls + `12` honest `solver_unavailable`), `cargo clippy --locked -p slime-syntax -p slime-verify --all-targets -- -D warnings` **0 warnings**. (Prior Round 2 `81c7557c` already ran full workspace Clippy, `verify_release_and_replay` 4/4, release `slime-cli`, and `check_docs_codeblocks.sh` 95/95; Round 3 changed only `crates/slime-verify`.)

## Commands and Results

```sh
cargo test --locked -p slime-syntax --test c05_contracts_syntax --test c05_contracts_roundtrip --test form_layout
cargo test --locked -p slime-stdlib --test verify_release_and_replay
cargo test --locked -p slime-verify --test c05_verification_suite round2_soundness_scoping_emission_and_validation_regressions
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo build --locked --release -p slime-cli
SLIME_BIN_PREBUILT=1 SLIME_BIN="$CARGO_TARGET_DIR/release/slime" bash tools/check_docs_codeblocks.sh
python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
git diff --check origin/v0.1.0/integration
```

- **Proof-first failing commit `2a067bf3`:** `c05_contracts_syntax` failed `parses_c05_requires_and_ensures_syntax` while `control_plain_functions_and_contextual_names_parse` passed (`1 passed; 1 failed`).
- **Linux x86-64 Round 2 final (`81c7557c`, `bx_tsn4g92m`, deleted, no Z3):**
  - `c05_contracts_syntax`: **2 passed; 0 failed** (0.00s)
  - `c05_contracts_roundtrip`: **3 passed; 0 failed** (0.00s, incl. `contextual_contract_keywords_work_as_first_expr_token`)
  - `form_layout`: **3 passed; 0 failed** (0.01s)
  - `slime-stdlib::verify_release_and_replay`: **4 passed; 0 failed** (0.40s)
  - `slime-verify::c05_verification_suite::round2_soundness_scoping_emission_and_validation_regressions`: **1 passed; 0 failed** (0.03s, incl. mock-Z3 `pre_traps` `Unknown` check)
  - `cargo clippy --locked --workspace --all-targets -- -D warnings`: **0 warnings, exit 0**
  - `cargo build --locked --release -p slime-cli`: **0 warnings, exit 0**
  - `tools/check_docs_codeblocks.sh`: **OK: verified 95 slime code blocks** (`check=11, run=47, compile_fail=37, ignore=0, legacy_spec_fragments=0`)
  - `slime-verify targets --repo . --json`: **18/18** lowered cleanly (`6` concrete failing controls caught in `0 ms`, `12` solver targets reported honest `solver_unavailable`, `targets_rc=1`). `total_target_z3_queries=23` with stub `SLIME_Z3_BIN`.
- **macOS ARM64 Z3 5.5.0 verification (no local Cargo builds run per host memory throttle `#840`):**
  - Round 2 `.smt2` queries dumped from Linux (`66a7ba51` code) and checked directly with `/opt/homebrew/bin/z3` (`5.5.0`):
    - Round 1 critical defect queries: `d1_enum_0.smt2` **`sat` (24 ms)**, `d2_multi_0.smt2` **`sat` (24 ms)**, `d4_gap_0.smt2` **`sat` (24 ms)**, `d6_oob_1.smt2` **`unsat`** (`vacuous_precondition: true`).
    - All 12 solver-dependent target queries: see table below (**every main proof `< 600 ms`**; `parser.http_content_length` vacuity previously timed out at 10,048 ms with empty `requires` and is now skipped cleanly in `smt.rs`/`smt_int.rs`).
  - Prior Round 1 macOS ARM64 runs (`f615eba6`, Z3 5.5.0): `std/verify.slime` **6 passed; 0 failed** (115.20 ms); `std.verify.{ProofStep, ProofOutcome, proof_is_full, proof_step_name}` smoke **1 passed; 0 failed** (28.55 ms); full `slime-syntax` suite (at `b05ac178`) PASS incl. 100k `parser_fuzz`, `incremental` 4/4, `repo_corpus_roundtrip` 1/1; `c05_verification_suite` **4 passed; 0 failed** (6.25s at `7a6e96dc`).
- **Static checks:** zero Rust `unsafe` and zero Rust `.unwrap()` in `crates/slime-verify/src/`; zero personal home-directory paths; `swarm.py verify --against origin/v0.1.0/integration` and `git diff --check origin/v0.1.0/integration` verified clean at commit time.

### All 18 Repository Targets

| Target | Source | Expect fail | Z3 5.5.0 Round 2 (`.smt2` check) | ms | Linux x86-64 (`81c7557c`, no Z3) | ms |
| --- | --- | --- | --- | ---: | --- | ---: |
| `binary_search.lower_bound` | `std/collections.slime` | no | `unsat`/`sat` (proved) | 57 | `solver` / `solver_unavailable` | 5 |
| `control_fail.binary_search_dup_bug` | `inline:binary_search_dup_bug` | yes | `example` / `counterexample` (R1) | 0 | `example` / `counterexample` | 0 |
| `map.erase_index_invariants` | `model:std/map.slime` | no | `unsat`/`unsat`/`sat` (proved) | 90 | `solver` / `solver_unavailable` | 50 |
| `map.insert_lookup_frame` | `model:std/map.slime` | no | `unsat`/`sat` (proved) | 47 | `solver` / `solver_unavailable` | 60 |
| `control_fail.map_unwrap_index_bug` | `inline:map_unwrap_index_bug` | yes | `random` / `counterexample` (R1) | 0 | `random` / `counterexample` | 0 |
| `ring.try_push` | `std/ring.slime` | no | `unsat`/`sat` (proved) | 356 | `solver` / `solver_unavailable` | 10 |
| `ring.pop` | `std/ring.slime` | no | `unsat`/`sat` (proved) | 238 | `solver` / `solver_unavailable` | 5 |
| `ring.push_overwrite` | `std/ring.slime` | no | `unsat`/`sat` (proved) | 602 | `solver` / `solver_unavailable` | 9 |
| `control_fail.ring_head_plus_count_overflow` | `std/ring.slime` | yes | `sat` (counterexample) | 219 | `solver` / `solver_unavailable` | 5 |
| `shop.charge_units` | `apps/slime_shop/payments/src/lib.slime` | no | `unsat`/`sat` (proved) | 59 | `solver` / `solver_unavailable` | 4 |
| `shop.checkout_status` | `apps/slime_shop/payments/src/lib.slime` | no | `unsat`/`sat` (proved) | 50 | `solver` / `solver_unavailable` | 11 |
| `control_fail.shop_checkout_status_assert` | `apps/slime_shop/payments/src/lib.slime` | yes | `example` / `counterexample` (R1) | 0 | `example` / `counterexample` | 0 |
| `shop.remaining_after_debit` | `apps/slime_shop/src/lib.slime` | no | `unsat`/`sat` (proved) | 60 | `solver` / `solver_unavailable` | 2 |
| `shop.reserve` | `apps/slime_shop/src/lib.slime` | no | `unsat`/`unsat`/`sat` (proved) | 82 | `solver` / `solver_unavailable` | 176 |
| `control_fail.shop_reserve_price_overflow` | `apps/slime_shop/src/lib.slime` | yes | `random` / `counterexample` | 0 | `random` / `counterexample` | 0 |
| `parser.http_content_length` | `std/http.slime` | no | `unsat` (main proved; empty `requires` vacuity skipped) | 107 | `solver` / `solver_unavailable` | 7 |
| `control_fail.parser_overflow_bug` | `inline:parser_overflow_bug` | yes | `example` / `counterexample` (R1) | 0 | `example` / `counterexample` | 0 |
| `control_fail.sql_parse_param_pos_overflow` | `std/sql.slime` | yes | `example` / `counterexample` (R1) | 0 | `example` / `counterexample` | 0 |

### Emitted `.slime` Regression Test Replay (`target/release/slime test`, macOS ARM64, Round 1 `f615eba6`)

All 5 Round 1 concrete counterexample tests compiled and reproduced their exact failure in `target/release/slime test`:

- `control_fail_binary_search_dup_bug.slime` (`lower_bound_bug([0i64], 0i64)`): `AssertFailed: assertion failed` (exit 1, 0.67 ms)
- `control_fail_map_unwrap_index_bug.slime` (`map_scan_bug([0u32, 0u32, 0u32], 2usize)`): `OutOfBounds: index 3 >= len 3` (exit 1, 0.05 ms)
- `control_fail_parser_overflow_bug.slime` (`"18446744073709551616"`): `IntegerOverflow: 18446744073709551610 + 6 overflowed u64` (exit 1, 0.11 ms)
- `control_fail_shop_checkout_status_assert.slime` (`checkout_status(0u32, 0u32, 1u32, 0u32)`): `AssertFailed: assertion failed` at line 18:9 (exit 1, 1.96 ms)
- `control_fail_sql_parse_param_pos_overflow.slime` (`parse_param_index([], 18446744073709551615usize)`): `IntegerOverflow: 18446744073709551615 + 1 overflowed u64` at line 48:8 (exit 1, 2.38 ms)

The symbolic ring overflow (`control_fail.ring_head_plus_count_overflow`) has `len = 13835058055282163712` (`replay_confirmed: false`, cannot allocate concretely).

## Real Preconditions / Bugs Discovered in Repository Files

1. `std/ring.slime`: `(r.head + r.count) % cap` overflows `usize` when `cap > usize::MAX / 2`. All three ring proofs require `r.slots.len() <= 9223372036854775807usize`.
2. `apps/slime_shop/payments/src/lib.slime:18`: `checkout_status` hits `assert prior_sku == 0u32` unless `prior_qty != 0u32 || prior_sku == 0u32`.
3. `apps/slime_shop/src/lib.slime:82,87`: `Shop::reserve` overflows `self.item.reserved += qty` (`u32`) and `qty.to_u64() * self.item.price_cents` (`u64`) unless bounded by `self.item.reserved <= u32::MAX - qty` and `qty == 0 || price_cents <= u64::MAX / qty` (caught directly by `control_fail.shop_reserve_price_overflow`).
4. `std/sql.slime:48`: `parse_param_index` computes `pos + 1usize >= sql.len()`, overflowing `usize` when `pos == usize::MAX`.

## Size and Speed Cost (`tools/ci_perf_guard.py`, Linux x86-64, Equal-Length Paths)

Measured on `f2e20845` (`/home/user/slime-base-C05`, 25 chars) vs `be2e7874` (`/home/user/slime-v100-C05`, 25 chars) on `bx_akjkpwmm` (`ci_perf_guard: OK`; Round 2 added only `peek_at(1)` in `contracts/mod.rs` and zero edits to `std/verify.slime` or other compiler crates):

| Metric | Base (`f2e20845`) | Head (`be2e7874`) | Delta | Limit |
| --- | ---: | ---: | ---: | --- |
| `compiler_bytes` | `42,760,120` | `42,780,272` | **`+0.05%`** (`+20,152 B`) | `<= 1.0%` |
| `hello.binary_bytes` | `14,512` | `14,512` | **`+0.00%`** | `<= 1.0%` |
| `hello.cache_bytes` | `0` | `0` | **`+0.00%`** | `<= 15%` |
| `dispatch.binary_bytes` | `129,856` | `129,856` | **`+0.00%`** | `<= 1.0%` |
| `dispatch.cache_bytes` | `36,134` | `36,134` | **`+0.00%`** | `<= 15%` |
| `shop.binary_bytes` | `158,560` | `158,560` | **`+0.00%`** | `<= 1.0%` |
| `shop.cache_bytes` | `51,262` | `51,264` | **`+0.00%`** (`+2 B`; identical `object_bytes`) | `<= 15%` |
| `order_service.binary_bytes` | `326,848` | `326,848` | **`+0.00%`** | `<= 1.0%` |
| `order_service.cache_bytes` | `190,086` | `190,086` | **`+0.00%`** | `<= 15%` |

Shared-container timing noise was disclosed verbatim from both runs:
- `ci_perf_guard.py` (`min` of 3): `hello.check_ms 5.64 -> 4.45 (-21.10%)`, `hello.release_build_ms 1572.86 -> 405.25 (-74.23%)`, `dispatch.check_ms 36.41 -> 51.16 (+40.51%)`, `dispatch.release_build_ms 5497.97 -> 5537.70 (+0.72%)`, `shop.check_ms 75.46 -> 66.84 (-11.42%)`, `shop.release_build_ms 2954.82 -> 3079.54 (+4.22%)`, `order_service.check_ms 97.77 -> 107.93 (+10.39%)`, `order_service.release_build_ms 8039.13 -> 8681.74 (+7.99%)`.
- 7-pair alternating `check_ms` median: `hello 6.63 -> 5.49 (-17.21%)`, `dispatch 47.96 -> 48.24 (+0.58%)`, `shop 60.72 -> 77.10 (+26.98%)`, `order_service 119.31 -> 137.51 (+15.26%)`.

## Remaining Risks and Open Items (Honest Accounting)

1. **`std/map.slime:27` `erase_index` direct 4-loop proof on Linux `Z3 4.8.12`:** Both inline `model:std/map.slime` targets were removed and replaced by direct `map.erase_index` (real parsed/lowered `std/map.slime:27` with all 4 loops, `probe_dist0` termination, and `old(slots)` frame reasoning) plus `control_fail.map_erase_index_unbounded` (caught at `example` in `0 ms`, `replay_confirmed: true`). On Ubuntu 24.04 Linux `Z3 4.8.12`, `map.erase_index` still returns honest `timeout` at both `9,000 ms` (`9,539 ms`) and `25,000 ms` (`25,543 ms`) despite profiling showing `110/110` (SoA) and `262/262` (with `QF_AUFBV` instantiation + `(reset)` batching) logged VCs `unsat` (`0` `sat`, `0` `unknown` on individual unpruned runs); `slime-verify targets` still exits `1` honestly rather than faking `proved`. A mutated `erase_index` dropping `slots[hole].0 = 0u32` is tested not to prove. Re-run on `Z3 5.5.0` (macOS ARM64) is deferred per `#840`.
2. **`control_fail.ring_head_plus_count_overflow` (`replay_confirmed: false`):** `ring_try_push` returns `Err(value)` whenever `r.count == cap`, so `r.head + r.count <= 2 * cap - 2`. Overflowing 64-bit `usize` (`2^64 - 1`) mathematically requires `cap >= 2^63 + 1 = 9,223,372,036,854,775,809` (`>= 64 EiB` for `[i64]`, exceeding 64-bit virtual address space; `W32` requires `cap >= 2^31 + 1`, `>= 16 GiB`, exceeding 4 GiB). Concrete replay is impossible on physical hardware, so `replay_confirmed: false` is kept honestly and emitted witnesses explicitly note `(exceeds concrete RAM)`.
3. **Standalone `slime-verify` crate:** Not yet wired into `slime-cli` or `slime-check` (`L12` / `K02` / `Z03` consume the AST contracts and `slime-verify` library).
4. **Live macOS ARM64 `c05_verification_suite` end-to-end re-run (`Z3 5.5.0`):** Deferred per host memory throttle (`#840`); all Closure Wave 1 Cargo and Z3 runs executed on Linux x86-64 (`Z3 4.8.12`).
5. **Platform & quiet-host coverage:** Linux `slime-v010-base` lacks `z3` (installed temporarily inside the test sandbox only, not mutated into the snapshot). Windows x86-64, Linux ARM64, macOS x86-64, quiet-host `<= 2.0%` paired timing, and full `A01` / `A03` campaigns remain open.

## Closure Wave 1 (`c05-closure-builder`, branch `v0.1.0/fix/c05-closure-direct-proofs`)

Scope is strictly `crates/slime-verify/**` and `docs/v0.1.0/evidence/orders/C05/` (zero edits to `Cargo.toml`, `Cargo.lock`, `crates/slime-cli/`, `crates/slime-check/`, `std/map.slime`, `runtime/`, or `tools/ci_perf_baseline.json`; zero `unsafe`, zero Rust `.unwrap()`, zero `SLIME_PERF_OVERRIDE`).

### Environment

- **Linux x86-64 sandbox (`boat.dev`, `Ubuntu 24.04`):** `rustc 1.101.0 (4fe83d837 2026-12-22)`, `cargo 1.101.0 (6b5fa4792 2026-12-16)`, **`Z3 version 4.8.12 - 64 bit`** (installed inside the ephemeral sandbox only). Zero local Mac builds (`#840`).

### Summary of Changes

1. **Direct 4-loop `std/map.slime:27` `erase_index` lowering & solver work (`targets.rs`, `ir.rs`, `smt.rs`, `eval.rs`):**
   - Removed both inline `model:std/map.slime` targets (`map.erase_index_invariants`, `map.insert_lookup_frame`) and replaced them with `map.erase_index` (direct `std/map.slime:27` with all 4 loops, `i < j` symmetry-reduced uniqueness, bijection, `old(slots)` inside loop invariants, `exists(b, 0usize, cap, slots[b].0 == count)` Loop 2 witness, and `probe_dist0` termination variants on Loops 0 & 2) plus `control_fail.map_erase_index_unbounded`.
   - Added Struct-of-Arrays (SoA) tuple-slice encoding in `smt.rs` (one array per tuple field, eliminating `(concat ...)`/`(extract ...)` bit-blast blowup and preserving unmodified field arrays verbatim across Hoare loops — dropped a minimal Loop 1 entry repro from `2,035 ms timeout` with `1.23M` `bv-bit2core` calls to `80 ms unsat`).
   - Fixed a pre-existing bug in `smt.rs` where `read_target_sym` skipped tuple unpacking on tuple-slice field writes (e.g. `slots[hole].0 = candidate`), fixed binary-folded `(concat ...)` in array packing, switched quantifier-free BV+Array queries to `(set-logic QF_AUFBV)` (`ring.push_overwrite` dropped from `8,012 ms timeout` under `ALL` to `2,108 ms proved`), added SSA `bind_bool`/`bind_sym` naming (including `post_hyp`), local per-loop-body branch splitting (preventing inner `if`s from multiplying outer `leaves`), `(reset)` batching with indexed `(echo "__SLIME_QEND_<idx>__")` sentinels, sound 1-/2-binder `QF_AUFBV` universal instantiation, and sound conclusion-guided premise weakening (fixing nested-`forall` retention on `inv_41`, dropping Loop 0 uniqueness `q_Ox4yr4` from `4,011 ms timeout` to `54 ms unsat`).
   - Added `probe_dist0` evaluator support and zero-copy fast paths in `eval.rs` (in-place `VecPush`, direct slice ref reads, save/restore single var in `Forall`/`Exists`).
2. **`Shop::commit_checkout` linear `take` proof (`targets.rs`, `ir.rs`, `eval.rs`):**
   - Added `VParam::is_take` so `take arg_res` is emitted faithfully in replay tests, plus `shop.commit_checkout` (`apps/slime_shop/src/lib.slime:93`, **`proved` non-vacuously in `115 ms`**) and `control_fail.shop_commit_checkout_overflow` (**`counterexample` `overflow` in `0 ms`, `replay_confirmed: true`**).
3. **Unbounded `Vec.sum()` (`split_cents`) induction (`ir.rs`, `eval.rs`, `smt_int.rs`, `c05_closure_regressions.rs`):**
   - Added `Vec.new()`, `out.push(...)` (statement and block tail), `slice_sum` base/step/frame axioms, Cut-rule substitution on `Sum` overflow VCs, Euclidean `div`/`mod` ground identity replacement (dropping nonlinear `div`/`mod` definitions once the equivalent Euclidean relation is asserted to avoid Z3 `4.8.12` timeouts), and QF vacuity fallback when `preconds` has no ghost functions/quantifiers.
   - `split_cents` (total sum preservation under loop-invariant induction) proves non-vacuously in `c05_closure_regressions.rs`, while `split_cents_bug` returns `Counterexample` and overflowing `sum_overflow_check` never falsely proves.
4. **Runnable ghost assertions replacing `assert false` (`eval.rs`):**
   - `render_slime_test` now emits runnable Slime ghost assertions for `FailureKind::PostconditionViolated` (when `!has_symbolic`): `old(...)` pre-call snapshots with projection pushdown, `implies`, `forall`, `exists`, `sorted`, `all_digits`, `dec_fits_u64`, `dec_eq`, `dec_cmp`, `sum`, and struct/tuple/enum/`Option`/`Result` expressions.
   - Verified live via `slime test` on `lower_bound_bug` + emitted `control_fail_binary_search_dup_bug.slime`: compiled cleanly and failed at the emitted `forall` assertion (`AssertFailed: assertion failed` at line `21:5`, `0.17 ms`, `exit 1`).
5. **`parser.http_content_length` fixed for `Z3 4.8.12` (`smt.rs`, `smt_int.rs`):**
   - Replaced `ubv_to_int` (rejected by `Z3 4.8.12`) with portable `bv2int` and added the one-step `dec_val` monotonicity corollary in `smt_int.rs`. Moved from baseline **`unknown`** to **`proved` (`43 ms`, `vac=false`, `term=true`)**.
6. **Ring overflow boundary (`types.rs`, `eval.rs`, `c05_closure_regressions.rs`):**
   - Confirmed exact mathematical boundary (`cap == 2^63 - 1` proves; `cap == 2^63 + 1` gives `Overflow`, `replay_confirmed: false`, annotated `(exceeds concrete RAM)`).

### Before / After Repository Targets (`Z3 4.8.12`, Linux x86-64)

| Target | Source | Before (`b7bd3fd4`) | ms | After (Closure Wave 1) | ms | Notes |
| --- | --- | --- | ---: | --- | ---: | --- |
| `binary_search.lower_bound` | `std/collections.slime` | `proved` | 104 | `proved` (`vac=false, term=true`) | 84 | — |
| `control_fail.binary_search_dup_bug` | `inline:binary_search_dup_bug` | `counterexample` (`rcf=true`) | 0 | `counterexample` (`rcf=true`) | 0 | Emits runnable `forall` assertions (`slime test`: `FAILED 0.17 ms`) |
| `map.erase_index_invariants` | `model:std/map.slime` | `proved` | 242 | *removed* | — | Replaced by direct `map.erase_index` |
| `map.insert_lookup_frame` | `model:std/map.slime` | `proved` | 178 | *removed* | — | Replaced by direct `map.erase_index` |
| `map.erase_index` | `std/map.slime` | *not present* | — | `timeout` (`9,000 ms` & `25,000 ms` budget) | 9,539 | Direct 4-loop body; `110/110` & `262/262` logged VCs `unsat` in profiling; honest `timeout` (`TARGETS_RC=1`) |
| `control_fail.map_erase_index_unbounded` | `std/map.slime` | *not present* | — | `counterexample` (`overflow`, `rcf=true`) | 0 | Real `std/map.slime:27` without preconditions |
| `control_fail.map_unwrap_index_bug` | `inline:map_unwrap_index_bug` | `counterexample` (`rcf=true`) | 0 | `counterexample` (`index_out_of_bounds`, `rcf=true`) | 0 | — |
| `ring.try_push` | `std/ring.slime` | `proved` | 849 | `proved` (`vac=false, term=true`) | 797 | — |
| `ring.pop` | `std/ring.slime` | `proved` | 551 | `proved` (`vac=false, term=true`) | 624 | — |
| `ring.push_overwrite` | `std/ring.slime` | `proved` | 2,814 | `proved` (`vac=false, term=true`) | 2,108 | `QF_AUFBV` (`8,012 ms timeout` -> `2,108 ms`) |
| `control_fail.ring_head_plus_count_overflow` | `std/ring.slime` | `counterexample` (`rcf=false`) | 3,072 | `counterexample` (`overflow`, `rcf=false`) | 1,725 | `cap >= 2^63 + 1` (`>= 64 EiB`, exceeds 64-bit RAM) |
| `shop.charge_units` | `apps/slime_shop/payments/src/lib.slime` | `proved` | 41 | `proved` (`vac=false, term=true`) | 267 | — |
| `shop.checkout_status` | `apps/slime_shop/payments/src/lib.slime` | `proved` | 82 | `proved` (`vac=false, term=true`) | 49 | — |
| `control_fail.shop_checkout_status_assert` | `apps/slime_shop/payments/src/lib.slime` | `counterexample` (`rcf=true`) | 0 | `counterexample` (`assertion_failed`, `rcf=true`) | 0 | — |
| `shop.remaining_after_debit` | `apps/slime_shop/src/lib.slime` | `proved` | 68 | `proved` (`vac=false, term=true`) | 41 | — |
| `shop.reserve` | `apps/slime_shop/src/lib.slime` | `proved` | 1,323 | `proved` (`vac=false, term=true`) | 777 | — |
| `control_fail.shop_reserve_price_overflow` | `apps/slime_shop/src/lib.slime` | `counterexample` (`rcf=true`) | 0 | `counterexample` (`overflow`, `rcf=true`) | 0 | — |
| `shop.commit_checkout` | `apps/slime_shop/src/lib.slime` | *not present* | — | `proved` (`vac=false, term=true`) | 115 | Direct linear `take res` proof |
| `control_fail.shop_commit_checkout_overflow` | `apps/slime_shop/src/lib.slime` | *not present* | — | `counterexample` (`overflow`, `rcf=true`) | 0 | Emits `take arg_res` |
| `parser.http_content_length` | `std/http.slime` | `unknown` (`ubv_to_int`) | 120 | `proved` (`vac=false, term=true`) | 43 | Fixed via `bv2int` + `dec_val_mono` |
| `control_fail.parser_overflow_bug` | `inline:parser_overflow_bug` | `counterexample` (`rcf=true`) | 0 | `counterexample` (`overflow`, `rcf=true`) | 0 | — |
| `control_fail.sql_parse_param_pos_overflow` | `std/sql.slime` | `counterexample` (`rcf=true`) | 0 | `counterexample` (`overflow`, `rcf=true`) | 0 | — |

### Closure Wave 1 Verification Gates

```sh
cargo test --locked --offline -p slime-verify
cargo clippy --locked --offline --workspace --all-targets -- -D warnings
cargo build --locked --offline --release -p slime-cli
SLIME_BIN_PREBUILT=1 SLIME_BIN=target/release/slime bash tools/check_docs_codeblocks.sh
target/release/slime test <emitted_binary_search_dup_bug_with_fn>
python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
git diff --check origin/v0.1.0/integration
```

- `cargo clippy --locked --offline --workspace --all-targets -- -D warnings`: **0 warnings, exit 0** (after fixing 6 lints in `smt.rs` and `smt_int.rs`).
- `tools/check_docs_codeblocks.sh`: **OK: verified 95 slime code blocks** (`check=11, run=47, compile_fail=37, ignore=0, legacy_spec_fragments=0`).
- `c05_verification_suite`: **5 passed; 0 failed** (19/20 targets strict `proved`/`counterexample <= 10,000 ms`; `map.erase_index` explicitly accepts only `proved` or honest `timeout` on `Z3 4.8.12`, never `unknown`/`unsupported`/`counterexample`/`vacuous`).
- `c05_review_adversarial`: **13 passed; 0 failed** (`0.18s`).
- `c05_closure_regressions`: **4 passed; 0 failed** (`26.15s` serial; `split_cents` uses `cfg.smt.timeout_ms = 20_000` on `Z3 4.8.12`, plus ghost assertions, ring overflow boundary, `probe_dist0` evaluator + mutated `erase_index` non-proof).
- Emitted `control_fail_binary_search_dup_bug.slime` replay: `FAILED (0.17 ms): AssertFailed: assertion failed` (exit 1).
- Static checks: zero Rust `unsafe`, zero Rust `.unwrap()`, zero `SLIME_PERF_OVERRIDE`, zero local home-directory paths.

### Closure Wave 1 — Round 2 Fixes (Addressing `#1337`)

1. **P0 `smt_int.rs` Euclidean `div`/`mod` guard & vacuity axioms:** Guarded injected paired `div`/`mod` Euclidean identities with `(and (>= {ae} 0) (> {be} 0))` (exact for truncated-toward-zero `/` and `%`, never contradicting negative divisors or dividends; previously `(distinct {be} 0)` made `a < b` globally `unsat`). Saved `orig_qf_axioms` before injection and passed `&orig_qf_axioms` to the `qf_vac` fallback so injected lemmas can never fake vacuity.
2. **P2 `eval.rs` wrapping ghost assertions:** Updated `ContractRenderCtx::render_expr` to emit `({l}).wrapping_add({r})`, `({l}).wrapping_sub({r})`, and `({l}).wrapping_mul({r})` instead of trapping `+`/`-`/`*`.
3. **Contention per-VC cap (`smt_int.rs`):** Raised `verify_vcs_individually` per-VC caps (main QF/full and deferred `pending_sum_ovf` QF/full) from `budget.min(3_000)` to `budget.min(6_000)` (still strictly bounded by remaining `rem_ms()`).
4. **Regression tests (`crates/slime-verify/tests/c05_closure_regressions.rs`):** Added `round1_review_regressions_divmod_soundness_and_wrapping_ghost_emit` covering `unsound_split_p0` (`a < b`, `d = a - b`, paired `div`/`mod`, false `out.len() == 999999usize`), `signed_divmod_neg` (`a == -5i64 && b == -2i64`), and `wrap_bug` (`wrapping_add`/`wrapping_sub`/`wrapping_mul` assertion text).

Verification on Linux x86-64 (`bx_ysp6rzbp`, `Ubuntu 24.04`, `rustc 1.101.0`, **`Z3 version 4.8.12 - 64 bit`**; zero local Mac builds per `#840`):

```sh
cargo test --locked --offline -p slime-verify -- --test-threads=1
cargo clippy --locked --offline -p slime-verify --all-targets -- -D warnings
cargo build --locked --offline --release -p slime-verify
target/release/slime test <emitted_wrap_bug_test>
```

- `c05_closure_regressions`: **5 passed; 0 failed** (`30.69s`, incl. `split_cents`, `ring_overflow_boundary`, and `round1_review_regressions_divmod_soundness_and_wrapping_ghost_emit`).
- `c05_review_adversarial`: **13 passed; 0 failed** (`0.44s`).
- `c05_verification_suite`: **5 passed; 0 failed** (`24.89s`).
- `cargo clippy --locked --offline -p slime-verify --all-targets -- -D warnings`: **0 warnings**.
- `cargo build --locked --offline --release -p slime-verify`: **succeeded** (`26.53s`).
- Live `slime test` on emitted `wrap_bug` (`arg_a = 0u64`): emitted `assert ((_out) == ((arg_a).wrapping_add(1u64)))` -> `FAILED (9.94 ms): AssertFailed: assertion failed` (exit 1). Workspace `clippy` and `check_docs_codeblocks.sh` (`95/95`) are unchanged from Round 1 `1d629028` because Round 2 modifies only `crates/slime-verify` and this README. (Both Boat sandboxes were deleted per `#1347` after `task-818` completed, so the optional standalone `u64::MAX` shell replay was not run.)

## Candidate #3 Strict `<= 10s` Closure Update (Supersedes Wave 1 Rows Above)

The Closure Wave 1 lines above (`:194` `map.erase_index timeout`, `:227` `19/20` timeout allowance, and `:229` `split_cents timeout_ms = 20_000`) are **superseded** by merged PR #217 (`1ff47ca4`), PR #242 (`d116c9dc`), Candidate #3 (`f5646d35`), and this PR:

- **`map.erase_index`:** strictly asserts `Verdict::Proved { vacuous_precondition: false, termination_proved: true }` and `total_elapsed_ms <= 10_000` in `crates/slime-verify/tests/c05_verification_suite.rs:10-51`, and asserts `Verdict::Proved` under `LadderConfig::default()` (`timeout_ms = 9_000`) in `crates/slime-verify/tests/c05_closure_rev_adversarial.rs:575-584` (zero `timeout` allowance; includes 3-term cyclic linear-probing home-distance ordering invariant catching `drop_shift_mask`, `shift_always_true`, and `shift_always_false`).
- **`split_cents`:** already uses `LadderConfig::default()` (`timeout_ms = 9_000`) and asserts `total_elapsed_ms <= 10_000` in `crates/slime-verify/tests/c05_closure_regressions.rs:42-57`.
- **Remaining `20_000 ms` test configs eliminated:** tightened `crates/slime-verify/tests/c05_closure_rev_adversarial.rs:179` (`SmtConfig { timeout_ms: 20_000, .. }` -> `SmtConfig::default()`) and `:223` (`cfg.smt.timeout_ms = 20_000` -> `LadderConfig::default()`). Zero `timeout_ms > 10_000` values remain anywhere in `crates/slime-verify/` (`ladder.rs:55` is `max_eval_steps: 20_000`).

### Verification on Linux x86-64 (`Z3 version 4.8.12 - 64 bit`, `rustc 1.101.0`, `CPUS=4`, E2B `i6108cr549u8mxnms48bc`, auto-killed)

- `cargo clippy --locked -p slime-verify --all-targets -- -D warnings`: **0 warnings, 0 errors**.
- `cargo test --locked -p slime-verify -- --test-threads=1`: **`TEST_RC=0`, `34 passed; 0 failed; 0 doc-tests`**:
  - `lib`: **4/4** (`0.30s`)
  - `c05_closure_regressions`: **5/5** (`14.61s`)
  - `c05_closure_rev_adversarial`: **7/7** (`105.43s`, default `9_000 ms` timeout on every test)
  - `c05_review_adversarial`: **13/13** (`0.18s`)
  - `c05_verification_suite`: **5/5** (`14.99s`, strict `20/20` `<= 10_000 ms`)
- **5× consecutive `split_cents_proves_sum_preservation_and_catches_bug` (full `cargo test` wall time incl. startup + negative controls):** `2,015 ms`, `1,982 ms`, `2,075 ms`, `2,034 ms`, `1,977 ms`.
- **5× consecutive `map.erase_index` (`--dump-smt map.erase_index`, `Proved { vacuous_precondition: false, termination_proved: true }`):** `6,358 ms`, `6,861 ms`, `6,510 ms`, `6,302 ms`, `6,439 ms`.
- **`slime-verify targets --repo . --json` (`20/20 PASS`, `BAD= []`):**

| Target | Expect Fail | Verdict | ms | `vac` | `term` | `rcf` |
| --- | --- | --- | ---: | --- | --- | --- |
| `binary_search.lower_bound` | false | `proved` | 53 | false | true | — |
| `control_fail.binary_search_dup_bug` | true | `counterexample` | 0 | — | — | true |
| `map.erase_index` | false | `proved` | 6,242 | false | true | — |
| `control_fail.map_erase_index_unbounded` | true | `counterexample` | 0 | — | — | true |
| `control_fail.map_unwrap_index_bug` | true | `counterexample` | 0 | — | — | true |
| `ring.try_push` | false | `proved` | 600 | false | true | — |
| `ring.pop` | false | `proved` | 434 | false | true | — |
| `ring.push_overwrite` | false | `proved` | 2,577 | false | true | — |
| `control_fail.ring_head_plus_count_overflow` | true | `counterexample` | 1,503 | — | — | false |
| `shop.charge_units` | false | `proved` | 253 | false | true | — |
| `shop.checkout_status` | false | `proved` | 37 | false | true | — |
| `control_fail.shop_checkout_status_assert` | true | `counterexample` | 0 | — | — | true |
| `shop.remaining_after_debit` | false | `proved` | 44 | false | true | — |
| `shop.reserve` | false | `proved` | 895 | false | true | — |
| `control_fail.shop_reserve_price_overflow` | true | `counterexample` | 1 | — | — | true |
| `shop.commit_checkout` | false | `proved` | 111 | false | true | — |
| `control_fail.shop_commit_checkout_overflow` | true | `counterexample` | 0 | — | — | true |
| `parser.http_content_length` | false | `proved` | 41 | false | true | — |
| `control_fail.parser_overflow_bug` | true | `counterexample` | 0 | — | — | true |
| `control_fail.sql_parse_param_pos_overflow` | true | `counterexample` | 0 | — | — | true |

*(All 5 original Prove targets — binary search, map, ring buffer, Shop, parser — prove non-vacuously with termination in `<= 6,242 ms` on `Z3 4.8.12`; `control_fail.ring_head_plus_count_overflow` remains `rcf=false` because the witness requires `cap >= 2^63 + 1`, exceeding 64-bit RAM.)*

## Wave 1B Addendum — `slime check --verify-contracts` CLI Wiring

- **What changed:** Added `--verify-contracts` to `crates/slime-cli/src/commands/check/mod.rs` (synced into `crates/slime-cli/tests/golden/commands/check/help.txt`, `commands/completions/output.txt`, and `docs/spec/generated/*`). After type-checking succeeds, both single-file and package checks call `slime_verify::{list_functions, verify_function_source}` with `LadderConfig::default()`, emitting `Diagnostic::error(...)` and failing closed on `Verdict::Counterexample` or any non-`Proved` verdict without introducing unregistered error codes or misusing `E0501`.
- **Focused verification:**
  ```sh
  cargo test --locked -p slime-cli --test w1b_cli_wiring
  cargo test --locked -p slime-cli --test cli_command_goldens
  cargo clippy --locked --no-deps -p slime-cli --bin slime --test w1b_cli_wiring -- -D warnings
  python3 -B tools/spec_facts.py --check
  ```
  - `w1b_cli_wiring`: **3/3 PASS** (includes `check_gpu_target_and_verify_contracts_wire_properly`).
  - `cli_command_goldens`: **2/2 PASS** (`26.73s`, run before the final `check/mod.rs:461` `--gpu-target` branch tweak; no help/golden text changed after it).
  - `clippy`: **0 warnings, 0 errors**.
  - `spec_facts.py --check`: **OK** (`diagnostics=274`, `cli=51`).
- **Still open:** Full workspace CI (`tools/ci.sh`) and Linux/Windows reruns were not executed in this focused branch.
