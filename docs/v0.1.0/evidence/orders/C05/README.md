# C05 · Prove your own code, one step at a time — Evidence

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

1. **`std/map.slime:27` `erase_index` is not yet proved directly:** `erase_index` lowers cleanly in `slime-verify` (catching `([], 0, 0, false)` `Overflow` at rung 1), but the two passing map targets (`map.erase_index_invariants` and `map.insert_lookup_frame`) prove inline extracted models (`model:std/map.slime`) rather than the full 4-loop body directly. Flagged explicitly for reviewer / coordinator / owner `--missed` decision if full 4-loop direct proof (incl. cyclic empty-bucket termination witness) is required for `C05` acceptance.
2. **`apps/slime_shop/src/lib.slime:93` (`Shop::commit_checkout`) not yet proved:** Uses `take res: Reservation` linear destructuring; `Shop::reserve` (`line 71`), `remaining_after_debit` (`line 123`), `charge_units`, and `checkout_status` are proved directly from disk.
3. **Standalone `slime-verify` crate:** Not yet wired into `slime-cli` or `slime-check` (`L12` / `K02` / `Z03` consume the AST contracts and `slime-verify` library).
4. **Unbounded `Vec.sum()` not modeled in SMT:** `split_cents` parses, round-trips, and formats idempotently; proving arbitrary `Vec.sum()` symbolically returns `unsupported` honestly.
5. **Postcondition replay assertion:** Emitted `PostconditionViolated` tests still emit `assert false` (with escaped diagnostic comment) rather than translating arbitrary ghost `forall`/`old` formulas into runnable Slime assertions.
6. **Live macOS ARM64 `c05_verification_suite` end-to-end re-run:** Host memory throttle (`#840`) paused local Cargo builds during Round 2; Round 2 `.smt2` queries were verified directly with `/opt/homebrew/bin/z3` (`5.5.0`), and the full binary should be re-run end-to-end on macOS ARM64 once host RAM clears.
7. **Platform & quiet-host coverage:** Linux `slime-v010-base` lacks `z3`. Windows x86-64, Linux ARM64, macOS x86-64, quiet-host `<= 2.0%` paired timing, and full `A01` / `A03` campaigns remain open.
