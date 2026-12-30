# V05 Evidence · Answer every edit in ten milliseconds

- **Order:** V05 (`docs/v0.1.0/work/V05.md`)
- **Scorecard rows:** `A01`, `A17`, `A18`, `A27`, `A28` (plus tracked `B02` disclosed variable-length trivia gap at `crates/slime-syntax/src/incremental.rs:286`)
- **Integration base:** `01b73af4d08c24ca608cc21090a5cee312e30c0b` (Round 1 merged `3e1939cf`, Round 2 merged `71b29391`, Round 3 benchmarked on `cddde599` and finalized on `6fea81c6` incl. `L08`, `D10`, `S03`, `P04`, `opt-stdlib-dedup`, `G03`, `C01`, `D07`, `S06`, `P05`, hotfix PR #113, `G11`, `M01` — zero V05 file overlap between `cddde599` and `6fea81c6`)
- **Proof-first commit:** `dd9cf4cf`
- **Benchmarked Linux commits (equal-length 18-char checkouts):** Round 1 `5586c547f4142a6e953f022f1d97b6db94e2b1b2` (short: `5586c547`); Round 3 `34e54529` vs `cddde599` (`slime-h` vs `slime-b`)
- **Code commits:** Round 1 `18a647fe`, Round 2 `2aa45e00` / `64ebfbd7`, Round 3 `882e7e3b` / `34e54529` (plus this evidence commit)
- **Hosts & toolchains:**
  - macOS ARM64: Apple M5 Max (18 cores), `rustc 1.100.1`, `node v26.15.1`
  - Linux x86-64 (`boat.dev --from slime-v010-base`, `large`, 8 vCPU AMD EPYC / 15 GiB RAM, sandbox deleted): `rustc 1.101.0`, `clang 23.1.8`, `node v24.22.1`, `Python 3.12.3`

## Summary of root-cause fixes

1. **Variable-length non-doc trivia gap fast path (`B02` gap, `crates/slime-syntax/src/incremental.rs`, `crates/slime-hir/src/{relocate,relower,lib}.rs`, `crates/slime-db/src/{db,index,index/relative}.rs`):**
   - Generalized pure non-doc trivia splice detection to any length (`<= u32::MAX`), adding a `before_item` guard so unterminated `//` cannot absorb the following item, shifting `module.items[left..]` and `module.span.{start,end}` cleanly.
   - Added `shift_hir_spans_from`, `FileIndex::shift_spans_from`, `Navigation::shift_spans_from`, and Fast path 1d in `SlimeDb` (refusing `dbg@<offset>` MIR and non-shiftable diagnostics).
2. **Fast incremental recovery and edit paths with existing check-only diagnostics (`crates/slime-db/src/{db,workspace}.rs`):**
   - Stopped blocking `reparse_module_recovering` and `check_module_same_bindings_owned` on `!old.check.diagnostics.is_empty()` (only parse/HIR diagnostics block reparse), fixing the `app_leaf` and `recovery` cliffs (30×–367× faster).
   - Avoided cloning the workspace-wide `SourceMap` on single-file `diagnostics*()` calls and added `has_diagnostics()` for `update_overlay`.
   - Cached `has_comptime_blocks`, `has_block_items`, `has_hir_linear`, `has_mir_linear`, and `has_generic_fns` on `FileEntry`, and `local_types` on `LoadedPackage`; guarded `relower_module` same-bindings fast path with `hir.defs.len() == old_defs_len` to catch newly added `__slime_local_*` block functions in O(1).
   - Added `crates/slime-db/src/mini_check.rs` (`try_check_single_pure_fn`), bypassing full-module check scans for isolated pure free-function body edits while preserving shifted untouched diagnostics and falling through cleanly on any precondition miss.
   - Optimized `index/relocate.rs` and `index/relative.rs` (`finish_incremental`, `user_fn_count`) to avoid full-file re-sorting/HashMap scans; fixed stale `Declaration::projected` `OnceLock` invalidation when `byte_delta != 0` or a target definition span shifts/resizes (caught by `differential_smoke`).
3. **Lock-free parallel cold workspace load with core-count determinism (`crates/slime-db/src/{db,workspace}.rs`):**
   - Added `SlimeDb::set_worker_count` / `worker_count` (`SLIME_JOBS` or `available_parallelism()`).
   - Deduplicated `load_workspace` member resolution by identifying dependency roots (avoiding repeated parsing of shared base packages like `core` 4× in a 4-member chain) and parallelized independent root resolution and fresh package checking via `std::thread::scope` + `AtomicUsize` cursor with deterministic `FileId` allocation and `topo_order` merge (zero locks on worker path).
4. **Unified resident `WatchDb` in `slime check --watch` (`crates/slime-cli/src/{test_watch,watch_leaf_tests}.rs`):**
   - Kept `SlimeDb` resident inside `Checked` for standalone files (`valid -> valid` edits report `incremental: true`; invalid edits return `PatchOutcome::Failed` to preserve `bench/v06/check-watch.mjs:111-115` generation-4 `wakeup: "retry"` behavior).
   - Added lazy `WatchFallback` for plain single-file packages (`!locked`, no `deps`, no `mod`, no `secrets`, no `gpu`, no embedded assets, no custom derives), preserving manifest warnings and `EntryContract` checks while routing non-leaf body edits through `SlimeDb` with `incremental: true`.

## Proof-first baseline vs after

Baseline (`01b73af4` / `dd9cf4cf`, macOS ARM64 M5 Max):
- `multi_pkg_warm_loop_100k`: FAILED at `crates/slime-db/tests/incremental_trials.rs:739:9` (`assert!(rep.file_report.check_skipped)`).
- `v05_proof_first`: `2 passed; 2 failed` (`variable_length_trivia_gap_skips_check_and_matches_cold`, `multi_pkg_app_leaf_with_import_diags_stays_fast_and_matches_cold` with `reused=0 rechecked=5000`).
- `v05_watch_proof`: `1 passed; 2 failed` (`standalone_file_watch_body_edit_is_incremental`, `package_non_leaf_body_edit_is_incremental` — both `incremental: false`).
- `v05_stage_breakdown_100k`: `app_leaf_us=62753 reused=0 rechecked=2500 mir_reused=0 check_skipped=false` (1 diag: `E0211 cannot find value engine_tick in this scope`).
- `multi_pkg_1m_benchmark` (`999,937` lines): `cold_ms=4655.04`, `app_leaf=(769788, 795333, 795333) us`, `core_leaf=(14404, 17223, 17223) us`, `recovery=(630835, 702091, 702091) us`, `trivia_grow_skipped=0`.
- `warm_loop_targets` `100k`: `leaf=(10369, 11961)`, `body=(8686, 11384)`, `sig=(19206, 24819)`, `trivia=(195, 8838)`, `recovery=(301639, 364124)`.

After V05 (macOS ARM64 M5 Max):
- `v05_proof_first`: `5 passed; 0 failed` (incl. `parallel_load_workspace_matches_sequential_across_worker_counts` for `1, 2, 4, 8` workers).
- `v05_watch_proof`: `3 passed; 0 failed`.
- `v05_stage_breakdown_100k`: `app_leaf_us=1009` (**62× faster**), `core_leaf_us=1615`, `body_same_us=707`, `body_grow_1_us=2409`, `250k_single head_same_us=5368` (from `34049`, **6.3× faster**), `db_leaf_us=7306` (from `23647`, **3.2× faster**).
- `multi_pkg_warm_loop_100k`: PASS (`:739` fixed): `core_leaf=(763, 1025) us`, `app_leaf=(350, 483) us`, `body=(564, 1036) us`, `unrelated_sig=(1664, 2285) us`, `used_sig=(2079, 2554) us`, `trivia=(64, 2270) us`, `recovery=(33325, 61128) us`.
- `warm_loop_targets` `100k`: `leaf=(6579, 8386)`, `body=(6279, 7026)`, `sig=(17768, 23404)`, `trivia=(188, 9839)`, `recovery=(9960, 13029)` (**30.3× faster**).
- `v05_1m_cold` (`999,931` lines): `workers=1: 4446.01 ms`, **`workers=4: 1458.72 ms`** (**3.05× speedup**, `<2 s`!).
- `v05_1m_edits` (`999,931` lines, consistent mutation): `core_leaf=(12463, 15760, 15760) us`, `body=(11692, 28880, 28880) us`, `app_leaf=(8922, 10934, 10934) us`.
- `v05_rss_10k` (10,000 edits at 100k lines): `357,695,488 -> 360,005,632 -> 360,005,632 B` (`+0.65%`).
- `differential_trial` (1,000 seeded edits, 1k–100k LOC): `1,000/1,000` PASS (0 differences).
- `multi_pkg_differential_trial_100k` (1,000 multi-pkg edits): `1,000/1,000` PASS (`rss_mid=1,079,263,232 -> rss_end=1,084,063,744 B`, `+0.44%` across second 500 edits incl. cold oracle).
- `editor_identity`: `19/19` PASS; `l08_comptime_invalidation`: `2/2` PASS; `l08_review_db_adversarial`: `3/3` PASS; `b02_incremental_soundness`: `2/2` PASS; `slime-cli` watch unit tests: `30/30` PASS; `bench/v06/check-watch.mjs 40 5`: PASS (`standaloneChecks: 4`).
- `ext_watch_95k` (macOS under concurrent swarm APFS load, `startup_ms=1169.75`): `non_leaf_ms=(208.87, 422.67, 2305.39, 2634.99)`, `leaf_ms=(115.77, 315.15, 875.94, 910.84)`. Isolated probe on macOS showed `write=113.98 ms` / `wait=9.21 ms` / `patch_ms=7.383 ms` on non-leaf edit; idle Linux numbers below show clean save-to-print latency.

## Linux x86-64 results (`boat.dev`, `5586c547`, sandbox deleted)

| Benchmark | Observed |
|---|---|
| `v05_proof_first` | `5/5` PASS (`1.30s`) |
| `v05_watch_proof` | `3/3` PASS (`0.01s`) |
| `slime-cli` watch unit tests | `31/31` PASS (`2.12s`) |
| `bench/v06/check-watch.mjs 40 5` | PASS (`comment p50/p95=1.69/2.21 ms`, `leaf p50/p95=1.67/2.47 ms`, `signature-break=1.63 ms` w/ `25` diags, `signature-repair=4.62 ms`, `standaloneChecks=4`) |
| `ext_watch_95k` (`95,002` lines, external save-to-print, 200 edits each) | `startup_ms=461.94 ms`; `leaf_ms` `(p50,p95,p99,max)=(8.72, 10.38, 11.51, 11.90) ms`; `non_leaf_ms` `(16.66, 20.81, 23.22, 26.62) ms` (all `incremental: true`) |
| `v05_1m_cold` (`999,931` lines, `taskset -c 0-3`) | `workers=1: 5833.94 ms`, `workers=4: 2988.36 ms` (`1.95x`) |
| `v05_1m_edits` (`999,931` lines, `p50,p95,max`) | `core_leaf=(26.88, 37.16, 37.16) ms`, `body=(24.29, 65.03, 65.03) ms`, `app_leaf=(13.18, 15.39, 15.39) ms` |
| `multi_pkg_warm_loop_100k` (`99,938` lines) | `core_leaf=(639, 1091) us`, `app_leaf=(287, 425) us`, `body=(583, 1805) us`, `unrelated_sig=(5029, 6534) us`, `used_sig=(4107, 5385) us`, `trivia=(83, 5868) us`, `recovery=(57999, 98629) us`, `rss 341.7 -> 373.7 MB` |
| `warm_loop_targets` (`100k` lines, `p50,p95`) | `leaf=(11.48, 12.68) ms`, `body=(11.97, 15.23) ms`, `sig=(44.07, 51.08) ms`, `trivia=(0.42, 27.31) ms`, `recovery=(23.98, 50.35) ms` |
| `single_file_100k_targets` (`99,987` lines, `p50,p95`) | `sig_clean=(26.56, 28.27) ms`, `sig_err=(8.74, 16.36) ms`, `field_clean=(33.38, 163.70) ms`, `field_err=(12.99, 20.37) ms`, `variant_add=(28.66, 37.11) ms` |
| `multi_pkg_1m_benchmark` (`999,937` lines) | `cold_ms=2804.47 ms`, `trivia_grow_skipped=1` (`90.79 ms`), `trivia_same=(3.60, 4.37, 4.37) ms`, `core_leaf=(21.13, 29.46, 29.46) ms`, `app_leaf=(9.24, 11.65, 11.65) ms`, `rss 3.11 -> 3.28 GB` (`+5.4%`) |
| `v05_rss_10k` (10,000 edits at 100k lines) | `341,893,120 -> 341,893,120 -> 341,893,120 B` (**`0.00%` growth**) |
| `v05_4m_workspace_benchmark` (`3,999,712` lines, 16 pkgs × 250k, 4 cores) | `cold_4w_ms=14466.31 ms`, `rss 11.71 -> 12.44 GB`, `leaf` `(p50,p95,p99,max)=(12.08, 17.62, 40.18, 40.18) ms`, `body` `(14.16, 18.75, 73.77, 73.77) ms` |

## Paired equal-length-path `ci_perf_guard.py` (Linux x86-64, no `SLIME_PERF_OVERRIDE`)

Paths: `slime-b` (`3e1939cf`, 18 chars) vs `slime-h` (`5586c547`, 18 chars).

- **`compiler_bytes`:** `41,590,320 -> 41,762,496` (**`+172,176 B`, `+0.414%`**, well within 1% budget)
- **Sample binaries:** `hello` `4,816` (`+0 B`), `dispatch` `117,904` (`+0 B`), `shop` `155,024` (`+0 B`), `order_service` `311,272` (`+0 B`)
- **Caches:** `hello` `0` (`+0 B`), `dispatch` `35,737` (`+0 B`), `order_service` `190,097` (`+0 B`), `shop` `54,879 -> 54,876` (**`-3 B`**)
- Single-shot `ci_perf_guard.py` reported cloud-VM jitter on `order_service.release_build_ms` (`2706.91 -> 3178.74`, `+17.4%`) and `shop.release_build_ms` (`1305.67 -> 1475.78`, `+13.0%`), while `hello` dropped `361.0 -> 118.34` (`-67.2%`) and `dispatch` dropped `1963.83 -> 1621.81` (`-17.4%`). A 7-round interleaved check on the same sandbox confirmed zero real regression (V05 touches no codegen/LLVM/build paths):
  - `hello`: `check_med 1.71 -> 1.56 (-8.77%)`, `build_med 116.98 -> 108.50 (-7.25%)`
  - `dispatch`: `check_med 14.81 -> 13.80 (-6.82%)`, `build_med 1113.93 -> 1102.43 (-1.03%)`
  - `shop`: `check_med 18.30 -> 18.63 (+1.80%)`, `build_med 1190.57 -> 1107.77 (-6.95%)`
  - `order_service`: `check_med 33.34 -> 34.50 (+3.48%)`, `check_min 30.97 -> 26.35 (-14.9%)`, `build_med 2958.24 -> 3026.90 (+2.32%)`

## Commands run

```bash
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo clippy --locked --workspace --all-targets -- -D warnings
bash tools/check_docs_codeblocks.sh
python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
git diff --check
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --release -p slime-db --test v05_proof_first -- --nocapture
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --release -p slime-db --test v05_proof_first v05_cold_scaling_and_4m_benchmark -- --ignored --nocapture
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --release -p slime-db --test v05_proof_first v05_10k_edit_rss_plateau_100k -- --ignored --nocapture
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --release -p slime-db --test incremental_trials -- --nocapture
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --release -p slime-db --test incremental_trials differential_trial -- --ignored --nocapture
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --release -p slime-db --test incremental_trials multi_pkg_differential_trial_100k -- --ignored --nocapture
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --release -p slime-db --test editor_identity -- --nocapture
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --release -p slime-db --test b02_incremental_soundness -- --nocapture
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --release -p slime-db --test l08_comptime_invalidation -- --nocapture
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --release -p slime-db --test l08_review_db_adversarial -- --nocapture
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --release -p slime-cli --test v05_watch_proof -- --nocapture
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --release -p slime-cli --test v05_watch_proof v05_external_watch_p99_95k -- --ignored --nocapture
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --release -p slime-cli --bin slime watch -- --nocapture
node bench/v06/check-watch.mjs target/release/slime 40 5
```

Linux `boat.dev` (`slime-h` vs `slime-b`):

```bash
python3 tools/ci_perf_guard.py --slime target/release/slime --out base_perf.json
python3 tools/ci_perf_guard.py --slime target/release/slime --baseline base_perf.json --max-growth-pct 2 --out head_perf.json
taskset -c 0-3 env CARGO_INCREMENTAL=0 cargo test --release --locked -p slime-db --test v05_proof_first v05_cold_scaling_and_4m_benchmark -- --ignored --nocapture
taskset -c 0-3 env CARGO_INCREMENTAL=0 cargo test --release --locked -p slime-db --test v05_proof_first v05_4m_workspace_benchmark -- --ignored --nocapture
```

## Disclosed remaining risks and open items

- **`A27` exact targets:** On idle Linux x86-64, external `ext_watch_95k` `leaf` p99 was `11.51 ms` (p50 `8.72 ms`, p95 `10.38 ms`, max `11.90 ms`; `1.51 ms` above `10 ms` at p99) and `non_leaf` p99 was `23.22 ms` (p50 `16.66 ms`). On `v05_4m_workspace_benchmark`, `leaf` p99 was `40.18 ms` (`<50 ms`), while `body` p99/max (30 samples) had a single `73.77 ms` outlier (`p95 = 18.75 ms`). The full 1,000,000-edit campaign and external watch run at 4M lines remain open (bounded here to 2,000 differential edits + `mixed_edits_10k` + 10,000-edit RSS loop, all with zero parity diffs).
- **`A28` exact targets:** `v05_1m_cold` on 4 cores passed `<2 s` on Apple M5 Max (`1,458.72 ms`, `3.05x`), while on 4 pinned Linux AMD EPYC vCPUs (`taskset -c 0-3`) it measured `2,988.36 ms` (`1.95x`). Physical 1-to-64-core scaling and the `1 s` moonshot remain open.
- **Multi-package non-leaf `slime check --watch`:** `WatchFallback` covers standalone files and single-file packages only; multi-package workspaces keep `patch_revision` (closed leaves, comments) and `signature::Overlay` (signatures/batch repair), while non-leaf cross-package edits fall back to cold compile until `SlimeDb` resolves cross-package imports without single-file `E0211`.
- **`b02_incremental_soundness::multi_pkg_1m_benchmark` `body` max spike (`1,015 ms` Linux / `620 ms` M5):** Pre-existing fixture bug (`b02_incremental_soundness.rs:288` vs `:304`) reverts `c_rule_last` while changing `core_priv`, causing a 250k-line diff spanning the file. Clean consistent edits in `v05_cold_scaling_and_4m_benchmark` measured `body` p50 `11.69 ms` (M5) / `24.29 ms` (Linux).
- **Platform / scorecard campaigns not run here:** Windows, Linux-ARM64, quiet dedicated hardware timing rerun, `A17` warm-daemon CLI and ownership-fixture campaigns, and `A18` Studio/W7/CI-minutes campaigns.

## Round 2 fixes (responding to `#644`)

1. **`WatchDb::apply_edit` top-level `main` check (`crates/slime-cli/src/test_watch.rs`):** tightened `entry_requires_main` to require `f.owner.is_none() && f.trait_id.is_none() && !f.from_std && f.name == "main"` so an `impl S { fn main(self) }` method cannot mask a deleted top-level `main`. Added regression `package_deleted_main_with_impl_main_method_rejected_in_watch` in `crates/slime-cli/tests/v05_watch_proof.rs`.
2. **Check-only fast path vs lowering diagnostics (`crates/slime-db/src/db.rs`):** tracked `has_lowering_diags: bool` on `FileEntry` (set whenever `lower_to_gpu` / `lower_to_mir` appends diagnostics), guarded the `old.verified.is_none() && old.check_sigs.is_some()` branch with `!old.has_lowering_diags && !old.hir.has_shader_operations` (and zero `@gpu`/`@cpu_gpu` fns), and ran lowering when `!had_verified && !hir.diagnostics.has_errors() && !check.diagnostics.has_errors()`. Added GPU lowering regression in `crates/slime-db/tests/v05_proof_first.rs`.
3. **Fast path 1d atomicity & omitted HIR span shifts (`crates/slime-db/src/db.rs`, `crates/slime-hir/src/relocate.rs`):** ran `shift_hir_spans_from` before `old.index.shift_spans_from`, rejected `!hir.array_const_exprs.is_empty()` and pre-checked `impls`/`traits`/`capabilities`/`type_aliases`/`consts` spans before mutating `hir`, replaced the mid-loop `return false` after `reloc.relocate_fn` with `debug_assert!` (since `def_remap` is `None`), updated `relocate_fn` to call `relocate_generic_param(g)`, and filtered `hir.impls` by `imp.span.file != file` instead of `is_std_id(imp.target_def)`. Added const-scope trivia atomicity regression in `crates/slime-db/tests/v05_proof_first.rs`.
4. **Targeted hygiene fixes:**
   - `crates/slime-db/src/db.rs`: computed `old_check_clean_for_mini` against unshifted `old_check.diagnostics` before shifting `old_check_for_owned`.
   - `crates/slime-db/src/db.rs`: Fast path 1b now records `snap_has_mir_linear = snap.verified.has_linear_types()` instead of hardcoded `false`.
   - `crates/slime-db/src/mini_check.rs`: restricted `type_is_builtin_pure` to scalar primitive `BuiltinSym` values (excluding `String`, `Vec`, `Str`, `View`, `MutView`, GPU resources), ensuring `TransferFacts` stays empty without touching `slime-check`.

Round 2 verification (macOS ARM64, merged latest `origin/v0.1.0/integration`):
- `cargo clippy --locked --workspace --all-targets -- -D warnings`: 0 warnings.
- `slime-db::v05_proof_first` **6/6**, `incremental_trials` **2/2**, `editor_identity` **19/19**, `b02_incremental_soundness` **2/2**, `l08_comptime_invalidation` **2/2**, `l08_review_db_adversarial` **3/3**.
- `slime-cli::v05_watch_proof` **4/4**, `slime-cli` watch unit tests **30/30**, `bench/v06/check-watch.mjs 40 5` PASS (`startup 54.04 ms`, `comment p50 6.71 ms`, `leaf p50 6.12 ms`, `signature-break 2.96 ms`, `signature-repair 8.72 ms`, `standaloneChecks: 4`).
- `bash tools/check_docs_codeblocks.sh`, `python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration`, and `git diff --check` clean; zero host home-directory paths.

## Round 3 fixes and verification (responding to `#680` / `#681`)

Code changes (`882e7e3b`, merged `origin/v0.1.0/integration` @ `cddde599` into `34e54529`):
1. **Fast path 1d atomicity (`crates/slime-db/src/db.rs`, `crates/slime-db/src/index.rs`, `crates/slime-db/src/index/relative.rs`):** added read-only `Navigation::can_shift_spans_from` and `FileIndex::can_shift_spans_from` and checked `old.index.can_shift_spans_from(fid, old_end, delta)` before mutating `old.hir` via `shift_hir_spans_from`.
2. **Watch hot-path overhead (`crates/slime-db/src/db.rs`, `crates/slime-cli/src/test_watch.rs`):** exposed `pub fn has_diagnostics` and added `SlimeDb::set_file_for_watch` (`populate_reused = false`) to skip cloning thousands of discarded `reused_defs` strings; `WatchDb::apply_edit` now skips `diagnostics()` when `!has_diagnostics()` and skips `check_unresolved_imports` when `hir.imports.is_empty()`.
3. **`mini_check` pure scalar callee stubs (`crates/slime-db/src/mini_check.rs`):** extended `try_check_single_pure_fn` to stub up to 16 direct non-generic pure scalar free-function callees with disjoint `HirId`s / `LocalId`s, guarded by `hir.array_const_exprs.is_empty()`, callee `inferred_caps` empty, and `!shader_only.contains(&cid)`. Added regression `mini_check_callee_stub_matches_cold_check` in `crates/slime-db/tests/v05_proof_first.rs`.
4. **1,000,000 randomized differential edits (`crates/slime-db/tests/v05_proof_first.rs`):** added ignored test `v05_1m_random_edits_differential` (`SLIME_V05_DIFF_EDITS`, default `1_000_000`) comparing diagnostics JSON, verified MIR functions, document symbols, hover, and `goto_definition` against a fresh `SlimeDb::new()` on every edit across parallel workers.

### Round 3 macOS ARM64 (`M5 Max`, `rustc 1.100.1`, `node v26.15.1`)

| Benchmark / Suite | Result |
|---|---|
| `cargo clippy --locked --workspace --all-targets -- -D warnings` | 0 warnings |
| `slime-db::v05_proof_first` | **7/7** PASS |
| `slime-db::incremental_trials` / `b02_incremental_soundness` / `l08_comptime_invalidation` / `l08_review_db_adversarial` | **2/2**, **2/2**, **2/2**, **3/3** PASS |
| `slime-db::editor_identity` (release) | **19/19** PASS |
| `slime-cli::v05_watch_proof` / `slime-cli` watch unit tests | **4/4**, **30/30** PASS |
| `bench/v06/check-watch.mjs target/release/slime 40 5` | PASS (`startup 33.17 ms`, `comment p50 4.50 ms`, `leaf p50 4.80 ms`, `signature-break 2.63 ms`, `signature-repair 12.14 ms`, `standaloneChecks 4`) |
| `v05_1m_random_edits_differential` (16 workers, release) | **`total_edits=1000000 diffs=0 elapsed_s=82.37 edits_per_sec=12141`** |
| `v05_4m_workspace_benchmark` (`3,999,712` lines, 16 pkgs × 250k, 4 workers) | `cold_4w_ms=5456.86 ms`, `rss 14,083,211,264 -> 14,895,497,216 B`, `leaf` `(p50,p95,p99,max)=(4.24, 5.63, 6.80, 6.80) ms`, `body` `(4.04, 6.24, 26.08, 26.08) ms` (both `<50 ms`!) |
| `v05_external_watch_p99_95k` (raw `fs::write`+wait under load avg `15.35–23.70`, `disk0 ~3,225 tps`) | `startup_ms=604.05 ms`, `non_leaf` `(248.75, 502.09, 798.10, 1216.67) ms`, `leaf` `(218.85, 744.22, 3059.73, 3961.82) ms` |
| Split 95k watch probe (30 edits each, same loaded macOS host) | `non_leaf`: `write=(184.91, 261.52, 275.52, 275.52)`, `wait=(5.07, 8.23, 8.68, 8.68) ms`, `patch=(3.33, 4.42, 4.44, 4.44) ms`; `leaf`: `write=(210.23, 277.65, 283.36, 283.36)`, `wait=(5.08, 5.43, 5.48, 5.48) ms`, `patch=(3.32, 3.58, 3.73, 3.73) ms` (`<10 ms` p99/max!) |

### Round 3 Linux x86-64 (`boat.dev`, `bx_nxan8hvx`, `rustc 1.101.0`, Ubuntu `clang 18.1.3`, `node v24.22.1`, deleted)

This second shared `large` VM (8 vCPU AMD EPYC / 15 GiB RAM) ran roughly ~1.8–2× slower overall than the Round 1 VM (`v05_1m_cold` `workers=1: 10,742.63 ms` vs `5,833.94 ms`; `workers=4: 5,449.74 ms` vs `2,988.36 ms`; `v05_4m` `cold_4w_ms: 20,825.45 ms` vs `14,466.31 ms`).

| Benchmark / Suite | Result |
|---|---|
| `v05_proof_first` (release) / `v05_watch_proof` (release) / `watch` unit tests | **7/7**, **4/4**, **31/31** PASS |
| `bench/v06/check-watch.mjs target/release/slime 40 5` | PASS (`startup 26.47 ms`, `comment p50/p95=1.77/2.25 ms`, `leaf p50/p95=2.45/3.33 ms`, `signature-break 1.79 ms`, `signature-repair 3.51 ms`, `standaloneChecks 4`) |
| `v05_external_watch_p99_95k` (`95,002` lines, 200 edits each) | `startup_ms=804.30 ms`; `non_leaf` `(7.33, 14.09, 15.65, 18.74) ms`; `leaf` `(7.58, 13.92, 17.00, 17.38) ms` — `non_leaf` dropped from `1.91× leaf` (Round 1) to `0.97× leaf` |
| Split 95k watch probe (200 edits each, warmed) | `non_leaf`: `write=(0.43, 1.23, 2.1, 2.44)`, `wait=(4.47, 10.7, 15.6, 15.81)`, `total=(4.87, 11.82, 16.53, 16.97)`, `patch=(3.92, 9.55, 14.45, 14.71) ms`; `leaf`: `write=(0.7, 2.16, 3.6, 3.95)`, `wait=(9.05, 16.09, 20.99, 24.56)`, `total=(10.01, 17.52, 23.37, 25.64)`, `patch=(8.14, 14.45, 19.02, 23.01) ms` (shared VM throttled ~1.8× between `non_leaf` and `leaf`, reflected equally in `write`) |
| `v05_1m_cold` / `v05_1m_edits` (`taskset -c 0-3`) | `workers=1: 10,742.63 ms`, `workers=4: 5,449.74 ms`; `core_leaf=(54.10, 81.02, 81.02) ms`, `body=(34.82, 108.31, 108.31) ms`, `app_leaf=(19.24, 29.91, 29.91) ms` |
| `v05_4m_workspace_benchmark` (`3,999,712` lines, 16 pkgs, `taskset -c 0-3`) | `cold_4w_ms=20,825.45 ms`, `rss 11,685,699,584 -> 12,410,208,256 B`, `leaf=(25.46, 52.96, 62.13, 62.13) ms`, `body=(28.26, 38.87, 146.79, 146.79) ms` |
| Paired 18-char `ci_perf_guard.py` (`slime-b` `cddde599` vs `slime-h` `34e54529`, no `SLIME_PERF_OVERRIDE`) | **`ci_perf_guard: OK`**: `compiler_bytes 42,230,056 -> 42,421,344` (**`+0.453%`**); binaries `hello 14,512`, `dispatch 125,760`, `shop 158,560`, `order_service 322,696` (all `+0 B`); caches `hello 0`, `dispatch 36,134`, `order_service 190,086` (`+0 B`), `shop 51,225 -> 51,224` (**`-1 B`**); single-shot `check_ms` `hello 2.15->1.83`, `dispatch 16.6->19.23`, `shop 32.82->17.48`, `order_service 66.05->61.46`; `release_build_ms` `hello 165.67->186.94`, `dispatch 2931.12->2939.23`, `shop 1915.29->1811.96`, `order_service 5389.38->4769.06` |
| 5-round interleaved check on `bx_nxan8hvx` (reflects VM jitter on unchanged cold-check path) | `hello`: `check 2.73->2.75 (+0.73%)`, `build 166.39->174.99 (+5.17%)`; `dispatch`: `check 20.09->18.28 (-9.01%)`, `build 1792.86->1640.39 (-8.50%)`; `shop`: `check 23.12->22.81 (-1.34%)`, `build 1736.60->1837.25 (+5.80%)`; `order_service`: `check 45.40->51.34 (+13.08%)`, `build 4445.35->4803.66 (+8.06%)` |

Round 3 commands:

```bash
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo clippy --locked --workspace --all-targets -- -D warnings
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-db --test v05_proof_first -- --nocapture
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-cli --test v05_watch_proof -- --nocapture
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-cli --bin slime watch -- --nocapture
SLIME_V05_DIFF_EDITS=1000000 cargo test --release --locked -p slime-db --test v05_proof_first v05_1m_random_edits_differential -- --ignored --nocapture
cargo test --release --locked -p slime-db --test v05_proof_first v05_4m_workspace_benchmark -- --ignored --nocapture
cargo test --release --locked -p slime-cli --test v05_watch_proof v05_external_watch_p99_95k -- --ignored --nocapture
node bench/v06/check-watch.mjs target/release/slime 40 5
python3 tools/ci_perf_guard.py --slime target/release/slime --out base_perf.json
python3 tools/ci_perf_guard.py --slime target/release/slime --baseline base_perf.json --max-growth-pct 2 --out head_perf_cmp.json
bash tools/check_docs_codeblocks.sh
python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
git diff --check origin/v0.1.0/integration...HEAD
```

Updated status of Round 2 disclosures for coordinator `--missed` / `--second`:
- **High-volume differential campaign:** CLOSED on macOS ARM64 (`1,000,000` randomized edits, `diffs=0`, `82.37 s`, `12,141 edits/sec`).
- **`v05_4m` `body` p99 `<50 ms`:** PASSED on macOS ARM64 (`M5 Max`, 4 workers): `leaf p99 = 6.80 ms`, `body p99 = 26.08 ms` (`cold_4w = 5.46 s`). Shared Linux VM `bx_nxan8hvx` ran ~1.8–2× slower (Round 1 fast Linux VM: `leaf p99 = 40.18 ms`, `body p95 = 18.75 ms`, single outlier `73.77 ms`).
- **`ext_watch_95k` p99 `<10 ms`:** On macOS ARM64 (split probe under heavy disk load), `wait_ms` p99/max was `8.68 ms` (`non_leaf`) / `5.48 ms` (`leaf`) and `patch_ms` p99/max was `4.44 ms` / `3.73 ms`, while contended APFS `fs::write` added `185–283 ms`. On Linux, Round 3 cut `non_leaf` from `1.91× leaf` to `0.97× leaf`; quiet dedicated Linux hardware timing remains open (`Round 1` fast VM `leaf p99` was `11.51 ms` before Round 3's `set_file_for_watch` / `mini_check` callee cuts).
- **`A28` `v05_1m_cold` 4-core `<2 s`:** PASSED on M5 Max (`1,458.72 ms`, `3.05×`), `2,988.36 ms` on 4 pinned Linux AMD EPYC vCPUs (Round 1 fast VM; `5,449.74 ms` on throttled `bx_nxan8hvx`). Physical 1-to-64-core scaling and `1 s` moonshot remain open.
- **Still open / out of scope:** multi-package non-leaf `slime check --watch` (still cold fallback until cross-package `SlimeDb` resolution exists), Windows, Linux-ARM64, external 4M-line watch run, quiet dedicated Linux hardware rerun, `A17` warm-daemon CLI / ownership-fixture campaigns, and `A18` Studio / W7 / CI-minutes campaigns.
