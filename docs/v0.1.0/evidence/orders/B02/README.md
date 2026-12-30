# B02 — Make builds scale with the edit

**Agent:** `b02-builder`
**Work branch:** `v0.1.0/work/B02-make-builds-scale-with-the-edit`
**Base at start:** `v0.1.0/integration` at `1a45942bb799905dc53ed162a242271f679154c5`
**Current merged integration base:** `v0.1.0/integration` at `614019d7d614397f414ba33611e1719d5ad1effc` (includes `next`, `L01`, PR #62, `S01`, `B01`, PR #63, PR #64 `std-prune`, `T01`, `T08`, PR #66 `cgu.rs` `250534ebdc8f4b6430e7fb16041df12ec39e3906`, `D02`, `S02`, `L02`, PR #72 `output.rs` split, and PR #71 follow-ups)
**B02 commits on branch:**
- `d97f06a635d1f67d824108b7fc51f61ff710b74b` — failing baseline proofs (5 files, `+607`)
- `88fcb3ec814e9a760d5638f7b5e52a46536d4fbf` — incremental reuse, cache soundness, MIR relocation, and LSP cancellation fixes (13 files, `+845 / -214`)
- `2cf5d068f2f98bae3ac8c9713774b71d3b93d34b` — merge `origin/v0.1.0/integration` (`250534eb`)
- `257efa3be24e6f226f383e0f12332553ceeb7756` — line-aware CGU partitioning and linkage rewrite scoping (2 files, `+290 / -47`)
- `a50a7c02c088f64fcbf01eef8360df2e2071ab16` — merge `origin/v0.1.0/integration` (`3099f65c`, `D02`)
- `aebb765b80062815a98aa5e275a8637812078354` — merge `origin/v0.1.0/integration` (`614019d7`, `S02`, `L02`, PR #72, PR #71)
- Final commit adds this evidence file and cleans up two `unused_assignments` warnings plus splits `trivia_grow` vs `trivia_same` in `crates/slime-db/tests/b02_incremental_soundness.rs` (`#[ignore] fn multi_pkg_1m_benchmark`).
- Round 2 fixes (`#241`, after `3a8d4564` review return): 3 CGU partitioner defects in `crates/slime-llvm/src/runtime/cgu.rs` + 3 regressions in `crates/slime-llvm/tests/b02_cgu_soundness.rs`.

**Hosts / toolchains measured:**
- **macOS ARM64 (local):** `Darwin 27.3.0 arm64` (`Apple M5 Max`, 18 CPUs, `137438953472` B RAM), `rustc 1.100.1 (20ddd0171 2026-11-25)`, `Homebrew clang version 23.1.8`, Node `v26.15.1`
- **Linux x86-64 (disposable `boat.dev` sandbox, deleted after runs):** `Linux 7.0.0-44-generic x86_64` (Ubuntu 24.04, `AMD EPYC`, 8 vCPU, `15Gi` RAM), `rustc 1.101.0 (4fe83d837 2026-12-22)`, `Ubuntu clang version 18.1.3 (1ubuntu1)`, Node `v24.22.1`

## Summary of root-cause changes

Delta vs `origin/v0.1.0/integration` (`614019d7`): 17 files (`+1739 / -249` before this evidence file and the 6-line `multi_pkg_1m_benchmark` warning fix). `Cargo.toml` and `Cargo.lock` are unchanged (zero new dependencies).

1. **MIR span relocation & contract matching (`crates/slime-mir/src/ops/function.rs`, `crates/slime-mir/src/ir.rs`, `crates/slime-lower/src/mir_lower.rs`, `crates/slime-hir/src/relower.rs`):**
   - `erase_source_locations`, `can_relocate_source_spans`, and `relocate_spans` (with rollback) now cover `self.carried_transfer[i].span`, fixing the `L01` regression where carried transfer spans stopped relocation.
   - Added `has_embedded_dbg_offset()` to refuse span relocation when `old != new` if `Rvalue::StaticBytes` embeds `dbg@<digits>: ` (fixes `r13_repo_attack` mismatch on `builtin__builtin.dbg.free.slime`).
   - Added `pub fn visit_func_ids` with private exhaustive `visit_intrinsic_func_ids` and `visit_intrinsic_func_ids_mut` (no wildcard arm; covers all 9 `FuncId` fields in `MirIntrinsic`).
   - `registered_function_contract_matches` (`mir_lower.rs:1110`) compares `carried_transfer` by `(&a.value, a.certainty, a.origin)` ignoring `span` (relocation still shifts and verifies every `fact.span` before reuse). Fixes 5 `slime-db::db_suite` failures, `incremental_trials::differential_smoke`, and the `bench/v06/test-plan.mjs:75` regression.
   - `find_local_bound` (`relower.rs:215`) checks `!hir.tests[*idx].params.is_empty() || test_has_locals(&hir.tests[*idx].body)` (fixes `r13_repo_attack` mismatch on `verify_forall.slime`).
2. **Incremental DB hashing, dep tracking & MIR GC (`crates/slime-db/src/{mir_gc,hash,workspace}.rs`):**
   - `mir_gc.rs` deletes the duplicated 130-line `visit_func_ids` copy and delegates directly to `Function::visit_func_ids`, retaining specializations referenced only by call cleanups or `MirIntrinsic` ops.
   - `hash.rs` writes `from_sources.len()` unconditionally for `HirStmtKind::Let` and moves `HirExprKind::FieldProject` discriminator `30 -> 33` (previously collided with `Array`).
   - `workspace.rs` keys `item_dep_projections` by AST index `usize` (previously collided on duplicate `test:<name>`) and guards `incremental_item_range` with `item_count: usize`.
3. **Native/Wasm reuse cache & test plan soundness (`crates/slime-cli/src/native_reuse.rs`, `native_reuse/{units,wasm}.rs`, `test_plan.rs`):**
   - `Key::compiler` rejects unknown Clang override environment variables (`CLANG_CONFIG_FILE_SYSTEM_DIR`, `CLANG_CONFIG_FILE_USER_DIR`, `CCC_OVERRIDE_OPTIONS`, `COMPILER_PATH`, `LIBRARY_PATH`, `LD_PRELOAD`, `DYLD_INSERT_LIBRARIES`) and hashes `SDKROOT/SDKSettings.{plist,json}` when present.
   - `Slot::new` hashes `req.fault_inject`; `units.rs` mixes an 8-hex BLAKE3 digest of `(target_triple, target_cpu, record, fault_inject, is_windows)` into slot names (keeping the `unit0` single-slot layout).
   - `units.rs` and `wasm.rs` `restore` check `symlink_metadata().is_file()` plus `O_NOFOLLOW` on Unix, decode to `unique_tmp_path` (`<pid>.<nanos>.<seq>.tmp`), verify length/trailing bytes/BLAKE3 (and `b"\0asm"` magic for Wasm), and rename atomically.
   - `Plan::open` checks `symlink_metadata().is_file()` plus `O_NOFOLLOW`; `Plan::fingerprint` rejects `m.provider_tests.contains_key(name)` and hashes `m.target`, `m.adapted_slice_elements`, and `m.carried_type_transfer` (excluding `span`); `classify` hashes `m.assertion_messages.get(span)` before `erase_source_locations()`.
4. **LSP cancellation (`crates/slime-lsp/src/server.rs`):**
   - Handles `$/cancelRequest` with bounded `cancelled_ids` / `cancelled_order` (cap 1024, `n:`/`s:` prefixed keys) and returns JSON-RPC `-32800` `"Request cancelled"` for matching IDs without affecting other requests.
5. **CGU partitioner soundness (`crates/slime-llvm/src/runtime/cgu.rs`):**
   - Built on top of PR #66 (`250534eb`), keeping `unquote_symbol`, `rewrite_symbols`, `allocate_promoted_name`, `decl.line`, and `trailer_lines` intact.
   - Line-aware `has_debug_cu`, `find_outside_strings`, `split_global_def`, and `has_unsupported_construct` prevent string literals or comments containing `!llvm.dbg.cu = `, ` = alias `, ` section "..."`, or `global ` from disabling partitioning or corrupting extern declarations.
   - `IrFn.text` stores a `&'a str` slice recorded directly during line scan (removes fragile `llvm_ir[cursor..].find(func.header)` and per-function `String` copy).
   - `replace_linkage_in_prefix` scopes `promote_define_header` to `0..@` and `promote_global_def` to the RHS header prefix before `global ` / `constant `; `global_to_extern` uses `split_global_def` plus `find_outside_strings`.
   - Round 2 (`#241`): `find_outside_strings_pos` backs `rfind_outside_strings` so `global_to_extern` locates `, align ` outside string literals and `;` comments (stripping trailing `;` comments); `define_to_declare` skips `"..."` quoted spans and `;` comments when tracking `(` / `)` depth after `@`; `has_unsupported_construct` checks ` comdat` and ` section "` on `define ` and `declare ` lines outside strings/comments.

## Failing baseline controls and passing fixes

Baseline proof commit: `d97f06a635d1f67d824108b7fc51f61ff710b74b` (plus `crates/slime-llvm/tests/b02_cgu_soundness.rs` run against `250534eb` before `257efa3b`).

```sh
cargo test --locked -p slime-db --lib mir_gc::tests
cargo test --locked -p slime-db --test b02_incremental_soundness
cargo test --locked -p slime-cli --test b02_reuse_soundness
cargo test --locked -p slime-lsp --test b02_cancel
cargo test --locked -p slime-cli --bin slime rejects_provider_tests_and_tracks_target_and_assertion_messages
cargo test --locked -p slime-llvm --test b02_cgu_soundness
```

Observed before vs after:
- `slime-db --lib mir_gc::tests`: before `2 passed; 2 failed` (`retains_specialization_referenced_only_by_call_cleanup`, `retains_specialization_referenced_only_by_mir_intrinsic`); after **`4 passed; 0 failed`**.
- `slime-cli --test b02_reuse_soundness`: before `1 passed; 2 failed` (`units_cache_rejects_symlink_and_isolates_record_slot`, `fault_inject_cannot_reuse_non_fault_injected_native_lib`); after **`3 passed; 0 failed`**.
- `slime-lsp --test b02_cancel`: before `0 passed; 1 failed` (`cancel_request_cancels_matching_id_without_affecting_other_requests`); after **`1 passed; 0 failed`**.
- `slime-cli --bin slime rejects_provider_tests_and_tracks_target_and_assertion_messages`: before `0 passed; 1 failed`; after **`1 passed; 0 failed`** (note: the initial test also called `plan.fingerprint()` directly without resetting `self.seen` instead of `plan.decide()`; updated to call `plan.decide()`).
- `slime-llvm --test b02_cgu_soundness` (against `250534eb`): before `0 passed; 3 failed` (`string_literals_with_ir_keywords_do_not_disable_partitioning_or_corrupt_externs`, `quoted_symbol_containing_linkage_word_is_not_corrupted_on_promotion`, `real_module_constructs_still_disable_partitioning_and_header_comment_is_not_mistaken_for_def`); after (`257efa3b`) **`3 passed; 0 failed`**.
- `slime-db --test b02_incremental_soundness`: `comment_only_edit_skips_check_and_dependents` and `duplicate_test_names_preserve_sibling_dep_projections` **`2 passed; 0 failed; 1 ignored`**.
- `slime-db --test r13_repo_attack` (macOS, prior to merge `a50a7c02`): failed on `verify_forall.slime` (`relower.rs:215`) and `builtin__builtin.dbg.free.slime` (`has_embedded_dbg_offset`); after both fixes **`1 passed; 0 failed`** in `237.02s`.

## Post-merge verification on `aebb765b` (macOS ARM64)

```sh
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2
cargo test --locked -p slime-mir --lib relocation_tests
cargo test --locked -p slime-llvm --lib cgu
cargo test --locked -p slime-llvm --test b02_cgu_soundness --test r19_review_cgu_adversarial
cargo test --locked -p slime-db --lib mir_gc::tests
cargo test --locked -p slime-db --test b02_incremental_soundness --test db_suite --test incremental_trials
cargo test --locked -p slime-lsp --test b02_cancel
cargo test --locked -p slime-cli --bin slime rejects_provider_tests_and_tracks_target_and_assertion_messages
cargo test --locked -p slime-cli --bin slime native_reuse
cargo test --locked -p slime-cli --test b02_reuse_soundness --test cgu_libc_isolation
cargo clippy --locked --workspace --all-targets -- -D warnings
bash tools/check_docs_codeblocks.sh
python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
```

Observed results (exit `0`):
- `slime-mir --lib relocation_tests`: `4 passed; 0 failed` (`0.00s`)
- `slime-llvm --lib cgu`: `4 passed; 0 failed` (`0.01s`)
- `slime-llvm --test b02_cgu_soundness`: `3 passed; 0 failed` (`0.00s`)
- `slime-llvm --test r19_review_cgu_adversarial`: `7 passed; 0 failed` (`0.00s`)
- `slime-db --lib mir_gc::tests`: `4 passed; 0 failed` (`0.01s`)
- `slime-db --test b02_incremental_soundness`: `2 passed; 0 failed; 1 ignored` (`0.04s`)
- `slime-db --test db_suite`: `39 passed; 0 failed` (`0.19s`)
- `slime-db --test incremental_trials`: `2 passed; 0 failed; 8 ignored` (`0.07s`)
- `slime-lsp --test b02_cancel`: `1 passed; 0 failed` (`0.00s`)
- `slime-cli --bin slime rejects_provider_tests_and_tracks_target_and_assertion_messages`: `1 passed; 0 failed` (`0.08s`)
- `slime-cli --bin slime native_reuse`: `1 passed; 0 failed` (`0.01s`)
- `slime-cli --test b02_reuse_soundness`: `3 passed; 0 failed` (`2.81s`)
- `slime-cli --test cgu_libc_isolation`: `1 passed; 0 failed` (`1.37s`)
- `cargo clippy --locked --workspace --all-targets -- -D warnings`: `0` warnings (`22.64s`)
- `bash tools/check_docs_codeblocks.sh`: `OK: verified 71 slime code blocks (check=11, run=32, compile_fail=28, ignore=0, legacy_spec_fragments=0)`
- `python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration`: `Nothing was dropped or reworded since origin/v0.1.0/integration.`

Additional macOS test suites run on `88fcb3ec` (before merging `250534eb`/`3099f65c`/`614019d7`):
- `issue6`: `6/6` (`6.91s`), `large_projects`: `6/6` (`2.64s`), `native_handles`: `11/11` (`8.28s`), `rust_reuse`: `1/1` (`8.32s`), `watch_stdin`: `5/5` (`0.71s`), `watch_repair`: `5/6` under host load (`staggered_whole_file_repairs_and_undo_publish_one_generation_each` failed once at `watch_repair.rs:158`), then passed `1/1` on isolated rerun.
- `slime-db --test r13_repo_attack`: `1/1` (`237.02s`).

## Round 2 review fixes (`#241`, macOS ARM64)

Returned at `3a8d4564` for 3 defects in `crates/slime-llvm/src/runtime/cgu.rs` (reviewer's blind `b02_review_cgu_adversarial`: 2/5 pass, 3/5 fail before fix). All 3 fixed and covered in `crates/slime-llvm/tests/b02_cgu_soundness.rs`:
1. `define_to_declare` skips `"..."` quotes and `;` comments while matching `(` / `)` after `@` (`quoted_function_name_with_parens_declares_and_rewrites_intact`).
2. `global_to_extern` uses `rfind_outside_strings(after_kind, ", align ")` and trims trailing `;` comments (`global_literal_containing_align_does_not_leak_into_extern_declaration`).
3. `has_unsupported_construct` rejects ` comdat` and ` section "` on `define ` / `declare ` lines outside strings/comments (`define_and_declare_with_section_or_comdat_disable_partitioning`).

```sh
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2
cargo test --locked -p slime-llvm --lib cgu
cargo test --locked -p slime-llvm --test b02_cgu_soundness --test r19_review_cgu_adversarial
cargo test --locked -p slime-cli --test cgu_libc_isolation
cargo clippy --locked -p slime-llvm --all-targets -- -D warnings
```

Observed results (exit `0`):
- `slime-llvm --lib cgu`: `4 passed; 0 failed` (`0.00s`)
- `slime-llvm --test b02_cgu_soundness`: `6 passed; 0 failed` (`0.00s`)
- `slime-llvm --test r19_review_cgu_adversarial`: `7 passed; 0 failed` (`0.00s`)
- `slime-cli --test cgu_libc_isolation`: `1 passed; 0 failed` (`2.56s`)
- `cargo clippy --locked -p slime-llvm --all-targets -- -D warnings`: `0` warnings (`5.27s`)
- Note: Linux `ci_perf_guard` / `f100` / `multi_pkg_1m_benchmark` above ran on `257efa3b`; Round 2 changes only `cgu.rs` (`+45 / -16` lines in helper parsing, zero new dependencies, and `cgu_libc_isolation` + `b02_cgu_soundness` re-verified on macOS).

## Linux x86-64 benchmarks, watch harnesses, and paired perf guard

### Final binary `257efa3b` (`slime` SHA-256 `58fd4a4c23d37a4427ee8967de299b6cdd5cce8533e169096c58408a08ae0cc2`, `36,785,760` B) vs base `250534eb` (`slime` SHA-256 `238df4f88733074cdd63a9009ed4af78e612039ec859278ae0a4b57ef4e1df2d`, `36,758,760` B)

```sh
node bench/v06/test-plan.mjs /tmp/slime-b02-final
node bench/v06/f100/run.mjs /tmp/slime-b02-final --reuse
cargo test --locked --release -p slime-db --test b02_incremental_soundness -- --ignored multi_pkg_1m_benchmark --nocapture
python3 tools/ci_perf_guard.py --slime /tmp/slime-base-250534eb --out /tmp/b02-perf-base.json
python3 tools/ci_perf_guard.py --slime /tmp/slime-b02-final --out /tmp/b02-perf-final.json
```

Observed results:
- `bench/v06/test-plan.mjs`: PASS (fixes the `test-plan.mjs:75` regression on `250534eb`; `{"projects":65,"slots":38,"evicted":28}`).
- `bench/v06/f100/run.mjs --reuse`: PASS (`{"verified":17,"transitions":16,"fixture":"full","mode":"--reuse"}`; trace SHA-256 `b94ffbd1e647b312aeb941b250fd97175dce91f8af6d8e352eaf72c817f660dc`). Sample leaf transitions: `shared-private-fault` (`coldTestP95Ms=0.1`, `coldLeafMs=0.107`), `shared-repair` (`coldTestP95Ms=0.108`, `coldLeafMs=0.167`).
- `multi_pkg_1m_benchmark` (`999,937` lines across 4 packages, 10 iterations, `p50,p95,max` in µs; `96.92s` total):
  - `cold_ms=14301.32`, `rss_cold_bytes=2325057536`, `rss_end_bytes=2660909056`
  - `trivia_grow_us=190223` (`trivia_grow_skipped=0`, variable-length leading comment — see Open Gaps)
  - `trivia_same=(11452, 15201, 15201)` (`check_skipped=true`)
  - `core_leaf=(72603, 92870, 92870)`, `app_leaf=(3387218, 4476631, 4476631)`
  - `body=(59456, 2234879, 2234879)`, `used_sig=(161328, 220311, 220311)`, `field_add=(890181, 1010414, 1010414)`, `recovery=(2375872, 2901891, 2901891)`
- Paired `tools/ci_perf_guard.py` (all invocations exited `ci_perf_guard: OK`):
  - **Compiler binary bytes:** `36,758,760` (`base-250534eb`) -> `36,785,760` (`final-257efa3b`), **`+27,000` B (`+0.073%`)**, well within the 1% size budget and `-9.7%` vs frozen `tools/ci_perf_baseline.json` (`40,722,312` B).
  - **Emitted binary & cache bytes (100% identical vs `250534eb`):** `hello=4,816` (`cache=0`), `dispatch=116,896` (`cache=35,739`), `shop=154,816` (`cache=55,410`, all 8 slots `unit0`..`unit7` byte-identical), `order_service=289,352` (`cache=188,784`).
  - **3-run paired medians (single-VM noisy variance across runs):**
    - `base-250534eb`: `hello check=1.79 build=135.99`, `dispatch check=19.06 build=1252.15`, `shop check=24.05 build=1404.27`, `order_service check=41.69 build=3258.30` ms
    - `final-257efa3b`: `hello check=1.62 build=113.68`, `dispatch check=12.71 build=1064.50`, `shop check=15.60 build=1273.11`, `order_service check=45.70 build=3471.10` ms
  - **First single-run snapshots** (kept for transparency; showed cold-cache spike on `final` `hello` and `dispatch`):
    - `base`: `hello check=1.66 build=122.18`, `dispatch check=12.4 build=1148.69`, `shop check=17.57 build=1110.44`, `order_service check=29.53 build=2891.24` ms
    - `final`: `hello check=1.33 build=549.91`, `dispatch check=14.25 build=1826.15`, `shop check=19.19 build=1279.69`, `order_service check=46.21 build=3036.02` ms
  - Frozen `tools/ci_perf_baseline.json` reference: `hello=(14568, 0, 3.58, 138.39)`, `dispatch=(394776, 65760, 15.34, 1513.47)`, `shop=(411168, 98280, 21.01, 1620.08)`, `order_service=(792432, 502008, 178.07, 12157.56)`.

### Pre-CGU binary (`88fcb3ec` logic on `1a45942b`, SHA-256 `64219031f202ca69523b48d1f4f53bba08008ac56eb85b11a3bfcdfd79c2da99`)

```sh
cargo test --locked --release -p slime-db --test incremental_trials -- --ignored warm_loop_targets --nocapture
cargo test --locked --release -p slime-db --test incremental_trials -- --ignored multi_pkg_warm_loop_100k --nocapture
cargo test --locked --release -p slime-db --test incremental_trials -- --ignored single_file_100k_targets --nocapture
cargo test --locked --release -p slime-db --test incremental_trials -- --ignored differential_trial --nocapture
cargo test --locked --release -p slime-db --test incremental_trials -- --ignored multi_pkg_differential_trial_100k --nocapture
cargo test --locked --release -p slime-db --test incremental_trials -- --ignored stage_profile --nocapture
cargo test --locked --release -p slime-db --test incremental_trials -- --ignored cache_peak --nocapture
cargo test --locked --release -p slime-db --test editor_identity -- --nocapture
python3 bench/v06/selection/interrupted.py target/release/slime
node bench/v06/watch.mjs target/release/slime 1000 100 --trace
node bench/v06/check-watch.mjs target/release/slime 1000 100
```

Observed results:
- `warm_loop_targets` (`iters=30`, `p50,p95` µs, `35.82s`):
  - `1k`: `leaf=(105, 376)` `body=(60, 88)` `sig=(217, 432)` `trivia=(3, 135)` `recovery=(5912, 7517)` `save=(6, 21)`
  - `10k`: `leaf=(321, 1381)` `body=(261, 408)` `sig=(4559, 5987)` `trivia=(25, 2726)` `recovery=(64378, 73732)` `save=(32, 160)`
  - `50k`: `leaf=(8809, 10741)` `body=(10923, 17362)` `sig=(30118, 41102)` `trivia=(214, 22407)` `recovery=(516907, 799134)` `save=(903, 1316)`
  - `100k`: `leaf=(19951, 25939)` `body=(27117, 34902)` `sig=(69350, 90021)` `trivia=(591, 48382)` `recovery=(1047695, 1287854)` `save=(1968, 2873)`
- `multi_pkg_warm_loop_100k`: **FAILED** at `incremental_trials.rs:739:9` (`assert!(rep.file_report.check_skipped)`) on variable-length leading comment (`"" -> "n0"`). See Open Gaps.
- `single_file_100k_targets` (`lines=99987`, `iters=20`, `p50,p95` µs, `21.22s`): `sig_clean=(55022, 64547)` `sig_err=(46738, 851162)` `field_clean=(70521, 88973)` `field_err=(64331, 919744)` `variant_add=(45408, 51497)`
- `differential_trial` (250 edits each, `seed=0x5eed0316`, `jobs=1`) + `multi_pkg_differential_trial_100k` (1,000 edits): **`2 passed; 0 failed`** (`851.35s`)
  - `1k`: `diagnostic_us=(1197, 5767)` `save_us=(30, 88)` `cold_us=(3616, 7112)` `checked=(1, 107)` `reused=(106, 107)` `mir_reused=(103, 104)`
  - `10k`: `diagnostic_us=(16373, 139964)` `save_us=(343, 1456)` `cold_us=(82653, 134316)` `checked=(1, 1007)` `reused=(1006, 1007)` `mir_reused=(1003, 1004)`
  - `50k`: `diagnostic_us=(119761, 931774)` `save_us=(2016, 4443)` `cold_us=(541913, 753990)` `checked=(1, 5007)` `reused=(5006, 5007)` `mir_reused=(5003, 5004)`
  - `100k`: `diagnostic_us=(258350, 1976984)` `save_us=(3502, 7584)` `cold_us=(1089094, 1713464)` `checked=(1, 10007)` `reused=(10006, 10007)` `mir_reused=(10003, 10004)`
  - `multipkg_diff_100k`: `edits=1000 parity=1000/1000 rss_start_bytes=260894720 rss_mid_bytes=910188544 rss_end_bytes=1504436224`
- `stage_profile` (`50k`, `0.53s`): `parse=95018us`, `hir=61852us`, `release_syntax=18413us`, `fingerprints=36633us`, `check=64448us`, `mir=61536us`, `verify=23287us`, `index=70991us`, `release_revision=90465us`
- `cache_peak` (`50k`, 12 edits): `peak_rss_bytes=292544512`
- `editor_identity`: **`19 passed; 0 failed`** (`23.79s`, including `mixed_edits_10k`)
- `interrupted.py`: `{"afterKill": [2, 0], "afterTruncation": 2, "detectedFailures": 1, "afterRepair": 1}`
- `watch.mjs 1000 100 --trace` (`driver=84e849d9e9a5f6adcd49bbf73f0c1f3d51d41e2f2f5bc0ecdb0368de9e628400`): `median=28.17 ms`, **`p95=36.28 ms`**, `max=50.93 ms`, `rssKiB=244236` (`A17` watch p95 `≤250 ms` PASS)
- `check-watch.mjs 1000 100`: `startup=2429.38 ms`, **`comment` (101) `p50=6.04 p95=9.78 max=12.21 ms`** (`A17` `≤20 ms` PASS), **`leaf` (100) `p50=4.85 p95=8.52 max=39.00 ms`** (`A17` `≤30 ms` PASS; `A27` `<10 ms` met on p95), **`signature` (1) `4.67 ms`** (`A17` `≤150 ms` PASS), **`repair` (1) `12.61 ms`**

## Scorecard mapping & remaining open gaps (disclosed honestly)

| Row | Status on B02 | Gap / note |
| --- | --- | --- |
| `A01`, `A03`, `A08` | Verified on targeted suites (`r13_repo_attack`, `differential_trial`, `multi_pkg_differential_trial_100k` `1000/1000`, `b02_*`, `db_suite`, `r19_review_cgu_adversarial`, `cgu_libc_isolation`) | Full raised-bar campaigns (`A01` 100k/10k/100M) belong to later gates |
| `A15` | `ci_perf_guard.py` OK; `compiler_bytes` `+0.073%` vs `250534eb`; emitted binary/cache bytes identical across all 4 targets; `order_service` 3-run median `3471.10` vs `3258.30` ms (single-VM noise, `-71%` vs frozen `12157.56` ms) | Linux only here; macOS/Windows release CI not run |
| `A16`, `A18` | CGU partitioning fixes landed; `test-plan.mjs` and `f100/run.mjs --reuse` PASS | W7 consumer CI / cross-platform release checks open |
| `A17` | `check-watch` `comment` p95 `9.78 ms`, `leaf` p95 `8.52 ms`, `sig` `4.67 ms`, `watch.mjs` p95 `36.28 ms` PASS | Fresh CLI with warm daemon `≤100 ms` not measured; 10,000-edit watch RSS `<10%` growth open (`multi_pkg_differential_trial_100k` RSS grew `261 MB -> 1.50 GiB` over 1,000 edits) |
| `A19` | Not measured | Rust/Blood peer ratio benchmarks open |
| `A27` | 100k `check-watch` leaf p95 `8.52 ms` (`<10 ms`); 1M `trivia_same` p95 `15.20 ms` | 4M lines and external `≥1,000`-sample p99 not measured |
| `A28` | 1M cold check measured (`14.30 s` on 8 vCPU, `2.33 GiB` RSS) | Target `≤2 s` on 4 cores not met |

Specific code follow-ups uncovered during B02 (not changed here to stay minimal):
1. **`slime-syntax/src/incremental.rs:286`:** Pure-trivia gaps are treated as `old_items = left..left, new_item_count = 0` only when `previous.len() == source.len()`. A variable-length leading comment (`"" -> "n0"`) before `struct Point` triggers `old_items = 0..1` and `check_skipped = false` (fails `multi_pkg_warm_loop_100k` line 739; `trivia_grow_us=190223`, `trivia_grow_skipped=0` at 1M lines). Same-length trivia skips cleanly (`11.45 ms` p50 / `15.20 ms` p95 at 1M lines).
2. **`multi_pkg_1m_benchmark` `app_leaf` latency:** `app_leaf` took `3.39 s` p50 vs `core_leaf` `72.6 ms` p50 (likely `app`'s imports triggering `collect_item_range_dep_projections` fallback — candidate for `V05`).
3. **Host-side coverage gaps:** Windows and macOS Intel CI were not run; Linux sandbox `bx_mxe9fnc9` was deleted and verified absent from `boat list`.
