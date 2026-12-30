# B04 — Make a fast development engine

**Agent:** `b04-builder`
**Work branch:** `v0.1.0/work/B04-make-a-fast-development-engine`
**Base at start:** `v0.1.0/integration` at `214d6b7a3e07b6de44a98ffae87fefa61d453018`
**Merged integration base:** `v0.1.0/integration` at `3e798718320501b00275642e2dc64efec7b43c3b` (includes `L04` `ee3fffaf` and `C02` `3e798718`; zero overlapping files with `B04`)

**Hosts / toolchains measured:**
- **macOS ARM64 (local):** `Darwin 27.3.1 arm64` (`Apple M5 Max`, 18 CPUs, `137438953472` B RAM), `rustc 1.100.1 (20ddd0171 2026-11-25)`, `Homebrew clang version 23.1.8`, `llvm-config 23.1.8`
- **Linux x86-64 (disposable `boat.dev` sandbox from `slime-v010-base`, deleted after runs):** `Linux 7.0.0-44-generic #44~24.04.1-Ubuntu SMP PREEMPT_DYNAMIC x86_64`, 8 vCPU, `15Gi` RAM, `rustc 1.101.0 (4fe83d837 2026-12-22)`, `Ubuntu clang version 23.1.8`, `llvm-config 23.1.8`

## Summary of root-cause changes

`Cargo.toml` / `Cargo.lock` change: 1-line addition enabling existing vendored `blake3 = "1"` in `crates/slime-cranelift/Cargo.toml` (zero new crates fetched).

1. **Content-addressed JIT code cache (`crates/slime-cranelift/src/cache.rs`, `crates/slime-cranelift/src/lib.rs`):**
   - Bounded, thread-safe `ContentCodeCache` (`DEFAULT_CODE_CACHE_CAPACITY = 4_096`) storing `CachedCodeEntry { pinned: Arc<PinnedCodeGen>, code_ptr }`.
   - 256-bit BLAKE3 `function_content_hash` covering schema, package version, arch/OS, `opt_level`, `verify_memory`, `edit_words`, `osr_entry`, module target, full `Function` (including spans), transitive structs/enums/tables/elem types/sigs/globals/vtables/externs/narrow fields, callee signatures, and `module.functions.len()`.
2. **Tiered VM-to-JIT execution with mid-loop OSR and parallel compilation (`crates/slime-cranelift/src/tiered.rs`, `crates/slime-cranelift/src/lower.rs`, `crates/slime-cranelift/src/trampoline/mod.rs`, `crates/slime-vm/src/tiered_hook.rs`, `crates/slime-vm/src/lib.rs`, `crates/slime-vm/src/vm.rs`):**
   - Zero-overhead VM hook (`Vm::call` untouched) with backedge detection (`next_block.0 <= block_id.0` after `exec_term` in the same frame), frame snapshotting, call-ready interception, and trap/stdout propagation.
   - `TieredSession` starts instantly in the VM, counts hot top-level calls, callees, and loop backedges, compiles reachable functions across `compile_threads` via `std::thread::scope` with pre-interned type maps, reuses `ContentCodeCache` entries, fast-paths eligible compiled calls (`run_jit_call_isolated`), and switches mid-loop into Cranelift OSR entries compiled with `compile_body_with_osr` and dispatched via `call_osr_entry` (with shadow-verifier `agg_bufs` and epoch literal registration/retirement).
   - Preserves `oracle_mode: true` running strictly in the VM with zero JIT compilations.
   - Note: each top-level `TieredSession::call` resets globals from `module.globals[i].init` (matching `VmImage::instantiate` / `JitImage::instantiate`), whereas `LiveSession::call` retains persistent globals across calls.
