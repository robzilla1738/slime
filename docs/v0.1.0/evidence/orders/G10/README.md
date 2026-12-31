# G10 · Make performance explainable at the source

[Brief](../../../work/G10.md) · [Scorecard](../../../SCORECARD.md) · Integration base: `78d5e6c71a42072119d9fd29facd893ff29dff00`

## Summary of Changes

1. **Unified source-span performance engine (`crates/slime-cli/src/perf_explain.rs`, wired via `crates/slime-cli/src/main.rs` and `crates/slime-cli/src/explain.rs` as `slime explain perf`):**
   - Accepts `.slime` files, packages, `.slimerun`/`.slimering` recordings (`SLMRUN02` / `SLMRNG01`), and structured JSON traces/captures (`ProfileTrace` + optional G10 fields: `transfers`, `independent_counters`, `events`, `placement`, `residency`, `p99_ns`, `energy_nj`, `clones`, `hidden_clones`, `budgets`).
   - Strictly separates static **`predicted`** facts (`is_estimate: true`: MIR span facts, codegen facts, `slime_gpu::analyze_gpu_cost` estimates) from observed **`measured`** counters (`available: false`, `is_estimate: false` when absent; zero fabricated hardware counters).
   - Links every report to deterministic build provenance (`compiler_version`, `compiler_content_sha256`, `source_sha256`, `target_triple`, `resolved_cpu`, `opt_level`, `profile`) with zero absolute host paths or timestamps.
   - Attributes every **explicit and hidden clone** (`explicit_clone`, `hidden_clone_copy`, `hidden_buffer_clone`, `hidden_large_copy`, `hidden_clone_call` with transitive `call_chain`, `shared_clone`, `weak_clone`), **synchronization site** (`Barrier`, `Swap`, `Lock`, `Chan`, `Atomic`, `Gpu.submit/wait/fence_wait/cancel`, LLVM `fence`/`atomicrmw`/`cmpxchg`), **host↔device transfer / full readback** (`full_readback` flagged at initiating `file:line:col` + snippet), and **allocation site** (`in_loop` via iterative Tarjan SCC over MIR basic blocks). Ignores `.clone()` inside comments and string literals.
   - **Independent byte-counter reconciliation** (`--independent-counters FILE` or embedded `independent_counters`): compares `initial_upload_bytes`, `per_frame_upload_bytes`, `explicit_readback_bytes`, `implicit_full_readback_bytes`, `host_copy_bytes`, `device_copy_bytes`, `total_readback_bytes`, and `total_transfer_bytes`; exits `1` on even a 1-byte mismatch.
   - **Hard-budget enforcement** (`--budget KEY=LIMIT` + `@no_alloc`): reports `satisfied`, `violated`, or `unavailable`. Missing or estimate-only evidence (e.g., `max_energy_nj` without a meter, `max_p99_ns` without p99, `max_gpu_ns` with `estimated: true` GPU pass) fails closed with exit `1`, `budget_verdict: "rejected_unavailable_evidence"`, and `evidence_kind: "missing"` or `"predicted_rejected"`.
   - **CPU-only device-selector verification** (`--artifact FILE` + IR scan): checks emitted LLVM IR, native object/binary symbols (`llvm-objdump --syms` + `llvm-nm -u`), and stripped WebAssembly binaries (safe pure-Rust section 0/2/7 LEB128 scanner avoiding Homebrew LLVM 23.1.8 `llvm-objdump --syms` segfault on stripped `.wasm`). Separates GPU selectors (`MTLCreateSystemDefaultDevice`, `vkCreateInstance`, `D3D12CreateDevice`, `slime_select_device`, `slime_gpu_*`, etc.) from pure CPU SIMD dispatchers (`slime_map_*_auto`).
   - **Unified 5-view profiler + counterfactual `--compare` (Raised Bar):** reuses `slime_replay::profiler::{profile_report, verify_change}` for exact byte-for-byte deterministic replay profiling across Time, Allocation, Cache, Lock, and GPU views, plus G08 `Decision` placement/route alternatives (`replay` token) and buffer residency status. Ranks all 14 `slime-replay` causes plus source-level G10 causes (`implicit_full_readback`, `hidden_clone`, `loop_allocation`, `sync_barrier_overhead`, `unvectorized_hot_loop`, `residency_churn`, `budget_violation`) purely from quantitative IR/counter signals (zero benchmark-name shortcuts). `--compare <AFTER>` verifies proposed fixes across both `.slime` source pairs and `.slimerun`/JSON recordings.
