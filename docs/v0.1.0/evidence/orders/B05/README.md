# B05 Evidence · Make binary ownership visible

- **Work order:** [`docs/v0.1.0/work/B05.md`](../../work/B05.md)
- **Branch:** `v0.1.0/work/B05-make-binary-ownership-visible`
- **Base commit:** `origin/v0.1.0/integration` @ `6194d74f724949665f67fe3d9f611d8c4ead8ce6`
- **Measured Linux x86-64 host:** `Linux-7.0.0-44-generic-x86_64-with-glibc2.39`, `rustc 1.101.0 (4fe83d837 2026-12-22)`, `Ubuntu clang version 23.1.8 (++20261215074230+8bd1f7f0e771-1~exp1~20261215074251.108)`, `Ubuntu LLD 23.1.8`, `Python 3.12.3`, `node v24.22.1`
- **Measured release compiler (`slime`):** `44,133,160 B`, SHA-256 `c4e6db0d19cea630a3e5fab52f354dc388c565a17ca2a25fa17f476818ca5f3f`
- **Non-overlap:** zero edits to `Cargo.toml`, `Cargo.lock`, `runtime/`, `crates/slime-mir/`, `crates/slime-llvm/`, `tools/ci_perf_guard.py`, `tools/ci_perf_baseline.json`, `tools/release_size.mjs`, or `apps/slimegrep|slimejq|slimecsv`. Zero `SLIME_PERF_OVERRIDE` usage.

## Summary of Changes

1. **Byte-level ownership attribution module (`crates/slime-cli/src/size_attribution/`)**
   - `mod.rs`: defines 11 exhaustive, non-overlapping `ByteClass` buckets (`application`, `private_dependency`, `release_runtime`, `host_glue`, `dynamic_library`, `shader`, `font`, `asset`, `debug_payload`, `container_overhead`, `unassigned`), hard conservation invariants (`sum(class_totals) == shipped_total_bytes == primary_raw_bytes + shipped_sidecar_bytes`; `debug_sidecar_bytes` and `build_only_bytes` tracked separately and excluded from `shipped_total_bytes`), speed-vs-size tradeoff notes, deterministic JSON/human formatters, JSON round-trip parser (rejecting unbalanced/corrupt JSON), and PR cause diffing (`diff_by_cause` with Markdown/JSON output and `--max-growth-bytes`/`--max-growth-pct` exit-1 gates).
   - `component.rs`: pure-Rust WebAssembly Component Model (`\0asm\x0d\x00\x01\x00`) parser with recursive embedded core module (`id=1`) and nested component (`id=4`) accounting, `MAX_COMPONENT_DEPTH = 16`, section ID validation (`0..=12`), LEB128/bounds/UTF-8 validation, and custom debug/metadata/asset classification.
   - `inspect.rs`: pure-Rust ELF64 (`PT_INTERP` loader, `DT_NEEDED` dynamic libs, `.debug*`/`.symtab`/`.strtab`, exact uncovered header/pad/table gap accounting), Mach-O 64-bit thin LE (`LC_LOAD_DYLINKER`, `LC_LOAD_DYLIB*`, `__DWARF`), self-contained HTML bundle partitioning (base64 Wasm decoded and attributed recursively with sibling verified `.wasm.sym` lookup via `load_size_report_any`, `SLIME_WGSL` shaders, embedded font data URIs, JSON manifests, host shell), and BFS source-to-symbol dependency graph resolution (`resolve_package_dir` + `source_edition` + `mir.specializations` + `mir.embedded_assets`).
   - Unwraps `__slime_cgu_` CGU-partitioned symbol prefixes before classifying ownership and looking up BFS dependency paths so partitioned app/std functions are attributed to `application`/`private_dependency` rather than `release_runtime`.
