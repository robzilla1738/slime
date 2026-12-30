# T08 — Generate and shrink language tests

- **Agent:** `t08-builder`
- **Base branch:** `v0.1.0/integration` at `9ce090ad526e6875b45f069454c2fb20a9f443ed` (started from `094b2a55`, fast-forwarded to `9ce090ad` including `L01`, PR #62, `S01`, `B01`, and PR #63)
- **Work branch:** `v0.1.0/work/T08-generate-and-shrink-language-tests`
- **Code commit measured:** `daadc51eb6d07c7820204f9b38c2941908cfabe3`
- **Evidence commit:** the commit adding this file
- **Overlap isolation:** Zero edits to `bench/v008/conformance/{audit.py,edges.mjs}` (active on `r19-conformance-fix`), `docs/v0.1.0/plan.json`, `tools/ci_perf_baseline.json`, or any file owned by `L02`/`L04`/`L07`/`D02`/`T01`/`B02`/`S02`/`std-prune`.

## Summary of changes

9 files changed (`+3,648 / -19`) at `daadc51eb6d07c7820204f9b38c2941908cfabe3`:

1. **`crates/slime-cli/src/prop_test.rs` (+40/-6):** Fixed `run_forall_test` so counterexample shrinking preserves the original trap/diagnostic identity and exact source site (`trap:{code:?}:{file}:{byte_start}` or `trap:{code:?}:{message}` / `vm:{head}`). Previously, any error returned `true`, letting shrinking drift from `AssertFailed` at line 7 into `DivideByZero` at line 4 (`x = 0`) or onto an unrelated assertion line.
2. **`crates/slime-replay/src/prop.rs` (+53/-6):**
   - Added `ShrinkConfig::deterministic(max_steps)` (`max_duration_ms: 0`), making `ShrinkBudget.deadline` an `Option<Instant>` so step-bounded shrinking never calls `Instant::now()` (reproducible across fresh/loaded hosts and safe for `wasm32`).
   - Added same-sign small-value scanning (`1..17`) to `shrink_signed_value` (matching `shrink_unsigned_value`) so non-monotonic/modular signed predicates shrink cleanly instead of stalling in binary search.
   - Avoided redundant second `shrink_inner` passes on atomic scalars in `shrink_value`, keeping `shrink_minimizes_ints_floats_vecs_strings_structs_and_enums_under_50ms` well under the 64-step limit.
3. **`crates/slime-replay/src/lang_gen.rs` + `crates/slime-replay/src/lib.rs` (new module, zero `Instant::now()`, `#![forbid(unsafe_code)]`, zero new deps):**
   - Small typed Core language (`I32`, `Bool`, `Buf`, `View`, `MutView`, `@copy Pair` with disjoint fields `a`/`b`) with independent static checker (`check_core`), independent executable reference evaluator (`eval_core` tracking exact LIFO drop order, missing drops, double drops, checked arithmetic traps, and alias checks), and Slime renderer (`render_core_to_slime`).
   - Strictly separate generators and return types: `generate_positive_core -> PositiveCoreProgram` (guaranteed valid by `check_core`) vs `generate_rejected_core -> RejectedCoreProgram` (plants exactly one error among `UseAfterMove`/`E0407`, `MutSharedConflict`/`E0404`, `MutMutConflict`/`E0404`, `AssignImmutable`/`E0405`, `MoveWhileBorrowed`/`E0409`, kept live past the conflict so real NLL Slime checking also rejects it).
   - Observation- and well-typedness-preserving deterministic shrinkers (`shrink_core_positive`, `shrink_core_rejected`) preserving `check_core`, diagnostic code, and first mismatching observation class (`CoreMismatchObs`).
   - Type-directed concurrent task schedule generator (`generate_task_schedule`), independent reference evaluator (`eval_task_schedule`, matching S01 lowest-task-id trap selection, FIFO channels, re-entrant lock trap `5`), seeded faults (`DivergentTrapOrder`, `FifoReversal`, `LostWakeup`), and well-formedness/observation-preserving shrinker (`shrink_task_schedule`).
   - Type-directed incremental edit generator (`generate_edit_sequence`), clean-vs-cached oracle (`check_edit_sequence`) with seeded faults (`StaleSignature`, `StaleStructLayout`, `StaleBody`), and minimal edit-sequence shrinker (`shrink_edit_sequence`).
   - Type-directed trap-free API-sequence generator (`generate_api_sequence` over `Vec<i32>`, `Map<String, i32>`, `String`), independent state-model oracle (`eval_api_sequence`), Slime renderer (`render_api_sequence_to_slime`), and observation-preserving shrinker (`shrink_api_sequence`).
   - Canonical variant-independent program counter (`normalize_slime_for_dedup`, `ProgramLedger`) deduplicating positive and rejected programs independently of comments, seed headers, `@!budget(...)`, target, and optimization variants (`BTreeSet<String>`, zero hash collisions).
4. **`crates/slime-fuzz/src/shrink.rs` (+151/-7):** Added `FailureSignature` and `pub fn failure_signature(detail: &str)` and updated `shrink_failure` to require the exact engine, diagnostic code identity (line-shift tolerant for removed padding sections), trap code identity, and first mismatching stdout section/value instead of only `detail.split(':').next()`.
5. **`crates/slime-fuzz/src/features.rs` (+1/-1):** Updated `feature.refusal_borrow_parent` from `Some("E0409")` to `Some("E0404")` to match H04's `conformance/table.toml` (updated in commit `0b82b384`: parent assignment `stock.product = RejProduct` emits `E0404`; `generate.rs:2459` already lists `E0404` first and retains `E0409` on `let _ = label`).
6. **New test suites:**
   - `crates/slime-replay/tests/t08_generators.rs` (8 tests)
   - `crates/slime-fuzz/tests/t08_shrink_identity.rs` (2 tests)
   - `crates/slime-cli/tests/t08_prop_identity.rs` (6 tests, including real `slime run --backend vm|jit|native` parity for generated API sequences and positive Core programs, real `slime check --json` refusal for all 5 Core reject kinds, and real signature-edit check mismatch)

## Hosts and toolchains

### macOS ARM64 (local development & baseline failing controls)
- Darwin arm64, `rustc 1.100.1 (20ddd0171 2026-11-25)`, `cargo 1.100.1`
- Env: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2`

### Linux x86-64 (fresh `boat.dev` sandbox `bx_2dvrgabx`, `--from slime-v010-base`, deleted after run via `bdop_687bf68015a44509b4bcfc875450adb7`)
- `Linux box-node-64e0285750f88e85 7.0.0-44-generic #44~24.04.1-Ubuntu SMP PREEMPT_DYNAMIC x86_64` (8 vCPU, 15 GiB RAM)
- `rustc 1.101.0 (4fe83d837 2026-12-22)`
- `Ubuntu clang version 23.1.8 (++20261215074230+8bd1f7f0e771-1~exp1~20261215074251.108)`
- Node `v24.22.1`, Python `3.12.3`
- Note: the sandbox ran a clean snapshot of the exact working tree at `daadc51e` (initialized locally with `git init` so `fault_inject.py` could run `git ls-files -z`).

## Failing controls (before fixes, on unpatched `094b2a55`)

```sh
export PATH="/opt/homebrew/opt/rustup/bin:/opt/homebrew/opt/llvm/bin:$HOME/.cargo/bin:$PATH"
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 \
  cargo test --locked -p slime-cli --test t08_prop_identity -- --nocapture
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 \
  cargo run --locked -p slime-fuzz -- features --seed 20261228 --table conformance/table.toml
```

Observed before fixes:
1. `forall_shrink_preserves_original_trap_code_and_assertion_site`: **FAILED** — started at `x = I32(776250830)` (`AssertFailed` at line 7) and drifted in 1 step to `x = I32(0)` (`DivideByZero: 100 / 0` at line 4:20).
2. `forall_shrink_does_not_drift_between_distinct_assert_lines`: **FAILED** — started at `x = I32(2147483647)` (assert line 7) and drifted in 43 steps to `x = I32(1)` (`two_asserts.slime:4:9: AssertFailed`).
3. `forall_shrink_control_normal_passing_and_replay_round_trip`: **PASSED** (passing control; minimal `x = I32(51)` and `slime keep --replay` round-trip).
4. `slime-fuzz features --seed 20261228 --table conformance/table.toml`: **EXIT 2** — `H04 refusal row feature.refusal_borrow_parent vm status refused:E0404 != expected refused:E0409`.

## Passing controls and local macOS verification (`daadc51e`)

```sh
export PATH="/opt/homebrew/opt/rustup/bin:/opt/homebrew/opt/llvm/bin:$HOME/.cargo/bin:$PATH"
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2
cargo test --locked -p slime-replay --test prop_tests --test t08_generators
cargo test --locked -p slime-fuzz --test t08_shrink_identity --test review_shrink --test fuzz_suite
cargo test --locked -p slime-cli --test t08_prop_identity --test forall_prop_e2e
cargo run --locked -p slime-fuzz -- features --seed 20261228 --table conformance/table.toml
cargo clippy --locked --workspace --all-targets -- -D warnings
bash tools/check_docs_codeblocks.sh
python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
git diff --check
```

Observed locally on macOS ARM64:
- `slime-replay`: `prop_tests` 6/6 (`0.00s`), `t08_generators` 8/8 (`0.00s`)
- `slime-fuzz`: `fuzz_suite` 17/17 (`3.98s`), `review_shrink` 1/1 (`0.04s`), `t08_shrink_identity` 2/2 (`0.00s`)
- `slime-cli`: `forall_prop_e2e` 5/5 (`2.30s`), `t08_prop_identity` 6/6 (`4.58s`)
- `slime-fuzz features --table conformance/table.toml` (source inventory): `features_total=70 covered=70 missing=0 positive=59 refusal=11`; `h04 schema=slime-conformance-table/1 rows=1048 feature_rows=70 mapped=70 covered=70 library_rows=978 library_cases=978 library_source_hits=514 gaps=12`
- `cargo clippy --locked --workspace --all-targets -- -D warnings`: exit `0`, 0 warnings
- `bash tools/check_docs_codeblocks.sh`: `OK: verified 71 slime code blocks (check=11, run=32, compile_fail=28, ignore=0, legacy_spec_fragments=0)`
- `python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration`: exit `0`, clean (`427 source items traced, none left over`)
- `git diff --check`: exit `0`, clean
- Note: local `cargo test --locked --manifest-path crates/slime-wasm/Cargo.toml` failed solely because pre-existing `crates/slime-wasm/Cargo.lock` (last updated at `90b1f917`) is out of sync with workspace dependencies; verified without `--locked` inside the disposable Linux sandbox copy (10/10 unit tests passed, local `Cargo.lock` untouched).

## Fresh Linux x86-64 verification (`bx_2dvrgabx`, deleted after run)

```sh
export PATH=/usr/lib/llvm-23/bin:/usr/local/cargo/bin:/usr/local/bin:$PATH
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=6
export CARGO_TARGET_DIR=$HOME/slime/target
cargo build --locked --release -p slime-cli -p slime-fuzz
SLIME=$CARGO_TARGET_DIR/release/slime
FUZZ=$CARGO_TARGET_DIR/release/slime-fuzz
export SLIME_FUZZ_CLI=$SLIME

# Shrink stability Run 1 and Run 2 (identical results on fresh host)
for run in 1 2; do
  cargo test --locked -p slime-replay --test prop_tests --test t08_generators
  cargo test --locked -p slime-fuzz --test t08_shrink_identity --test review_shrink --test fuzz_suite
  cargo test --locked -p slime-cli --test t08_prop_identity --test forall_prop_e2e
done

# Executed H04 feature audit across VM, JIT, native, Wasm, and GPU oracle
$FUZZ features --slime $SLIME --dir /tmp/t08/features --table conformance/table.toml --seed 20261228
$FUZZ check --slime $SLIME --dir /tmp/t08/ownership --mode ownership --count 11 --seed 42
$FUZZ check --slime $SLIME --dir /tmp/t08/positives --count 4 --seed 42
$FUZZ check --slime $SLIME --dir /tmp/t08/trap --mode trap --engines vm,jit,native --count 1 --seed 1

# slime-wasm unit tests (inside disposable sandbox copy only)
cargo test --manifest-path crates/slime-wasm/Cargo.toml --lib

# 2,966-fault planted mutation campaign (10 compiler passes, >=200 per pass)
python3 -B crates/slime-fuzz/tools/test_fault_catalog.py
python3 -B crates/slime-fuzz/tools/fault_inject.py --repo . --release \
  --catalog /tmp/t08/mutations.json --copy-binary /tmp/t08/slime-mutant
$FUZZ faults --fault-bin /tmp/t08/slime-mutant --catalog /tmp/t08/mutations.json \
  --dir /tmp/t08/fault-run --seed 20261228 \
  --report /tmp/t08/faults.json --tsv /tmp/t08/faults.tsv --timeout 20

# Real compiler mutant shrink stability twice (F229)
$FUZZ generate --seed 42 --count 1 --out /tmp/t08/shrink1
$FUZZ generate --seed 42 --count 1 --out /tmp/t08/shrink2
$FUZZ shrink --slime /tmp/t08/slime-mutant --file /tmp/t08/shrink1/positive_42.slime \
  --seed 42 --id 42 --fault-id F229 --engines vm --timeout 20
$FUZZ shrink --slime /tmp/t08/slime-mutant --file /tmp/t08/shrink2/positive_42.slime \
  --seed 42 --id 42 --fault-id F229 --engines vm --timeout 20
cmp /tmp/t08/shrink1/positive_42.shrunk.slime /tmp/t08/shrink2/positive_42.shrunk.slime
```

Observed results on Linux x86-64:
- **Shrink stability Run 1 & Run 2:** Both passed (`slime-replay` 6/6 + 8/8, `slime-fuzz` 2/2 + 1/1 + 17/17, `slime-cli` 6/6 + 5/5; Run 2 `t08_prop_identity` `3.10s`).
- **Real compiler mutant shrink stability (F229, 2×):** Both runs reduced `57,108 B` to `1,880 B` (`removed_sections=25 attempts=5`), SHA-256 `570267f6759ac59fddf3a76b4705428d30d2ff903b172365485840d91031c18d`, `SHRINK_TWICE_IDENTICAL=OK`.
- **Executed H04 feature audit:** `verified 20 oracle programs and 7 extra programs`; `features_total=70 covered=70 missing=0 positive=59 refusal=11`; `h04 schema=slime-conformance-table/1 rows=1048 feature_rows=70 mapped=70 covered=70 library_rows=978 library_cases=978 library_source_hits=514 gaps=12`.
- **`slime-fuzz` campaigns:** `ownership` 11/11 (`255.0 ms`); `positives` 4/4 on `vm`, `jit`, `native`, `wasm`, `gpu-oracle` (`44,949.4 ms`); `trap` 1/1 on `vm`, `jit`, `native` (`271.2 ms`).
- **`slime-wasm` unit tests:** 10/10 passed (`0.06s`).
- **`test_fault_catalog.py`:** 2/2 passed (`0.096s`).
- **Planted fault campaign (`236,225.8 ms`):** **2,956 / 2,966 caught (`99.66%`)**, target ≥95% across all 10 passes (≥200 planted faults per pass):

| Pass | Caught | Planted | Rate |
| --- | ---: | ---: | ---: |
| syntax | 325 | 325 | 100.00% |
| hir | 316 | 316 | 100.00% |
| diagnostics | 219 | 219 | 100.00% |
| checker | 251 | 251 | 100.00% |
| lower | 331 | 339 | 97.64% |
| mir | 296 | 298 | 99.33% |
| vm | 318 | 318 | 100.00% |
| cranelift | 308 | 308 | 100.00% |
| llvm | 310 | 310 | 100.00% |
| gpu | 282 | 282 | 100.00% |

Surviving faults (10, kept visible in denominator): `F105`–`F112` (`crates/slime-lower/src/numeric/ops.rs:417-424`, generic binary-op map bypassed by specialized short-circuit/comparison paths), `F141` (`crates/slime-mir/src/lib.rs:60`, `verify_all` returns `Err`), `F142` (`crates/slime-mir/src/borrow/liveness.rs:6`, unused public `places_conflict` helper).

### Artifact hashes (kept outside Git)

| Artifact | Bytes | SHA-256 |
| --- | ---: | --- |
| Release `slime` CLI (`bx_2dvrgabx`) | 35,996,704 | `645241a1335ca5f287f8eec47b1f4d6b98b60a189a62540c56a66211e7bfa0bf` |
| Release `slime-fuzz` | 1,144,128 | `d42ff632c4f0a92b6dcd8a277d1a1c8add0fcd46dee8ae34e967c96a5d1e16f7` |
| Instrumented `slime-mutant` | 36,128,864 | `d90ac3c76a5fe8f3f6a0dd0785bc7d0dd34341b5baeca4c1aa72a1d779695e1e` |
| `mutations.json` | 607,385 | `5e87a268958ae30cd946c4a0f557b9a2997e45e5b71d93eb843cc5f3ebdfac1a` |
| `faults.json` | 1,332,903 | `79e1dd02874480cd070688b4afded1ec407377221a15e2ccd2735315ac135a82` |
| `faults.tsv` | 1,000,660 | `f6270648c0a14f8bbc05d47ec6cf794f123a359569862efd1ed489e18cfe7277` |
| `positive_42.shrunk.slime` (runs 1 & 2) | 1,880 | `570267f6759ac59fddf3a76b4705428d30d2ff903b172365485840d91031c18d` |

## Seeded reproducers (T08 Prove)

1. **Wrong drop (`SkipDrop`, `DoubleDrop`, `ReverseDropOrder`):** `t08_generators::seeded_wrong_drop_faults_are_caught_and_shrunk_deterministically` catches all three against the independent Core reference evaluator, shrinks each deterministically to `<= 3` statements while preserving `check_core(cand, None).is_ok()` and the exact mismatch kind (`MissingDrop`, `DoubleDrop`, `DropOrder`), and reproduces identically twice.
2. **Incorrect alias decision (`AllowMutSharedOverlap`, `RejectDisjointFields`):** `t08_generators::seeded_incorrect_alias_decisions_are_caught_and_shrunk_preserving_diagnostics` catches both false acceptance (`E0404` -> `None`, shrunk to `<= 5` stmts) and false rejection of disjoint `Pair.a`/`Pair.b` borrows (`None` -> `E0404`, shrunk to `<= 3` stmts).
3. **Schedule divergence (`DivergentTrapOrder`, `FifoReversal`, `LostWakeup`):** `t08_generators::seeded_schedule_divergence_is_caught_and_shrunk_deterministically` catches all three against S01-aligned lowest-task-id trap and FIFO channel reference semantics and shrinks each to `<= 4` well-formed ops deterministically twice.
4. **Stale cache (`StaleSignature`, `StaleStructLayout`, `StaleBody`):** `t08_generators::seeded_stale_cache_is_caught_and_shrunk_to_single_edit` catches all three edit-sequence faults and shrinks each to exactly **1 edit** deterministically twice; `t08_prop_identity::stale_cache_signature_edit_detected_against_real_slime_check` validates a real callee-signature edit against `slime check --json`.
5. **Distinct program counting:** `t08_generators::distinct_program_counter_ignores_opt_target_comments_and_headers` confirms `ProgramLedger` deduplicates positive (`2`) and rejected (`1`) programs independently of `(target, opt_level)` variant executions (`5`).

## Applicable scorecard rows

| Row | T08 evidence | Stricter inherited limit / open item |
| --- | --- | --- |
| A01 | Trap-code/site-preserving `forall` shrinking, `FailureSignature`-preserving `slime-fuzz` shrinking, 2,956/2,966 planted faults caught, workspace `clippy -D warnings` clean, `slime-wasm` 10/10. | Full historical defect ledger remains owned by R19/Q02. |
| A03 | 70/70 H04 feature rows executed across VM, JIT, native, Wasm, and GPU oracle; API-sequence and positive Core programs match independent Rust models across VM/JIT/native; all 5 Core reject kinds refused by `slime check --json`; variant-independent `ProgramLedger`. | 100,000 accepted / 10,000 rejected / 1M rotating qualification campaigns remain owned by Q02. |
| A04 | Existing `slime-fuzz` extras (7/7) and `forall_prop_e2e` (5/5) pass. | 40/40 sealed everyday tasks remain owned by A04. |
| A07 | No service runtime or W5 limit weakened. | Full W5 load campaign belongs to service orders. |
| A09 | `ShrinkConfig::deterministic` removes wall-clock nondeterminism; replay tokens round-trip cleanly via `slime keep --replay`. | Live Shop recording throughput/verdict p95 belongs to T02/T03. |
| A17 | Stale-cache edit generator + real `slime check` signature-edit check pass; no latency budget weakened. | 100k-line F100 timing remains owned by R18/B02. |
| A18 | Edit-sequence clean-vs-incremental oracle catches all 3 invalidation bug classes and shrinks to 1 edit. | W7/Studio/CI 90 s end-to-end remains owned by B02/Q02. |
| A20 | Separate positive/rejection generators and observation-preserving reproducers ready for agent workflows; no quota/check loosened. | 60-task × 2-provider trial requires owner approval. |
| A22 | Deterministic schedule divergence shrinking covers lost wakeups, FIFO reversal, and trap order. | 7,200 s durable soak remains owned by service orders. |
| A23 | Standalone `slime keep --replay` regression output compiles cleanly; no docs codeblock regressed (71/71). | 20-developer study remains external. |
| A26 | Exact build SHAs, artifact SHA-256s, and surviving mutations disclosed openly. | Independent team incident/upgrade drill remains external. |
| A43 | Planted faults across 10 compiler passes caught at `99.66%` (2,956/2,966) and shrunk deterministically twice on a fresh Linux host. | Continuous CI fault-detection latency tracking belongs to Q02. |

## Round 2 review defects from `7cd34970` (#160) and root-cause fixes (`83991f7a`)

Reviewer `t08-reviewer` returned `7cd34970` (PR #67) with 6 defects plus 2 non-blocking suggestions. Merged `origin/v0.1.0/integration` at `1c110baa480806c585b912ed16882696839fc353` (PR #64 `std-prune`, zero conflicts) and fixed every item in `83991f7a81174bb65d3c642b529df23c0263fba0`:

1. **`normalize_slime_for_dedup` string-aware comment stripping (`lang_gen.rs`):** Added `strip_line_comment` tracking string quotes and escapes so `"http://a.example"` and `"http://b.example"` stay distinct while trailing `//` comments outside literals are stripped.
2. **Lexical scoping across `If` branches (`lang_gen.rs`):** Split `eval_block` from `eval_stmts` with a declaration undo frame (`EvalState.scopes`) so inner `let x = 99` shadows never leak out while outer `mut` mutations and root `result_var` stay intact. Cloned `views` per branch in `render_core_stmts`.
3. **Exact first-mismatch preservation in all 4 shrinkers (`lang_gen.rs`):**
   - `shrink_core_positive` / `shrink_core_rejected`: `obs_same_kind_and_slot` now requires exact equality (`cand == Some(target)`).
   - `shrink_task_schedule`: preserves exact `(expected, actual)` on `Trap`, `Delivered` (ignoring shifted index), and `Parked`.
   - `shrink_api_sequence`: preserves exact `expected` and `actual` values (ignoring shifted step).
   - `shrink_edit_sequence`: preserves exact `(item, clean_digest, cached_digest)`.
   - Existing seeded-fault reproducers remain short under strict exact equality: `ReverseDropOrder` `<= 5` stmts, `LostWakeup` `<= 6` ops, `StaleSignature` `<= 2` edits (keeping the `AddStructField` that enters `caller`'s digest).
4. **Real-compiler alignment (`lang_gen.rs`, `t08_prop_identity.rs`):**
   - `render_core_stmts` emits `let mut {dst} = {src}.as_mut_slice()` and drops the dead `// borrow` comment on `BorrowPairField` (with comment documenting direct place projection lowering).
   - `CoreRejectKind::MoveWhileBorrowed` and `check_core` updated from `E0409` to `E0404` matching real `slime check --json` (`cannot move b0 while v0 holds an active borrowed view of b0`). `t08_prop_identity` now asserts exact `rej.expected_code` for all 5 reject kinds plus a real `mut_slice` VM execution.
   - Replaced the file-only signature test with `stale_cache_signature_edit_matches_cold_slime_db` comparing warm incremental `slime_db::SlimeDb` diagnostics against a fresh cold `SlimeDb` (`let _r = leaf(5i32)`). Bonus note: during development, `SlimeDb` returned `[]` on both warm and cold for an arity mismatch inside `println("{leaf(5i32)}")` format-string interpolation (follow-up noted for `B02`/`D02`).
5. **String brace/quote/backslash escaping (`prop.rs`, `lang_gen.rs`):** Escaped `{` -> `{{` and `}` -> `}}` in `pub(crate) fn write_escaped_slime_string` and reused it in `render_api_sequence_to_slime` (`MapInsert`, `MapGet`, `MapRemove`, `StrAppend`). Verified `"{foo} {} \" \\"` runs cleanly in both API-sequence VM execution and `render_regression_test`.
6. **General trap-token extraction (`crates/slime-fuzz/src/shrink.rs`):** Parsed located `<file>:<line>:<col>: <TrapName>` tokens generally, added all 17 `TrapCode` variants plus `StepLimit`/`NullPointer`/`ChannelClosed`/`StackOverflow`, and skipped path tokens containing `/` or `\` so `/tmp/run_E0/main.slime` never shadows `Panic`/`StepLimit`/`MissingCapability`.
7. **Non-blocking improvements:** Switched `prop_test.rs:345` to `ShrinkConfig::deterministic(4096)` (no wall-clock dependence in CLI `forall` shrinking); `TaskSchedOp::Cancel` now also unparks the cancelled target receiver unless `LostWakeup` is seeded.

### Round 2 verification (`83991f7a` on merged `1c110baa`, macOS ARM64 `rustc 1.100.1`)

```sh
export PATH="/opt/homebrew/opt/rustup/bin:/opt/homebrew/opt/llvm/bin:$HOME/.cargo/bin:$PATH"
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2
cargo test --locked -p slime-replay --test prop_tests --test t08_generators
cargo test --locked -p slime-fuzz --test t08_shrink_identity --test review_shrink --test fuzz_suite
cargo test --locked -p slime-cli --test t08_prop_identity --test forall_prop_e2e
cargo run --locked -p slime-fuzz -- features --seed 20261228 --table conformance/table.toml
cargo clippy --locked --workspace --all-targets -- -D warnings
bash tools/check_docs_codeblocks.sh
python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
git diff --check origin/v0.1.0/integration...HEAD
```

Observed results:
- `slime-replay`: `prop_tests` 6/6 (`0.00s`), `t08_generators` 9/9 (`0.00s`)
- `slime-fuzz`: `fuzz_suite` 17/17 (`4.56s`), `review_shrink` 1/1 (`0.04s`), `t08_shrink_identity` 2/2 (`0.00s`)
- `slime-cli`: `forall_prop_e2e` 5/5 (`3.83s`), `t08_prop_identity` 7/7 (`5.56s`)
- `slime-fuzz features --table conformance/table.toml`: `70/70` feature rows mapped and covered (`1,048` rows, `978` library cases, `12` gaps)
- `cargo clippy --locked --workspace --all-targets -- -D warnings`: exit `0`, 0 warnings (`17.29s`)
- `bash tools/check_docs_codeblocks.sh`: `OK: verified 71 slime code blocks`
- `swarm.py verify --against origin/v0.1.0/integration`: clean (`427 source items traced, none left over`)
- `git diff --check`: clean
- Note: the Linux x86-64 2,956/2,966 planted-fault campaign, executed H04 audit, `slime-wasm` 10/10, and 2× `F229` shrink stability below ran at `daadc51e`; no compiler pass crate or `fault_inject.py` runner logic changed in `83991f7a`.

## Costs and remaining risks

- **Build & run costs (Linux `bx_2dvrgabx`, 6 Cargo jobs):** release `slime` + `slime-fuzz` `2m55s`; instrumented mutant compiler `4m26s`; 2,966-fault campaign `3m56s` (`236.2s`); executed H04 4-positive 5-engine sweep `44.9s`; `t08_generators` `0.00s`; `t08_prop_identity` `3.10s`.
- **Binary size:** `lang_gen.rs` is unreferenced by the `slime` CLI and `slime-wasm` release binaries; only the small trap-identity guard in `prop_test.rs` (+39/-7 lines) and `ShrinkBudget` `Option<Instant>` tweak in `prop.rs` link into `slime` (`35,996,704 B` on Linux). No paired baseline rebuild on `9ce090ad` was run on the same sandbox, so exact byte delta vs `9ce090ad` is not claimed.
- **Surviving mutations & scope limits:** `F105`–`F112`, `F141`, and `F142` survive (10/2,966); all 10 are included in the denominator. GPU checks use the GPU oracle simulator and four-format shader emission (`wgsl`/`msl`/`spv`/`hlsl`), not physical GPU hardware. `crates/slime-wasm/Cargo.lock` is pre-existing stale on `9ce090ad` and was left untouched. Large-scale 100k/1M campaigns belong to `Q02`.
- **No publication:** No merge to `main`, tag, release, or weakened limit/baseline.