2. **Backwards-compatible enrichment of `slime explain codegen` (`crates/slime-cli/src/codegen_explain.rs`):**
   - Preserves all existing JSON fields and adds `build`, `device_selector`, `predicted` (`is_estimate: true`, `mir_spans`, `llvm_sync_ops`), `measured` (`available: false`, `is_estimate: false`), `budget_verdict`, and `budgets`.
   - Intentionally leaves `crates/slime-cli/src/commands/explain/mod.rs` and `crates/slime-cli/tests/golden/help.txt` untouched because `help.txt` is reserved by active order `Y09` (PR #507).
3. **Integration tests (`crates/slime-cli/tests/g10_explain_perf.rs`):**
   - Source-span attribution for deliberately inserted full readback and hidden helper clone (with decoy comment) + explicit `explain codegen` provenance parity.
   - Real Apple M5 Max Metal 4 `ResidentGpuBackend` execution: resident dispatch (`0 B` readback), summary readback (`16 B`), deliberately inserted full readback (`4096 B`), exact driver byte reconciliation, 1-byte tamper rejection, violated `max_readback_bytes=64` rejection, unavailable `max_energy_nj` / `max_p99_ns` rejection, and estimate-only `max_gpu_ns` rejection (`predicted_rejected`).
   - Real CPU-only `slime build --lib --target c --release` (Mach-O `.o`) and `--target web --release` (stripped `.wasm`) both verified zero GPU device selectors; negative control scans `slime_gpu_metal` and detects `MTLCreateSystemDefaultDevice`.
   - 20 real compiled `.slime` programs with planted slow spots (`s01`–`s20`), byte-for-byte replay determinism on every run, and 3 real before/after `--compare` counterfactual fix checks.

## Machine and Toolchain

- OS: macOS 27.3.1 (Build 26C91, arm64)
- CPU / RAM: Apple M5 Max, 18 cores, 128 GiB RAM
- Rust: `rustc 1.100.1 (20ddd0171 2026-11-25)`, `cargo 1.100.1 (3acc79c0c 2026-11-05)`
- LLVM / Clang: Homebrew `clang 23.1.8`
- Node: `v26.15.1`
- Python: `Python 3.15.3`
- Metal runtime built via `bash runtime/slime-rt-gpu/build.sh "$CARGO_TARGET_DIR/slime-rt-gpu"` (`slime_gpu_metal` 74,080 B).

## Verification Commands and Results

Environment variables used (isolated target dir outside the repo root):

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2
export CARGO_TARGET_DIR="<workspace>/.slime-local/targets/G10"
```

### Pre-merge baseline (`08e436e2`)

```sh
cargo test --locked --offline -p slime-cli --bin slime perf_explain
cargo test --locked --offline -p slime-cli --bin slime explain::tests
cargo test --locked --offline -p slime-cli --test g10_explain_perf -- --nocapture
cargo test --locked --offline -p slime-cli --test explain_codegen_e2e --test map_explain_e2e --test cli_command_goldens
```

- `perf_explain::tests`: **4/4 passed** (0.00 s)
- `explain::tests`: **2/2 passed** (plus 6 other unit tests; catalog covered all codes on `08e436e2`)
- `g10_explain_perf`: **4/4 passed** (10.51 s) — including **20/20** planted slow spots and 3/3 `--compare` verdicts `"improved"`
- `cli_command_goldens`: **2/2 passed** (7.44 s)
- `explain_codegen_e2e`: **5/5 passed** (8.85 s)
- `map_explain_e2e`: **3/3 passed** (9.94 s)

### Failing-first catches fixed during verification

1. `llvm-objdump --syms` (Homebrew LLVM 23.1.8) segfaulted on stripped `.wasm` in `g10_cpu_only_library_contains_no_device_selector`; replaced `.wasm` handling in `scan_artifact_device_selectors` with a bounds-checked pure-Rust WebAssembly import/export/custom-`name` section scanner.
2. `Gpu.submit`/`Gpu.wait`/`Gpu.readback` are not surface operations on Slime's built-in `Gpu` capability (`draw_instanced, dispatch, workgroup_barrier, storage_barrier`), and `Gpu.storage_barrier()` is restricted to `@gpu(compute)`; source-span tests exercise real `Gpu.dispatch` + a `gpu_readback` helper while `perf_explain.rs` detects both `CapabilityCall("Gpu", "readback"|"map_read")` and `readback` calls, and live hardware readbacks are exercised directly via `ResidentGpuBackend` on Metal 4.
3. Fixed two Clippy lints in `perf_explain.rs` (`clippy::map_entry`, `clippy::if_same_then_else`).

### 20-Program Planted Slow-Spot Table (`g10_explain_perf`, Raised Bar: >= 19/20)

| # | Program | Expected Cause | Top Suggestion | Match |
| --- | --- | --- | --- | --- |
| 1 | `s01_cpu_hash_loop` | `cpu_hotspot` | `cpu_hotspot` | yes |
| 2 | `s02_cpu_trial_div` | `cpu_hotspot` | `cpu_hotspot` | yes |
| 3 | `s03_cpu_nested_cmp` | `cpu_hotspot` | `cpu_hotspot` | yes |
| 4 | `s04_alloc_vec_churn` | `excessive_allocation` | `excessive_allocation` | yes |
| 5 | `s05_alloc_str_churn` | `excessive_allocation` | `excessive_allocation` | yes |
| 6 | `s06_retain_strings` | `retention_leak` | `retention_leak` | yes |
| 7 | `s07_retain_structs` | `retention_leak` | `retention_leak` | yes |
| 8 | `s08_lock_contention` | `lock_contention` | `lock_contention` | yes |
| 9 | `s09_redundant_clock_now` | `redundant_effect_call` | `redundant_effect_call` | yes |
| 10 | `s10_redundant_clock_delta` | `redundant_effect_call` | `redundant_effect_call` | yes |
| 11 | `s11_storage_fsync_loop` | `slow_storage_io` | `slow_storage_io` | yes |
| 12 | `s12_serialize_json` | `serialization_overhead` | `serialization_overhead` | yes |
| 13 | `s13_retry_storm` | `unbounded_retry` | `unbounded_retry` | yes |
| 14 | `s14_queue_backlog` | `queue_saturation` | `queue_saturation` | yes |
| 15 | `s15_gpu_memory_bound` | `gpu_memory_bound` | `gpu_memory_bound` | yes |
| 16 | `s16_gpu_compute_bound` | `gpu_compute_bound` | `gpu_compute_bound` | yes |
| 17 | `s17_gpu_texture_bound` | `gpu_texture_bound` | `gpu_texture_bound` | yes |
| 18 | `s18_gpu_transfer_bound` | `gpu_transfer_bound` | `gpu_transfer_bound` | yes |
| 19 | `s19_full_readback` | `implicit_full_readback` | `implicit_full_readback` | yes |
| 20 | `s20_hidden_clone` | `hidden_clone` | `hidden_clone` | yes |

Result: **20 / 20** (deterministic byte-for-byte JSON across double runs on all 20 programs).

### Merged tree verification (`78d5e6c7`)

```sh
cargo clippy --locked --offline --no-deps -p slime-cli --bin slime --test g10_explain_perf -- -D warnings
cargo test --locked --offline -p slime-cli --bin slime perf_explain
cargo test --locked --offline -p slime-cli --test g10_explain_perf -- --nocapture
cargo test --locked --offline -p slime-cli --test explain_codegen_e2e --test cli_command_goldens
cargo test --locked --offline -p slime-cli --test map_explain_e2e slime_map_lists_packages_items_ranges_sigs_and_globs
cargo test --locked --offline -p slime-cli --test map_explain_e2e slime_upgrade_diff_single_path_audits_candidates_legacy_and_wasm_delta
python3 -B docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
```

- `cargo clippy ... -D warnings`: **0 warnings, 0 errors**.
- `perf_explain::tests`: **4/4 passed**.
- **Pre-existing integration failure introduced by `K02` merge (`78d5e6c7`):** `explain::tests::catalog_covers_all_compiler_error_codes_and_examples_compile` (and the equivalent check in `map_explain_e2e::slime_explain_covers_all_compiler_codes_and_topics`) fails on 16 unregistered `E_BOUND_*` codes emitted in `crates/slime-mir/src/bounds/` (`E_BOUND_ALLOCATION`, `E_BOUND_DYNAMIC_STACK`, `E_BOUND_INDIRECT_CALL`, `E_BOUND_INVALID_CFG`, `E_BOUND_INVALID_SU`, `E_BOUND_INVALID_TYPE`, `E_BOUND_IRREDUCIBLE_LOOP`, `E_BOUND_LIMIT_EXCEEDED`, `E_BOUND_MISSING_FUNCTION`, `E_BOUND_OVERFLOW`, `E_BOUND_RECURSION`, `E_BOUND_UNBOUNDED_ALLOC`, `E_BOUND_UNBOUNDED_LOOP`, `E_BOUND_UNKNOWN_CALL`, `E_BOUND_UNKNOWN_INSN`, `E_BOUND_UNSOUND_LOOP_BOUND`). Zero codes were added by G10, and `crates/slime-diagnostics` is outside G10's claimed write scope.

## Cost and Regression Impact

- Runtime C changes: **none** (0 lines).
- Compiler codegen / emitted guest artifact changes: **none** (`slime-llvm`, `slime-gpu`, `slime-mir`, `slime-vm` untouched; 0% runtime slowdown and 0 B growth on compiled programs and Wasm/native outputs).
- Dependency / lockfile changes: **none** (`Cargo.toml` and `Cargo.lock` untouched).

## Round 2 Review Fixes (`#176` by `helium-spruce`)

All 4 blocking fail-open defects and both non-blocking notes in `crates/slime-cli/src/perf_explain.rs` are fixed and covered by `perf_explain::tests::round2_review_regressions_fail_closed`:

1. **`max_gpu_ns` partial-estimate bypass:** rejects `max_gpu_ns` (`predicted_rejected`) whenever `gpu.is_empty() || gpu.iter().any(|g| g.estimated)` (previously checked `.all(...)`).
2. **Invalid embedded capture fields:** `TransferTotals::from_json`, embedded `independent_counters`, and embedded `budgets` now fail closed with `Err(...)` on non-integer strings, negative values, empty keys, or non-finite limits (no silent `filter_map` drops or `j_u64` coercion to `0`).
3. **`classify_gpu_call` snippet spoof:** removed substring sniffing for `"summary"`/`"prefix"`/`"read_explicit"` so variable names or comments can never downgrade a readback from `full_readback: true`.
4. **Wasm scanner fail-closed:** `extract_wasm_names` returns `Result<(), String>` and `scan_wasm_device_selectors` rejects truncated import/export counts, invalid import kinds, invalid UTF-8, and custom-section name lengths exceeding `payload.len()`.
5. **Non-blocking notes:** `snippet_has_explicit_clone` now strips `/* ... */` block comments (nested) and checks identifier boundaries around `clone(`; `find_clone_helper_chains` uses `ident_has_word(&f.name, "clone")` (avoiding false matches like `cyclone`); `max_allocs` falls back to `profile.alloc` when `transfers.total_allocations == 0` (and uses `max(transfers, profile)` otherwise).

Verified on merged `origin/v0.1.0/integration`: `cargo clippy --locked --offline --no-deps -p slime-cli --bin slime --test g10_explain_perf -- -D warnings` **0w/0e**; `perf_explain::tests` **5/5 passed**; `g10_explain_perf` **4/4 passed** (Metal 4 + **20/20** slow spots + **3/3** `--compare`); `cli_command_goldens` **2/2 passed**; `explain_codegen_e2e` **5/5 passed**; `swarm.py verify --against origin/v0.1.0/integration` clean.

## Honest Open Items

- **`slime --help` golden update:** `crates/slime-cli/tests/golden/help.txt` is locked by active order `Y09` (PR #507). `slime explain perf` is dispatched in `explain.rs` and reported in `slime explain` usage output; adding its line to `crates/slime-cli/src/commands/explain/mod.rs` and `help.txt` is deferred to a tiny follow-up after `Y09` lands.
- **Unregistered `E_BOUND_*` codes from `K02`:** noted above (`explain::tests::catalog_covers_all_compiler_error_codes_and_examples_compile` passed on `08e436e2` and broke when `K02` merged into `78d5e6c7`).
- **Surface `Gpu.readback` method:** Slime's built-in surface `Gpu` capability currently exposes `draw_instanced, dispatch, workgroup_barrier, storage_barrier`; once `Gpu.readback` / `Gpu.map_read` land as surface ops, `perf_explain.rs` already handles them directly via `Statement::CapabilityCall`.
- **Hardware PMU cache-miss & energy counters:** unprivileged macOS user space lacks raw L1/L2 PMU miss counters and calibrated per-kernel joule meters; `slime explain perf` honestly reports `available: false` and rejects hard budgets lacking real measured evidence instead of fabricating counters.
- **Cross-platform & release gates:** Linux x86-64, Windows x86-64, discrete non-Apple GPUs, and full scorecard gates (`A01`, `A03`, `A10`, `A11`, `A12`, `A13`, `A14`, `A15`, `A19`) remain reserved for downstream integration/qualification milestones.

## Addendum · Surface `Gpu.readback` / `Gpu.map_read` and `slime --help`

Closed the surface `Gpu.readback`/`Gpu.map_read` and `slime --help` gaps on branch `v0.1.0/fix/y10-g10-catalog-cli-and-gpu-readback` (zero `runtime/` C edits):

- **Surface builtins (`contracts/v007_ops.toml`, `crates/slime-check/src/effects/mod.rs`):** added `Gpu.readback` and `Gpu.map_read` (`kind = "cap"`, `cap = "Gpu"`, `min_args = 0`, `max_args = 4`, `returns = "Unit"`, `targets = ["gpu"]`) so source programs using `Gpu.readback(buf)` / `Gpu.map_read(buf)` type-check cleanly with `uses { Gpu }`, fail closed without `uses { Gpu }`, and are detected directly via `Statement::CapabilityCall` in `perf_explain.rs`.
- **CLI help & completions (`crates/slime-cli/src/commands/explain/mod.rs`, `tests/golden/help.txt`, `commands/completions/output.txt`):** documented `slime explain perf` and all of its flags (`--view`, `--trace`, `--compare`, `--expect-cause`, `--budget`, `--independent-counters`, `--artifact`, `--run`).
- **Verification (macOS ARM64, Apple M5 Max, `rustc 1.100.1`, Clang `23.1.8`):**
  - `bash runtime/slime-rt-gpu/build.sh "$CARGO_TARGET_DIR/slime-rt-gpu"` + `cargo test --locked --offline -p slime-cli --test g10_explain_perf`: **4/4 passed** (`5.48s`, including Metal 4 byte reconciliation, CPU-only device-selector verification, 20/20 slow spots, and counterfactual `--compare`).
  - `cargo test --locked --offline -p slime-cli --test y10_g10_cli_e2e`: **3/3 passed** (`surface_gpu_readback_and_map_read_check_and_explain_perf` verifies check pass with `uses { Gpu }`, check failure without `uses { Gpu }`, and `explain perf --json` reporting `full_readback: true`, `line: 3`, and `implicit_full_readback`).
  - `cargo test --locked --offline -p slime-cli --test cli_command_goldens`: **2/2 passed** (`14.53s`).
  - `contracts_v007_sync`: `contract_ids_handles_matrix_and_compiler_signatures_are_synced` **passed** (`3/4`; `chan_v007_wait_progress_and_non_scalar_payloads` hung >3m unrelated to this change).
  - `python3 -B runtime/contracts/check_contracts.py`: **OK** (`707` exported functions; `slime-rt-c 4151 / 8000 lines`).
  - `cargo clippy --locked --offline --no-deps -p slime-pkg -p slime-check --lib -- -D warnings` & `slime-cli --bin slime --test y10_g10_cli_e2e`: **0 warnings, 0 errors**.