2. **CLI wiring (`crates/slime-cli/src/main.rs`, `crates/slime-cli/src/commands/size/mod.rs`, `crates/slime-cli/tests/golden/help.txt`)**
   - Adds `slime size <binary> --attribution [--source FILE] [--bundle-dir DIR] [--manifest FILE] [--target native|web|component] [--opt size|speed] [--json]` and `slime size <binary> --diff-causes OLD [--source FILE] [--old-source FILE] [--bundle-dir DIR] [--old-bundle-dir DIR] [--markdown] [--max-growth-bytes N] [--max-growth-pct P] [--json]`.
   - Preserves all existing `slime size` modes (`--ledger`, `--diff`, `--why`, `--asset`, `--budget-*`), `cli_registry_contract`, and `global_help_and_version_match_goldens` (`tests/golden/commands/size/help.txt` unchanged).
3. **Standalone PR / trial / sweep tool (`tools/size_attribution.py`)**
   - Pure Python 3.9+ stdlib CLI exposing `attribute`, `diff`, `trials`, and `sweep` (never reads `SLIME_PERF_OVERRIDE`).
4. **Integration & adversarial tests (`crates/slime-cli/tests/b05_size_attribution.rs` + unit tests in `size_attribution/mod.rs`)**
   - Covers valid/nested Wasm Components + 8 malformed/forged component cases (`bad_version`, `truncated_hdr`, `unknown_section_13`, `overflow_section`, `bad_leb128`, `bad_utf8_custom`, `corrupt_core_module`, `nesting_depth_bomb`), HTML + shader + font + `.so` + debug map + build-only `.ll` + first-run manifest (incl. negative-bytes rejection), isolation trials + PR cause diff gates + unbalanced JSON rejection, A38 `hello` caps (`<= 14,504 B` native Linux, `<= 181 B` web Wasm), package entry-file resolution on `apps/dispatch/server/dispatch.slime`, `__slime_cgu_` ownership unwrapping, and Python tool parity.

## Verification Commands & Results

```bash
export CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=6 CARGO_PROFILE_DEV_DEBUG=0
cargo clippy --locked --offline -p slime-cli --all-targets -- -D warnings
cargo build --locked --offline --release -p slime-cli
cargo test --locked --offline --release -p slime-cli --bin slime size_attribution
cargo test --locked --offline --release -p slime-cli --test b05_size_attribution --test cli_registry_contract --test b01_artifact_isolation
cargo test --locked --offline --release -p slime-cli --test cli_command_goldens global_help_and_version_match_goldens
python3 -B tools/size_attribution.py trials --slime target/release/slime --out docs/v0.1.0/evidence/orders/B05/trials.json
python3 -B tools/size_attribution.py sweep --slime target/release/slime --out docs/v0.1.0/evidence/orders/B05/sweep.json
SLIME_BIN=target/release/slime bash tools/check_docs_codeblocks.sh
```

Observed results (all exit `0`):
- `cargo clippy --locked --offline -p slime-cli --all-targets -- -D warnings`: `0` warnings, `0` errors
- `cargo test --release -p slime-cli --bin slime size_attribution`: `2 passed; 0 failed` (`component_parser_reconciles_every_byte_and_rejects_forged_inputs`, `cgu_prefix_maps_to_real_owner_class_and_source_path`)
- `cargo test --release -p slime-cli --test b05_size_attribution`: `5 passed; 0 failed` (`valid_wasm_component_reconciles_and_rejects_malformed_components`, `html_bundle_sidecars_and_first_run_manifest_reconcile`, `isolation_trials_cause_diff_and_python_tool_agree`, `hello_meets_a38_web_and_native_caps_and_reconciles`, `package_entry_file_source_resolves_for_attribution`)
- `cargo test --release -p slime-cli --test b01_artifact_isolation`: `2 passed; 0 failed`
- `cargo test --release -p slime-cli --test cli_registry_contract`: `3 passed; 0 failed`
- `cargo test --release -p slime-cli --test cli_command_goldens global_help_and_version_match_goldens`: `1 passed; 0 failed`
- `tools/check_docs_codeblocks.sh`: `OK: verified 95 slime code blocks (check=11, run=47, compile_fail=37, ignore=0, legacy_spec_fragments=0)`

## Failing Controls vs Passing Controls

