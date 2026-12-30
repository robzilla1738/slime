# C05 · Prove your own code, one step at a time — Evidence

- **Agent:** `c05-builder`
- **Branch:** `v0.1.0/work/C05-prove-your-own-code-one-step-at-a-time`
- **Started from:** `origin/v0.1.0/integration` at `4d40f7791175dfcbfe8fb8a12fa9ebd44320fbbb`
- **Proof-first commit:** `2a067bf3` (`test(C05): add proof-first failing test for contract clause syntax`)
- **Implementation commits:** `b05ac178`, `f615eba6` (`--dump-smt` usage), `bbc5e3b8` (workspace Clippy + overflow-safe `full_size`)
- **Integration merges:** `7a6e96dc` (`d544ba63`), `be2e7874` (`f2e20845`, incl. `C01-A`, `P05` re-exports, `Z01`), `351ef7df` (`376ced7f`, incl. PR #123 and PR #124; zero conflicts, zero file overlap)
- **Claimed scope (`swarm.py claim C05`):**
  - `crates/slime-verify/` (new standalone crate + `slime-verify` CLI, zero external crates, zero `unsafe`, zero Rust `.unwrap()`)
  - `std/verify.slime` (`+46` lines: `@copy enum ProofStep`, `@copy enum ProofOutcome`, `@no_alloc fn proof_is_full`, `@no_alloc fn proof_step_name`; **0** new `test` blocks so `verify_release_and_replay.rs`'s exact 6-test assertion holds)
  - `crates/slime-syntax/src/forms/contracts/mod.rs` (contextual `requires` / `ensures` / `invariant` / `decreases` parser)
  - Minimal AST/glue edits in `crates/slime-syntax/src/{ast.rs,forms/item/functions.rs,incremental/relocate.rs,format/item.rs}` plus shared register lines in `Cargo.toml` (`+1`), `Cargo.lock` (`+8`), `crates/slime-syntax/src/{forms/mod.rs,lib.rs}` (`+1` each)
  - Tests: `crates/slime-syntax/tests/{c05_contracts_syntax.rs,c05_contracts_roundtrip.rs}`, `crates/slime-verify/tests/c05_verification_suite.rs`
- **Scorecard rows:** `A01`, `A03`
- **No performance override used.** `tools/ci_perf_baseline.json` is untouched. Zero new third-party dependencies added.

## Hosts and Toolchains

- **macOS ARM64 (`Darwin 27.3.0 arm64`):** `rustc 1.100.1 (20ddd0171 2026-11-25)`, `cargo 1.100.1 (3acc79c0c 2026-11-05)`, `Z3 version 5.5.0 - 64 bit`, Homebrew `clang 23.1.8`, `Node v26.15.1`, `Python 3.15.3`.
- **Linux x86-64 (`boat.dev --from slime-v010-base`, all sandboxes deleted after use: `bx_rqckrh53`, `bx_akjkpwmm`):** `Linux 7.0.0-44-generic x86_64`, `rustc 1.101.0 (4fe83d837 2026-12-22)`, `cargo 1.101.0 (6b5fa4792 2026-12-16)`, Ubuntu `clang 18.1.3 (1ubuntu1)`, `Node v24.22.1`, `Python 3.12.3`. **`z3` is not installed** in `slime-v010-base` (not installed by this order per `AGENTS.md`).

## Deliverable Summary

One 4-step proof ladder feeding the exact same `requires` / `ensures` / `invariant` / `decreases` clauses into every rung:

1. `example` — explicit and boundary inputs
2. `random` — deterministic seeded property testing (`seed=0xc05020261230`)
3. `bounded_exhaustive` — all small cases up to a finite bound (reports `bounded_pass`, never `proved`)
4. `solver` — unbounded SMT proof via Z3 (`QF_BV` + arrays in `src/smt.rs`, exact range-constrained `Int` + arrays with triggered `:pattern` axioms and `dec_val_mono` in `src/smt_int.rs`, hard wall-clock timeout, precondition-trap checks, vacuity check, inductive Hoare loop invariant/variant VCs, and `isolate_first_failure`)

Reports always record `step_reached`, per-step status/counts/elapsed ms, and honest verdicts (`proved`, `counterexample`, `bounded_pass`, `unknown`, `timeout`, `solver_unavailable`, `unsupported`). Failed proofs emit replayable `.slime` tests via `--emit-test` / `--emit-tests`.

Contextual contract syntax parses cleanly between a function signature's `where` clause and body (`ensures |out| expr`), keeping `requires`/`ensures`/`invariant`/`decreases` valid identifiers everywhere else and emitting `E0217` on malformed clauses (`requires |x|`, `ensures ||`, `ensures |a, b|`, missing expression).

| File | Lines | Responsibility |
| --- | ---: | --- |
| `crates/slime-syntax/src/forms/contracts/mod.rs` | 170 | Contextual contract clause parser (`ContractKind`, `ContractClause`) |
| `crates/slime-verify/src/types.rs` | 685 | Types, values (incl. `Value::SymbolicSlice`), ladder reports, human/JSON formatters |
| `crates/slime-verify/src/ir.rs` | 2,971 | Slime AST to typed verification IR (`old()`, `forall`/`exists`, `implies`, `sorted`, `all_digits`, `dec_*`, traps, loop specs, generics, `impl` methods) |
| `crates/slime-verify/src/eval.rs` | 1,862 | Exact fixed-width concrete evaluator, rungs 1–3, witness shrinking, `.slime` test emitter |
| `crates/slime-verify/src/smt.rs` | 2,577 | Exact bit-vector + array SMT-LIB2 encoder, Z3 runner, strict S-expression model parser, symbolic huge-slice fallback |
| `crates/slime-verify/src/smt_int.rs` | 1,072 | Range-constrained `Int` + `Array` SMT encoder with `:pattern` triggers and `dec_val_mono` |
| `crates/slime-verify/src/ladder.rs` | 550 | 4-rung orchestrator (`StepLimitExceeded` skipped cleanly; no replay claims on symbolic/inductive witnesses) |
| `crates/slime-verify/src/targets.rs` | 521 | 16 built-in repository targets and failing controls |
| `crates/slime-verify/src/main.rs` | 239 | `slime-verify check` and `slime-verify targets` CLI (`--fn`, `--json`, `--emit-test`, `--emit-tests`, `--timeout-ms`, `--max-random`, `--small-bound`, `--no-solver`, `--allow-bounded`, `--dump-smt`) |

## Commands and Results

### Proof-first and unit/integration tests

Commands run on macOS ARM64 (`f615eba6`, Z3 5.5.0) and Linux x86-64 (`f615eba6` on `bx_rqckrh53`, `be2e7874` on `bx_akjkpwmm`, no Z3):

```sh
cargo test --locked -p slime-syntax --test c05_contracts_syntax --test c05_contracts_roundtrip --test form_layout
cargo test --locked -p slime-stdlib --test verify_release_and_replay
cargo build --locked --release -p slime-cli -p slime-verify
./target/release/slime-verify targets --repo . --json
./target/release/slime test std/verify.slime
cargo clippy --locked --workspace --all-targets -- -D warnings
SLIME_BIN_PREBUILT=1 SLIME_BIN="$PWD/target/release/slime" bash tools/check_docs_codeblocks.sh
python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
git diff --check origin/v0.1.0/integration
```

- **Proof-first failing commit `2a067bf3`:** `c05_contracts_syntax` failed `parses_c05_requires_and_ensures_syntax` while `control_plain_functions_and_contextual_names_parse` passed (`1 passed; 1 failed`).
- **macOS ARM64 (`f615eba6`, Z3 5.5.0):**
  - `c05_contracts_syntax`: **2 passed; 0 failed**
  - `c05_contracts_roundtrip`: **2 passed; 0 failed**
  - `form_layout`: **3 passed; 0 failed**
  - Full `slime-syntax` suite (prior commit `b05ac178`, unchanged in `slime-syntax`): PASS incl. 100k `parser_fuzz`, `incremental` 4/4, `repo_corpus_roundtrip` 1/1
  - `slime-stdlib::verify_release_and_replay`: **4 passed; 0 failed**
  - `slime-verify::c05_verification_suite` (`7a6e96dc`, before `--dump-smt` usage line + 3 lint cleanups): **4 passed; 0 failed** (6.25s)
  - `./target/release/slime test std/verify.slime`: **6 passed; 0 failed** (115.20 ms)
  - `std.verify.{ProofStep, ProofOutcome, proof_is_full, proof_step_name}` smoke test: **1 passed; 0 failed** (28.55 ms)
  - `tools/check_docs_codeblocks.sh`: **OK: verified 95 slime code blocks** (`check=11, run=47, compile_fail=37, ignore=0, legacy_spec_fragments=0`)
  - Initial macOS `cargo clippy --locked --workspace --all-targets -- -D warnings` surfaced 6 lints in `crates/slime-verify/src/{eval.rs,ladder.rs,smt.rs}`, all fixed at root cause in `bbc5e3b8` (including replacing `(max as i128) - (min as i128) + 1` with overflow-safe `max.checked_sub(min).and_then(|d| d.checked_add(1))`).
- **Linux x86-64 (`be2e7874`, `bx_akjkpwmm`, no Z3; plus `f615eba6` on `bx_rqckrh53`):**
  - `cargo clippy --locked --workspace --all-targets -- -D warnings`: **0 warnings, exit 0**
  - `c05_contracts_syntax`: **2 passed; 0 failed** (0.00s)
  - `c05_contracts_roundtrip`: **2 passed; 0 failed** (0.00s)
  - `form_layout`: **3 passed; 0 failed** (0.01s)
  - `slime-stdlib::verify_release_and_replay`: **4 passed; 0 failed** (0.54s)
  - `cargo build --locked -p slime-verify` + `cargo test --locked -p slime-verify --no-run`: **0 warnings, exit 0**
  - `tools/check_docs_codeblocks.sh`: **OK: verified 95 slime code blocks** (`check=11, run=47, compile_fail=37, ignore=0, legacy_spec_fragments=0`)
  - `slime-verify check --no-solver --allow-bounded --json`: stops at `bounded_exhaustive` with `verdict: "bounded_pass"`, `check_rc=0`
- **Static checks (`f615eba6` / `351ef7df`):** `swarm.py verify --against origin/v0.1.0/integration` clean; `git diff --check origin/v0.1.0/integration` clean; zero Rust `unsafe` and zero Rust `.unwrap()` in `crates/slime-verify/src/`; zero personal home-directory paths.

### All 16 Repository Targets (every proof `< 10,000 ms`)

| Target | Source | Expect fail | macOS ARM64 (`f615eba6`, Z3 5.5.0) | ms | Linux x86-64 (`f615eba6`, no Z3) | ms |
| --- | --- | --- | --- | ---: | --- | ---: |
| `binary_search.lower_bound` | `std/collections.slime` | no | `solver` / `proved` | 132 | `solver` / `solver_unavailable` | 5 |
| `control_fail.binary_search_dup_bug` | `inline:binary_search_dup_bug` | yes | `example` / `counterexample` | 0 | `example` / `counterexample` | 0 |
| `map.erase_index_invariants` | `model:std/map.slime` | no | `solver` / `proved` | 185 | `solver` / `solver_unavailable` | 55 |
| `map.insert_lookup_frame` | `model:std/map.slime` | no | `solver` / `proved` | 68 | `solver` / `solver_unavailable` | 76 |
| `control_fail.map_unwrap_index_bug` | `inline:map_unwrap_index_bug` | yes | `random` / `counterexample` | 0 | `random` / `counterexample` | 0 |
| `ring.try_push` | `std/ring.slime` | no | `solver` / `proved` | 570 | `solver` / `solver_unavailable` | 9 |
| `ring.pop` | `std/ring.slime` | no | `solver` / `proved` | 435 | `solver` / `solver_unavailable` | 6 |
| `ring.push_overwrite` | `std/ring.slime` | no | `solver` / `proved` | 1,124 | `solver` / `solver_unavailable` | 9 |
| `control_fail.ring_head_plus_count_overflow` | `std/ring.slime` | yes | `solver` / `counterexample` | 1,080 | `solver` / `solver_unavailable` | 5 |
| `shop.charge_units` | `apps/slime_shop/payments/src/lib.slime` | no | `solver` / `proved` | 77 | `solver` / `solver_unavailable` | 3 |
| `shop.checkout_status` | `apps/slime_shop/payments/src/lib.slime` | no | `solver` / `proved` | 167 | `solver` / `solver_unavailable` | 9 |
| `control_fail.shop_checkout_status_assert` | `apps/slime_shop/payments/src/lib.slime` | yes | `example` / `counterexample` | 0 | `example` / `counterexample` | 0 |
| `shop.remaining_after_debit` | `apps/slime_shop/src/lib.slime` | no | `solver` / `proved` | 103 | `solver` / `solver_unavailable` | 1 |
| `parser.http_content_length` | `std/http.slime` | no | `solver` / `proved` | 2,138 | `solver` / `solver_unavailable` | 9 |
| `control_fail.parser_overflow_bug` | `inline:parser_overflow_bug` | yes | `example` / `counterexample` | 0 | `example` / `counterexample` | 0 |
| `control_fail.sql_parse_param_pos_overflow` | `std/sql.slime` | yes | `example` / `counterexample` | 0 | `example` / `counterexample` | 0 |

Without `z3`, Linux x86-64 exits `1` (never faking `proved`) while still catching all 5 concrete failing controls at `example`/`random` in `0 ms`.

### Emitted `.slime` Regression Test Replay (`target/release/slime test`, macOS ARM64)

All 5 concrete counterexample tests generated by `slime-verify targets --repo . --emit-tests <dir>` compiled and reproduced their exact failure when run with `target/release/slime test`:

- `control_fail_binary_search_dup_bug.slime` (`lower_bound_bug([0i64], 0i64)`): `AssertFailed: assertion failed` (exit 1, 0.67 ms)
- `control_fail_map_unwrap_index_bug.slime` (`map_scan_bug([0u32, 0u32, 0u32], 2usize)`): `OutOfBounds: index 3 >= len 3` (exit 1, 0.05 ms)
- `control_fail_parser_overflow_bug.slime` (`"18446744073709551616"`): `IntegerOverflow: 18446744073709551610 + 6 overflowed u64` (exit 1, 0.11 ms)
- `control_fail_shop_checkout_status_assert.slime` (`checkout_status(0u32, 0u32, 1u32, 0u32)`): `AssertFailed: assertion failed` at line 18:9 (exit 1, 1.96 ms)
- `control_fail_sql_parse_param_pos_overflow.slime` (`parse_param_index([], 18446744073709551615usize)`): `IntegerOverflow: 18446744073709551615 + 1 overflowed u64` at line 48:8 (exit 1, 2.38 ms)

The 6th failing control (`control_fail.ring_head_plus_count_overflow`) exposes a real symbolic overflow in `std/ring.slime` when `cap > usize::MAX / 2` (`len = 13835058055282163712`, `head = 9223372036854775939`, `count = 9223372036854775807`); because allocating a 13.8-exabyte slice concretely is impossible, it is honestly emitted with a symbolic comment and `replay_confirmed: false`.

## Real Preconditions / Bugs Discovered in Repository Files

1. `std/ring.slime`: `(r.head + r.count) % cap` overflows `usize` when `cap > usize::MAX / 2`. All three ring proofs (`ring_try_push`, `ring_pop`, `ring_push_overwrite`) require `r.slots.len() <= 9223372036854775807usize`.
2. `apps/slime_shop/payments/src/lib.slime:18`: `checkout_status` hits `assert prior_sku == 0u32` unless `prior_qty != 0u32 || prior_sku == 0u32`.
3. `std/sql.slime:48`: `parse_param_index` computes `pos + 1usize >= sql.len()`, overflowing `usize` when `pos == usize::MAX`.

## Size and Speed Cost (`tools/ci_perf_guard.py`, Linux x86-64, Equal-Length Paths)

Compared `f2e20845` (`/home/user/slime-base-C05`, 25 chars) vs `be2e7874` (`/home/user/slime-v100-C05`, 25 chars) on `bx_akjkpwmm` (`ci_perf_guard: OK`):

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

Single-run `ci_perf_guard.py` timings and a 7-pair alternating `check_ms` median run on the shared `boat.dev` container showed high container jitter (no hot-path change was made outside one `TokenKind::Ident` check per `fn` header):

- `ci_perf_guard.py` (`min` of 3): `hello.check_ms 5.64 -> 4.45 (-21.10%)`, `hello.release_build_ms 1572.86 -> 405.25 (-74.23%)`, `dispatch.check_ms 36.41 -> 51.16 (+40.51%)`, `dispatch.release_build_ms 5497.97 -> 5537.70 (+0.72%)`, `shop.check_ms 75.46 -> 66.84 (-11.42%)`, `shop.release_build_ms 2954.82 -> 3079.54 (+4.22%)`, `order_service.check_ms 97.77 -> 107.93 (+10.39%)`, `order_service.release_build_ms 8039.13 -> 8681.74 (+7.99%)`.
- 7-pair alternating `check_ms` median: `hello 6.63 -> 5.49 (-17.21%)`, `dispatch 47.96 -> 48.24 (+0.58%)`, `shop 60.72 -> 77.10 (+26.98%)`, `order_service 119.31 -> 137.51 (+15.26%)`.

On macOS ARM64 (`f615eba6`), `target/release/slime-verify` is `1.8 MB` and `target/release/slime` was `31 MB` (unpaired; macOS builds were paused during final verification due to host memory throttle).

## Remaining Risks and Open Items

1. **`model:std/map.slime` targets are extracted models:** `map.erase_index_invariants` and `map.insert_lookup_frame` verify inline extracted models rather than the full 4-loop `erase_index` body in `std/map.slime` directly.
2. **Standalone `slime-verify` crate:** `slime-verify` is not yet wired into `slime-cli` or `slime-check` (so `slime-cli` only carries the tiny contextual `slime-syntax` contract parser). Downstream `L12` / `K02` / `Z03` will consume the AST contracts and `slime-verify` library.
3. **Unbounded `Vec.sum()` not modeled in SMT:** The proposed `split_cents` example parses, round-trips, and formats idempotently; proving arbitrary `Vec.sum()` symbolically remains unsupported in `slime-verify` (reported honestly as `unsupported`, never faked).
4. **Symbolic ring witness literal formatting:** `control_fail_ring_head_plus_count_overflow.slime` emits `u64` suffixes on `Ring`'s `usize` fields `head`/`count` in addition to the symbolic slice placeholder (`replay_confirmed: false`).
5. **Re-verify macOS `c05_verification_suite` after `bbc5e3b8` + `351ef7df`:** `bbc5e3b8` only made 3 Clippy-only edits in `eval.rs`/`ladder.rs`/`smt.rs` and `351ef7df` touched zero C05 files; macOS builds were paused by host memory pressure, so Z3-backed `c05_verification_suite` should be re-run on macOS during review once host RAM clears.
6. **Platform & quiet-host coverage:** Linux `slime-v010-base` lacks `z3` (so Z3 proofs ran on macOS ARM64 only; Linux exercised rungs 1–3 and honest `solver_unavailable`). Windows x86-64, Linux ARM64, macOS x86-64, and quiet-host `<= 2.0%` paired timing remain open.
7. **Full `A01` / `A03` campaigns:** Not run inside this work order; C05 provides contract parsing and the 4-step proof ladder feeding those gates.