3. **In-place live hot-swap & epoch reclamation (`crates/slime-cranelift/src/session/mod.rs`, `crates/slime-cranelift/src/session_image.rs`):**
   - Switched `swap_at_id` and `hot_swap_module_report` to `verify_module_with_mode_reusing`.
   - Fixed `stage_epoch` to track `is_changed: Vec<bool>` (handles unsorted `changed` slices) and deduplicate bundles via `push_dedup_bundle`.
   - Added `LiveSession::new_with_cache`, `content_cache`, `clear_content_cache`, `recompile_function`, `hot_swap_module_report`, and `ModuleSwapReport`.
   - Stored `content_cache` as `Option<Arc<ContentCodeCache>>` so standalone `LiveSession::new` never pins retired `PinnedCodeGen` pages (fixes `sec7_epoch_pinning_concurrent_hot_swap_and_failed_swap` where a private cache bumped `weak_v1.strong_count()` from `1` to `2` and prevented reclamation to `0`).
   - Added an exclusive safe-Rust fast path in `swap_at_id` (when `Arc::strong_count(&self.epoch) == 1 && Arc::ptr_eq(&self.epoch.module, &self.host.module) && Arc::strong_count(&self.epoch.module) == 2`) that verifies and stages against the active `Module` in place (restoring `old_fn` on any error) instead of deep-cloning and dropping all 1,900 functions; falls back to `swap_at_id_cloned` whenever any external `PinnedEpoch` or `PreparedCallback` is alive.
   - Added `LiveSession::snapshot_image` and `JitImage::{generation, active_module_count, module}`.
4. **Effect-aware test cache, prepared JIT suite, CLI backends, mutation & snapshot modules (`crates/slime-cli/src/{test_plan.rs,jit_tests.rs,commands/test/mod.rs,commands/run/mod.rs,commands/shared.rs,cli.rs,mutation_test.rs,snapshot_test.rs,main.rs}`):**
   - Fixed `Terminator::Trap` omitting `assertion_messages` in `test_plan.rs::classify`.
   - Added transitive `GlobalId` definition hashing (`Rvalue::ReadGlobal`, `Statement::WriteGlobal`).
   - Added `Plan::open_for_backend` isolating `tests-v2` (VM), `tests-jit-v2` (JIT), and `tests-jit-verify-v2` (JIT shadow-verifier) verdict stores.
   - Wired `PreparedJitSuite` (resident `LiveSession` + shared `ContentCodeCache` + explicit `invalidate`) into `commands/test/mod.rs`, enabled `--plan`/`--reuse` for `--backend jit`, checked `releases` before `reuse`, and avoided batching across reused items when `plan == Mode::Reuse`.
   - Added `--backend tiered` (`RunBackend::Tiered`) in `commands/run/mod.rs`, `commands/shared.rs`, and `cli.rs` help contract.
   - Added `mutation_test.rs` (deterministic MIR mutation suite) and `snapshot_test.rs` (BLAKE3 content-hashed snapshot store with explicit update mode, diffs, symlink & traversal guards).
5. **D02 follow-up (`crates/slime-cli/src/test_watch.rs`):**
   - Replaced all `slime_syntax::lex` (V04 default) calls with `lex_with_edition` and passed `edit.edition` into `trailing_comment`, covered by `v05_interpolation_uses_edition_aware_lexing`.

## Failing baseline controls and before/after measurements

Baseline commands (unoptimized debug builds, `CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0`):

```sh
cargo test --locked -p slime-cli --bin slime test_plan::trap_terminator_message_change_invalidates_fingerprint
cargo test --locked -p slime-cranelift --test b04_baseline -- --ignored --nocapture
```

- **Baseline failure (before fix):** `test_plan::trap_terminator_message_change_invalidates_fingerprint` failed with identical digests (`c23897f3832b6b831cd06b816c3b5c5d09c78f2aceeb990402b89910a301b1d4`), proving `Terminator::Trap` assertion-message edits did not invalidate cached passes. After fix: **PASS**.
- **Baseline regression caught and fixed:** `differential::sec7_epoch_pinning_concurrent_hot_swap_and_failed_swap` failed (`strong_count() == 2 != 1`) before `LiveSession::content_cache` became `Option<Arc<ContentCodeCache>>`. After fix: **PASS**.
- **95,000-line scale comparison (1,900 functions × 24 statements, unoptimized debug):**