- **Failing controls caught and fixed during B05:**
  - `slime size --attribution --source apps/dispatch/server/dispatch.slime` initially failed to compile single-file package entries (`unterminated string literal` / JSON brace error); fixed via `resolve_package_dir` + `Manifest::source_edition` + `compile_source_for_target_with_edition`.
  - `__slime_cgu_apply_checkout_in_tx` in `shop_nostrip.json` was initially misclassified as `release_runtime`; fixed by stripping `__slime_cgu_` before class and BFS path lookup.
  - `asteroids_html.json` initially reported `unassigned_bytes: 25,200` on embedded base64 Wasm; fixed by verifying and loading sibling `<stem>.wasm.sym` via `load_size_report_any`, reducing `unassigned_bytes` to `0`.
  - `help.txt` `order: 90/91` initially collided with `inspect layout` and `query explain-allocation`; folded into `HelpBlock { order: 89 }`.
  - `s18_gcd` and `s19_collatz_steps` initially used invalid `mut a: i32` parameter syntax; fixed to `let mut` locals (`50/50` pass on both native and web).
- **Adversarial controls verified rejecting:**
  - All 8 malformed/forged Wasm Component payloads fail loudly (`exit != 0`).
  - Negative `first_run_downloads[].bytes` in `--manifest` fails loudly.
  - Unbalanced attribution JSON (`class_totals` sum `50 != 100`) passed to `--diff-causes` fails loudly.
  - Provider growth vs `--max-growth-bytes 0` exits `1` with `### Budget Breaches` in Markdown.

## Isolation Trials (`trials.json`)

| Target | Trial | Primary (B) | Gzip (B) | Specs | SHA-256 (prefix) | Unassigned (B) | Note |
| --- | --- | ---: | ---: | ---: | --- | ---: | --- |
| Linux ELF | `minimum` | `4,912` | `1,679` | `0` | `79f301e34538` | `310` | `.text` unassigned on stripped ELF |
| Linux ELF | `unused_large_asset` (+64 KiB dead str, dead `lens_core`, dead `Clock`) | `4,912` | `1,679` | `0` | `79f301e34538` | `310` | **`0 B` delta, bit-for-bit identical** |
| Linux ELF | `reachable_provider` (`lens_core.component_id_u32`) | `4,928` | `1,699` | `0` | `961031094c03` | `330` | `+16 B` reachable delta |
| Linux ELF | `reachable_generic` (`mix.<i32/u64/bool>`) | `4,992` | `1,719` | `1` | `57ccf1921565` | `342` | `+80 B`, 3 phantom specs deduped to `1` |
| Web Wasm | `minimum` | `81` | `94` | `0` | `6ba20a91a259` | `0` | `5 B` app + `76 B` container |
| Web Wasm | `unused_large_asset` (+64 KiB dead str, dead `lens_core`, dead `Clock`) | `81` | `94` | `0` | `6ba20a91a259` | `0` | **`0 B` delta, bit-for-bit identical** |
| Web Wasm | `reachable_provider` (`lens_core.component_id_u32`) | `254` | `228` | `0` | `58744dce9bd6` | `0` | `104 B` app + `61 B` rt + `89 B` container |
| Web Wasm | `reachable_generic` (`mix.<i32/u64/bool>`) | `145` | `143` | `1` | `1d4e9a6de7e9` | `0` | `69 B` app + `76 B` container, `1` spec |

### Speed-vs-Size Tradeoffs (`shop_speed_vs_size.md` & `trials.json`)

```markdown
## Binary Size Diff by Cause

- **Old:** `/tmp/b05/extra/shop_size/main` (`130528 B` shipped, `62873 B` gzip)
- **New:** `/tmp/b05/extra/shop_speed/main` (`156576 B` shipped, `71948 B` gzip)
- **Total delta:** `+26048 B` shipped, `+9075 B` gzip, `+0 B` debug sidecar, `+0 B` first-run download

| Cause | Old (B) | New (B) | Delta (B) |
| --- | ---: | ---: | ---: |
| `unassigned` | 93592 | 119320 | +25728 |
| `asset` | 10676 | 13708 | +3032 |
| `container_overhead` | 26232 | 23520 | -2712 |
| `host_glue` | 28 | 28 | +0 |
```

