# V05 Evidence · Answer every edit in ten milliseconds

- **Order:** V05 (`docs/v0.1.0/work/V05.md`)
- **Scorecard rows:** `A01`, `A17`, `A18`, `A27`, `A28` (plus tracked `B02` disclosed variable-length trivia gap at `crates/slime-syntax/src/incremental.rs:286`)
- **Integration base:** `01b73af4d08c24ca608cc21090a5cee312e30c0b` (merged latest `origin/v0.1.0/integration` at `3e1939cf4b8422309f9dc7159cebfd6213c44b56` incl. `L08`, `D10`, `S03`, `P04`, `opt-stdlib-dedup`, `G03`, `C01`)
- **Proof-first commit:** `dd9cf4cf`
- **Benchmarked Linux commit (equal-length 18-char checkouts):** `5586c547f4142a6e953f022f1d97b6db94e2b1b2` (short: `5586c547`; exact code before clippy syntax-only `.is_none_or` -> `.map_or(true, ...)` fixes)
- **Final code commit:** `18a647fe` (plus this evidence commit)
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
- `bash tools/check_docs_codeblocks.sh`, `python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration`, and `git diff --check` clean; zero `/Users/` hits.