| Metric | macOS ARM64 before | macOS ARM64 after | Linux x86-64 before | Linux x86-64 after | Target |
| --- | --- | --- | --- | --- | --- |
| Eager JIT start (`b04_baseline`) | `15,624.65 ms` | `15,881.73 ms` | `44,266.17 ms` | `44,539.04 ms` | baseline |
| Tiered first line (`b04_dev_engine`) | — | `11.98 ms` (`1,326×` faster) | — | `42.77 ms` (`1,041×` faster) | `< 100 ms` |
| Steady parity ratio vs JIT (50× 20k loop) | — | `0.949×` (`0.88` vs `0.93 ms`) | — | `0.992×` (`1.76` vs `1.78 ms`) | `<= 1.05×` |
| 95k structural swap (`b04_dev_engine`) | `38.38 ms` (baseline) | `1.51 ms` (`verify=0.17ms compile=1.31ms`) | `48.88 ms` (`65.01 ms` baseline) | `4.64 ms` (`verify=0.34ms compile=4.24ms`) | `< 40 ms` |
| 95k scalar swap (`b04_dev_engine`) | `34.23 ms` (baseline) | `0.16 ms` (`verify=0.09ms compile=0.06ms`) | `25.61 ms` (`32.73 ms` baseline) | `0.48 ms` (`verify=0.27ms compile=0.18ms`) | `< 40 ms` |
| 5 project sizes first line (100/300/700/1300/1900 fns) | — | `0.77 / 1.68 / 4.42 / 9.15 / 11.98 ms` | — | `4.71 / 7.15 / 16.14 / 36.55 / 42.77 ms` | `< 100 ms` at 95k |
| 100,000 random edits vs clean build | — | `0` diffs (`structural_swaps=3974, rejected=5013, active_bundles=1`) | — | `0` diffs (`structural_swaps=3974, rejected=5013, active_bundles=1`) | `0` diffs |
| 10,000 edits skip-vs-full (`test_plan`) | — | `0` missed failures (`0.53 s`) | — | `0` missed failures (`1.23 s`) | `0` missed failures |

Note: Linux x86-64 `b04_baseline` after the in-place swap fix printed `swap_struct_total=4.74ms (verify=0.51ms compile=4.17ms swap=0.04ms reused=false)` and `swap_scalar_total=0.47ms (verify=0.25ms compile=0.19ms swap=0.03ms reused=true)` (macOS `b04_baseline` before the in-place swap fix printed `swap_struct_total=11.94ms` / `swap_scalar_total=8.85ms`).

- **`apps/slime_shop` one-function edit `--reuse --no-record --json` (`< 200 ms` target):**
  - macOS ARM64 debug (`b04_test_cache --test-threads=1`): comment edit `156.79 ms` (`reused=1 executed=10`), body edit in `remaining_after_debit` `158.33 ms` (`reused=1 executed=10`), broken edit in `remaining_after_debit` `147.19 ms` (`rc=1`).
  - Linux x86-64 release (`target/release/slime`, `37,528,592` B): comment edit `69.30 ms` (`elapsed_ms=64.566`, `reused=1 executed=10`), body edit `94.07 ms` (`elapsed_ms=87.557`, `reused=1 executed=10`), broken edit `70.89 ms` (`elapsed_ms=65.922`, `rc=1`, `passed=10 failed=1 reused=1 executed=10`).
  - Linux x86-64 debug (`b04_test_cache --test-threads=1`): comment edit `284.65 ms` (exceeds `200 ms` in unoptimized debug only; see open gaps below).

## Verification commands and observed results

macOS ARM64 (`CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=3`):

```sh
cargo test --locked -p slime-vm --lib
cargo test --locked -p slime-cranelift --lib
cargo test --locked -p slime-cranelift --test differential --test live_inputs --test jit_verify --test dsp_and_live_audit --test collection_trace --test t12b_concurrency_jit
cargo test --locked -p slime-cranelift --test b04_dev_engine -- --nocapture
cargo test --locked -p slime-cli --bin slime test_plan::
cargo test --locked -p slime-cli --bin slime test_watch::
cargo test --locked -p slime-cli --bin slime jit_tests::
cargo test --locked -p slime-cli --bin slime mutation_test::
cargo test --locked -p slime-cli --bin slime snapshot_test::
cargo test --locked -p slime-cli --bin slime cli::tests::dispatch_help_matches_generated_text
cargo test --locked -p slime-cli --test b02_reuse_soundness --test b02_review_reuse_adversarial --test cli_registry_contract
cargo test --locked -p slime-cli --test b04_test_cache -- --test-threads=1 --nocapture
cargo clippy --locked --workspace --all-targets -- -D warnings
bash tools/check_docs_codeblocks.sh
python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
git diff --check
```