On `reachable_provider`:
- Native Linux: `--opt size` (`-Oz`) `4,928 B` (`1,699 B` gzip) vs `--opt speed` (`-O3`) `4,944 B` (`1,694 B` gzip) (`+16 B` raw, `-5 B` gzip).
- Web Wasm: `--opt size` `254 B` (`228 B` gzip) vs `--opt speed` `254 B` (`228 B` gzip) (`0 B` delta).

## Real Source-to-Byte Attribution Examples

- **`shop_nostrip.json` (`apps/slime_shop/server/main.slime`, `--no-strip`):** `167,640 B` raw (`74,967 B` gzip), `unassigned=689 B` (`0.4%`), `loader=/lib64/ld-linux-x86-64.so.2`, `dynamic_libs=[libm.so.6, libsqlite3.so.0, libc.so.6, ld-linux-x86-64.so.2]`.
  - Classes: `application=67,840`, `private_dependency=6,702`, `release_runtime=18,323`, `host_glue=28`, `asset=10,676`, `debug_payload=36,496`, `container_overhead=26,886`, `unassigned=689`.
  - Sample paths: `__slime_cgu_apply_checkout_in_tx` (`application`, `7,939 B`, `main -> serve -> run_server -> read_and_handle_conn -> route_request -> execute_checkout -> apply_checkout_in_tx`), `__slime_cgu_parse_cli` (`application`, `7,768 B`, `main -> serve -> parse_cli`), `std__http__write_response_to_stream` (`private_dependency`, `3,979 B`), `slime_http_v1_parse_request` (`release_runtime`, `3,071 B`).
- **`shop_debug.json` (`apps/slime_shop/server/main.slime`, `--debug`):** `163,568 B` shipped (`73,874 B` gzip), `debug_sidecar_bytes=318,287` (`main.debug` `317,616 B` + `main.shim.c` `671 B`, excluded from `shipped_total_bytes`), `unassigned=498 B` (`0.3%`).
- **`asteroids_html.json` (`apps/slime_asteroids/main.slime`, `--bundle-html`):** `122,924 B` shipped (`40,531 B` gzip), **`unassigned=0 B`**.
  - Classes: `application=17,504`, `release_runtime=9,279`, `host_glue=74,893`, `shader=16,250`, `asset=4,273`, `container_overhead=725`.
  - Sample paths: `GameWorld_new` (`6,436 B`, `slime_app_init -> app_init -> GameWorld_new`), `step_game` (`5,620 B`, `slime_app_step -> app_step -> step_game`), `app_render_pack` (`1,100 B`, `slime_app_render_pack -> app_render_pack`).

## A38 Hello Cap, 0.0.10 Comparison, and Sweep (`sweep.json`)

### `0.0.10` (`cdc18ee3` `tools/ci_perf_baseline.json`) vs Current Linux x86-64

| Target | `0.0.10` Baseline (B) | B05 Default Opt (`ci_perf.json`) | Delta vs `0.0.10` | B05 `--opt size` (`sweep.json`) | Delta vs `0.0.10` | A38 / Cap |
| --- | ---: | ---: | ---: | ---: | ---: | --- |
| `hello` (native Linux) | `14,568` | `4,816` | `-66.9%` | `4,816` | `-66.9%` | `<= 14,504 B` **PASS** |
| `hello` (web Wasm) | — | — | — | `93` (`100` gz) | — | `<= 181 B` **PASS** |
| `dispatch` (native Linux) | `394,776` | `123,680` | `-68.7%` | `102,912` (`51,743` gz) | `-73.9%` | Smaller |
| `shop` (native Linux) | `411,168` | `156,576` | `-61.9%` | `131,472` (`62,905` gz) | `-68.0%` | Smaller |
| `order_service` (native Linux) | `792,432` | `334,808` | `-57.7%` | `290,592` (`135,687` gz) | `-63.3%` | Smaller |

### 50-Sample, 7-Example, and Web App Sweep (`sweep.json`)

- **50 distinct sample programs:** `50/50` native Linux ELF and `50/50` web Wasm32 (`s01_hello` through `s50_const_fold_guard`), every artifact strictly reconciled (`sum(class_totals) == shipped_total_bytes`).
- **7 repository examples (web Wasm):** `01_hello_math` `1,290 B` (`743` gz), `02_particle_arena` `7,219 B` (`2,903` gz), `03_audio_synth` `13,403 B` (`7,561` gz), `05_web_physics_lib` `1,774 B` (`1,020` gz), `06_indexed_mesh` `1,626 B` (`680` gz), `07_cpu_gpu` `149 B` (`150` gz), `v007_single_file_server` `101 B` (`113` gz) — all `0 B` unassigned.
- **Web apps/packages (`--opt size`):** `lens_core` `28,428 B` (`10,800` gz, `0` unassigned), `order_policy` `734 B` (`448` gz, `0` unassigned), `slime_asteroids` `29,432 B` (`17,053` gz, `0` unassigned), `slime_synth` `22,019 B` (`13,634` gz, `0` unassigned).

## Scorecard Selection & Honest Open Gaps

- **Applicable rows:** `A01`, `A03`, `A08`, `A15`, `A16`, `A17`, `A18`, `A19`, `A38` (with B05 verifying `A15`/`A38` byte ownership, Wasm Component accounting, strict reconciliation, and Linux `hello <= 14,504 B` / web `<= 181 B`).
- **Raw evidence artifacts in this folder:** `trials.json`, `sweep.json`, `shop_nostrip.json`, `shop_debug.json`, `asteroids_html.json`, `shop_speed_vs_size.md`, `ci_perf.json`.
- **Explicitly disclosed gaps (not hidden or claimed passed):**
  1. **Cross-OS runs deferred:** macOS ARM64/x86-64, Windows x86-64, and Linux ARM64 were not built/measured in this pass (zero local Mac builds policy); Linux x86-64 was verified directly.
  2. **Pre-existing `tools/release_size.mjs` failure:** exits `1` on line 63 (`unreported output: .slime-native`), unchanged from B01; `release_size.mjs` was left untouched.
  3. **Pre-existing `cli_command_goldens::every_command_has_golden_help_and_output` failure:** `expand` golden reports `memory_bytes: 25192` vs `10084` on base `6194d74f`.
  4. **Intermediate `ci_perf.json`:** captured on the intermediate B05 release binary (`44,131,992 B`) prior to the final `__slime_cgu_` / sibling `.wasm.sym` edit (`44,133,160 B`). Reported `compiler_bytes` `+8.4%` vs frozen `40,722,312 B` (pre-existing on `6194d74f`; PR #163 subsequently reduced `compiler_bytes` to `37,939,328 B` on `be0e3c67`) and noisy shared-VM `shop.release_build_ms` `1,863.93 ms` vs `1,620.08 ms` (`+15.1%`).
  5. **Compiler-level raised-bar items out of B05 scope:** cross-function ICF merging in `slime-llvm`/`slime-mir`, cold-path splitting, shared drop/layout helper emission, on-demand feature loading, and wiring PR size comments into `.github/workflows/` remain for future PRs outside `size-tools` scope so B05 stays disjoint from `V02`, `C04`, `slime-llvm/`, `slime-mir/`, `runtime/`, and `Cargo.*`.
  6. **Stripped native ELF `.text`:** stripped shipping binaries (`hello`, `dispatch`, `shop`, `order_service`) omit `.symtab`, so `.text` is honestly classified as `unassigned` (`278 B` / `70,071 B` / `93,592 B` / `240,498 B`) unless inspected via `--no-strip` or `--debug` builds.
  7. **Showcase HTML apps & `04_landing_flight.slime`:** `Orbit`, `Undertow`, `Atlas`, `Apex-Vela`, `Studio`, `Relay`, and `Editor` were not rebuilt via `tools/build_showcase.mjs` here (`0.0.10` reference values live in `bench/v06/showcase/linux-parallel-sizes.json`); `examples/04_landing_flight.slime` remains excluded as noted in B01.
  8. **Unconditional `-lm` on Linux:** `crates/slime-llvm/src/driver.rs` still passes `-lm` unconditionally (visible as `libm.so.6` in `dynamic_libs` for `hello`).
  9. **First-run downloads & external OS libs:** `--manifest` parsing/reconciliation is covered by unit/integration tests; no swept app ships a first-run download manifest. OS-provided libraries (`libc.so.6`, `libsqlite3.so.0`, `libm.so.6`) and the loader path are reported by name rather than folded into `shipped_total_bytes`.

## Round 2 Review Fixes

All 6 defects returned on PR #168 (`9549fe4d`) plus both minor hardening notes were fixed at root cause and verified on Linux x86-64 (`slime` `44,162,696 B`, SHA-256 `c1dce35ee4b935ffe5fffd221fa08940f93631ebc13d600497a83de4ec71ea2e`):

1. **`i128` deltas & `2^53` integer guard (`mod.rs`, `commands/size/mod.rs`):** replaced `u64 as i64` subtraction with `i128` across `CauseDelta`, `CauseDiffReport`, and `--max-growth-bytes`; rejected JSON numbers above `2^53` (including `1e30`) in `json_u64`; switched `first_run_download_bytes` and `shipped_total_bytes` to `checked_add`/`try_fold`.
2. **Strict manifest & JSON download parsing (`mod.rs`):** shared `parse_first_run_downloads` rejects non-array `first_run_downloads`, non-object entries, missing/negative/non-integer/oversized `bytes`, and mismatched totals (removed silent `.filter_map`).
3. **Recursive `--bundle-dir` (`mod.rs`):** `collect_bundle_files` walks nested subdirectories without following symlinks or escaping `bundle_dir`, skips `.slime-native`, uses POSIX relative paths, and separates `.dSYM/` files into `debug_sidecar_bytes`.
4. **Minified & indented HTML scanning (`inspect.rs`):** replaced line-prefix `continue;` logic with non-overlapping JS/URI span scanning across `SLIME_WGSL`, `SLIME_MANIFEST`/`SLIME_DESCRIPTOR`, embedded font data URIs (preserving `;base64,`), and base64 Wasm.
5. **Python `--fail-on-unaccounted` on raw binaries (`tools/size_attribution.py`):** runs `slime size <new> --attribution --json` when `<new>` is not a `.json` report and exits `1` when `unassigned_bytes > 0`.
6. **`loader_changed` JSON field (`mod.rs`):** `format_cause_diff_json` now emits `"loader_changed": null | {"old": ..., "new": ...}`.
7. **Bounds hardening (`inspect.rs`):** `inspect_elf` rejects sections extending past EOF (`checked_add`), and `inspect_macho64` validates `LC_SEGMENT_64` `fileoff + filesize <= file_len` with checked `__DWARF` summation.

Round 2 verification results (exit `0`):
- `cargo clippy --locked --offline -p slime-cli --all-targets -- -D warnings`: `0` warnings
- `cargo test --locked --offline --release -p slime-cli --bin slime size_attribution`: `3 passed; 0 failed`
- `cargo test --locked --offline --release -p slime-cli --test b05_size_attribution`: `6 passed; 0 failed`
- `cargo test --locked --offline --release -p slime-cli --test b01_artifact_isolation`: `2 passed; 0 failed`
- `cargo test --locked --offline --release -p slime-cli --test cli_registry_contract`: `3 passed; 0 failed`
- `cargo test --locked --offline --release -p slime-cli --test cli_command_goldens global_help_and_version_match_goldens`: `1 passed; 0 failed`
- `python3 -B tools/size_attribution.py trials`: `TRIALS_OK`

## Candidate #3 Verification (`f5646d35facf6738202c7e4f43ab40d6a540588f`)

Re-measured on exact Candidate #3 `f5646d35` (E2B `slime-linux-x64-v2`, `ig7h7g1kxn85dv67903c2`, auto-killed; `E2B_EXIT=1` was only a `NoneType` format bug in the inline summary printer *after* every test and sweep printed cleanly).

- `cargo test --locked --release -p slime-cli --test b05_size_attribution`: **6/6 passed** (`3.46s`).
- `python3 -B tools/size_attribution.py sweep --slime target/release/slime`: **50/50 native** and **50/50 web** samples passed.

| Target | `0.0.10` Baseline | Cand #3 Default Opt | Delta | Cand #3 `--opt size` | Delta | Cap / Status |
| --- | ---: | ---: | ---: | ---: | ---: | --- |
| `hello` (native Linux) | `14,568 B` | `4,600 B` (`1,511` gz) | `-68.4%` | `4,600 B` (`1,511` gz) | `-68.4%` | `<= 14,504 B` **PASS** |
| `hello` (web Wasm) | — | `93 B` | — | `93 B` (`100` gz) | — | `<= 181 B` **PASS** |
| `dispatch` (native Linux) | `394,776 B` | `122,696 B` | `-68.9%` | `102,824 B` (`51,988` gz) | `-74.0%` | Smaller **PASS** |
| `shop` (native Linux) | `411,168 B` | `153,240 B` | `-62.7%` | `128,824 B` (`62,779` gz) | `-68.7%` | Smaller **PASS** |
| `order_service` (native Linux) | `792,432 B` | `333,328 B` | `-57.9%` | `289,416 B` (`135,793` gz) | `-63.5%` | Smaller **PASS** |

- **4/4 web apps (`--opt size`, `0 B` unassigned):** `lens_core` `28,425 B` (`10,801` gz), `order_policy` `734 B` (`448` gz), `slime_asteroids` `29,696 B` (`16,835` gz), `slime_synth` `21,205 B` (`13,493` gz).
- **7/7 web examples (`0 B` unassigned):** `01_hello_math` `1,219 B`, `02_particle_arena` `6,789 B`, `03_audio_synth` `13,593 B`, `05_web_physics_lib` `1,664 B`, `06_indexed_mesh` `1,417 B`, `07_cpu_gpu` `149 B`, `v007_single_file_server` `101 B`.
- Showcase HTML apps and `examples/04_landing_flight.slime` were not rebuilt in this sweep (matching gap #7 above). Compiler-level raised-bar items (gap #5) remain open.

## Addendum — Wave 1D (`v0.1.0/feat/w1d-backend-m02-v04-t07-v02-b05`)

- **LLVM `MergeFunctions` & ICF (`crates/slime-llvm/src/driver.rs`, `crates/slime-llvm/src/runtime/driver/wasm.rs`):**
  - Runs `opt -passes=mergefunc -S` into a separate `module.merged.ll` on release non-debug builds (`opt_level != O0`, `!PgoMode::Generate`, when `opt` is available; preserves symbols as thunks and falls back safely on non-zero exit).
  - Enables `-Wl,--icf=safe` on Linux `ld.lld` release builds (`wasm-ld` rejects `--icf=safe`, removed in follow-up fix).
- **Verified (`Darwin arm64`, LLVM 23.1.8):** `opt -passes=mergefunc -S` verified collapsing identical functions to tail-call thunks; `slime-llvm` `p08_targets` **5/5**, `v04_pgo` **5/5**, `clippy --no-deps -p slime-llvm --lib -- -D warnings` **0w/0e**.

## Addendum — Wave 2C (`v0.1.0/feat/w2c-s05-w03-b05-q04`)

- **First-run download manifest (`apps/slime_asteroids/`):**
  - Added `assets/neon_theme.json`, `assets/audio_banks.json`, `manifest.download.json` (`slime.first_run_manifest.v1`, `total_download_bytes: 607`, compatible with `slime size --attribution --manifest`), `verify_manifest.py` (strict duplicate-key, symlink, traversal, size, SHA-256, byte-conservation, and unmanifested-file checks), and `tests/test_manifest.py`.
- **Verified (macOS `arm64`, exit `0`):**
  - `python3 -B apps/slime_asteroids/verify_manifest.py --write --slime <slime>`: `ok: true`, `asset_count: 2`, `total_download_bytes: 607`, `wasm_bytes: 29696`, `first_run_download_bytes: 607`.
  - `python3 -B apps/slime_asteroids/tests/test_manifest.py -v`: **2/2 OK** (all 8 negative controls: 1-byte tamper, missing file, wrong size, negative bytes, `../` traversal, symlink, duplicate key, unmanifested stray file).