Observed results:
- `slime-vm --lib`: `6 passed; 0 failed` (macOS & Linux)
- `slime-cranelift --lib`: `19 passed; 0 failed` (macOS & Linux)
- `collection_trace`: `1 passed; 0 failed` (macOS & Linux)
- `differential`: `15 passed; 0 failed` (macOS & Linux)
- `dsp_and_live_audit`: `2 passed; 0 failed` (macOS & Linux)
- `jit_verify`: `5 passed; 0 failed` (macOS & Linux)
- `live_inputs`: `2 passed; 0 failed` (macOS & Linux)
- `t12b_concurrency_jit`: `3 passed; 0 failed` (macOS & Linux)
- `b04_dev_engine`: `6 passed; 0 failed` (macOS `16.40s` & Linux `42.53s`)
  - `tiered_osr_mid_loop_switch_points_and_oracle_parity`: switch thresholds `[1, 2, 5, 16, 64, 257]`, nested call, mid-loop `DivideByZero` with exact span, oracle mode `0` compiles/`0` JIT calls/`0` OSR entries, shadow-verifier struct OSR `1228`.
  - `parallel_compile_and_content_cache_reuse_and_invalidation`: 16-function chain on 4 threads, 16 cache hits on session 2, explicit clear/invalidate/recompile.
  - `thousand_tests_isolation_and_single_private_method_rebuild_count`: 1,000 tests isolated across globals/provider/stdout; 1st scalar edit compiles 1 template, 2nd scalar edit rebuilds `0`, structural edit rebuilds `[priv_id]`, exact VM parity.
  - `five_project_sizes_instant_start_and_steady_parity`, `hundred_thousand_random_edits_match_clean_build`, `ninety_five_k_live_swap_under_40ms`.
- `slime-cli` unit tests: `test_plan::` `4/4` (macOS & Linux), `test_watch::` `17/17` (Linux; `v05_interpolation_uses_edition_aware_lexing` also verified on macOS), `jit_tests::` `2/2` (Linux & macOS), `mutation_test::` `1/1`, `snapshot_test::` `1/1`, `cli::tests::dispatch_help_matches_generated_text` `1/1`.
- `slime-cli` integration regressions: `b02_reuse_soundness` `3/3`, `b02_review_reuse_adversarial` `5/5`, `cli_registry_contract` `3/3` (macOS & Linux).
- `b04_test_cache` (`--test-threads=1`): macOS debug `3/3` (`reuse_isolates_vm_and_jit_caches_and_never_skips_failures`, `vm_jit_tiered_and_native_agree_with_globals_and_loops` = `59_707`, `slime_shop_one_function_edit_runs_affected_tests_under_200ms` = `156.79ms / 158.33ms / 147.19ms`); Linux debug `2/3` (debug `slime_shop` comment edit = `284.65ms`), Linux release `slime_shop` = `69.30ms / 94.07ms / 70.89ms`.
- `cargo clippy --locked --workspace --all-targets -- -D warnings`: `0` warnings (macOS & Linux).
- `bash tools/check_docs_codeblocks.sh`: `OK: verified 71 slime code blocks (check=11, run=32, compile_fail=28, ignore=0, legacy_spec_fragments=0)`.
- `python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration`: clean; `git diff --check`: clean.

Linux x86-64 release measurement script (run inside disposable `boat.dev` sandbox, deleted immediately after):

```sh
cargo build --locked --offline --release -p slime-cli
SLIME_CACHE_DIR=/tmp/b04_shop_cache2 ./target/release/slime test /tmp/b04_shop_rel2 --reuse --no-record --json
```

## Round 2 review fixes (after PR #76 return)

Independent blind review (`b04_review_tiered_adversarial.rs`) returned `ca2501b3` for 4 defects (plus 4 non-blocking notes). All 8 were fixed cleanly:

1. **`ContentCodeCache` `type_intern` ID soundness (blocker):** `CachedCodeEntry` now stores `interned_types: Arc<[(Type, u32)]>` (normalized via `normalize_interned_types`). `ContentCodeCache::get_if` + `apply_cached_types` validate ID compatibility and atomically populate missing suffix entries in `host.type_pool`/`host.type_intern` across `LiveSession::new_with_cache`, `LiveSession::stage_epoch_refs`, `TieredSession::compile_batch`, `TieredSession::compile_one_for_module`, and `TieredSession::ensure_osr_entry`. Workers in `compile_batch` now fail explicitly instead of falling back to `unwrap_or(0)` when a type is missing from `type_snapshot`.
2. **Telemetry fix:** removed the bogus `self.stats.osr_entries += 1` increment in `TieredSession::run_jit_call_synced` (only `run_osr_synced` increments `osr_entries`).
3. **Transactional `TieredSession::hot_swap_function` & `extern_fns` guard:** `compile_one_for_module` now compiles against `next` *before* mutating `self.module`, `self.host.module`, `self.vm_cache`, `self.dispatch`, `self.slot_owners`, or `self.stats.generation`. `reachable_graph_jit_safe`, `compile_batch`, `compile_one_for_module`, and `ensure_osr_entry` all reject modules with non-empty `extern_fns`.
4. **Shadow-verifier parity:** added shared `TieredSession::retire_shadow_and_check` across `run_jit_call_isolated`, `run_jit_call_synced`, and `run_osr_synced`, calling `check_buf_canary` on aggregate + return buffers and surfacing `JIT_VERIFY_TRAP_CODE` / canary errors via `CraneliftError::VerifyFault` instead of collapsing to `TrapCode::Panic`.
5. **Non-blocking polish:** wired `--jit-verify` and `assign_mir_extern_libs` into `RunBackend::Tiered` (`commands/run/mod.rs`), hashed full `&callee.intrinsic` in `cache.rs`, reported trailing-newline mismatches in `snapshot_test.rs::format_line_diff`, and verified unmutated baseline tests pass before counting kills in `mutation_test.rs::run_mutation_suite` (`MutationReport::baseline_failed`).

Verified on macOS ARM64 (`b04_dev_engine` **7/7** incl. new `round2_shared_cache_type_intern_isolation_stats_and_tx_swap`, `95k start=10.415ms`, `steady ratio=0.999x`, `95k swap=1.49ms / 0.19ms`, `100k edits=0 diffs`; all `slime-cranelift` regressions green; `slime-cli` unit tests + `b04_test_cache` green; workspace `clippy --all-targets -- -D warnings` 0 warnings; `check_docs_codeblocks.sh` 71/71; `swarm.py verify` clean).

## Scorecard applicability and open gaps

Applicable rows from `docs/v0.1.0/work/B04.md`: `A01`, `A03`, `A08`, `A15`, `A16`, `A17`, `A18`, `A19`, `A27`, `A29`.

**Disclosed open gaps (not closed by B04 alone):**
- **Cross-process disk JIT object cache:** `ContentCodeCache` is in-process (`Arc<PinnedCodeGen>`); `cranelift-object` is not in `Cargo.lock`, so serialized JIT machine code across separate CLI processes remains open.
- **`apps/slime_shop` reuse classification:** 10 of 11 tests currently carry conservative `resource_record`, `property_test`, or `unclassified_type` blockers, so `--reuse` skips 1 (`retry_after_timeout`) and executes 10 (still `69–94 ms` release on Linux and `147–158 ms` debug on macOS).
- **Debug `b04_test_cache` timing sensitivity:** Unoptimized Linux debug `slime_shop` measured `284.65 ms` (exceeding `200 ms`) because `Plan::open_for_backend` BLAKE3-hashes the entire unoptimized debug executable on every invocation; parallel execution alongside the `clang`-spawning `vm_jit_tiered_and_native` test also contended on macOS debug (`347 ms` parallel vs `157 ms` single-threaded).
- **CLI wiring for mutation/snapshot modules:** `crates/slime-cli/src/mutation_test.rs` and `crates/slime-cli/src/snapshot_test.rs` are implemented and unit-tested, but not yet exposed as top-level CLI subcommand flags.
- **Pre-existing failure on base `214d6b7a` (out of scope):** `explain::tests::catalog_covers_all_compiler_error_codes_and_examples_compile` fails due to missing error-catalog entries (`E0426`, `E_CONTRACT_*`, `E_INCONCLUSIVE_*`).
- **Remaining platform & campaign rows:** Windows x86-64, macOS x86-64, and Linux ARM64 physical runs; full `A08`, `A15`, `A16`, `A17`, `A18`, `A19`, `A27` (V05 check `< 10 ms`), and `A29` / `Q08` (full save-to-running `50 ms`) campaigns remain open.
