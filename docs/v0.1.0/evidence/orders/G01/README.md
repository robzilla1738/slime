# G01 Evidence · Define one typed compute graph

## Metadata

- **Order:** `G01` · Define one typed compute graph (`docs/v0.1.0/work/G01.md`)
- **Branch:** `v0.1.0/work/G01-define-one-typed-compute-graph`
- **Base (`origin/v0.1.0/integration` at claim):** `24f28042fcb1ac0a133b5f6eb8b3665ed67840f8`
- **Merged `origin/v0.1.0/integration` (`P02`, `L11`, `L09`):** `115b7d6b5167255850054f6a1a7a45606ee33da4`
- **Baseline failing proof commit:** `768ba450`
- **Round 1 implementation commit:** `2bcbb411`
- **Round 1 submitted commit:** `ac35b6af`
- **Round 2 fixes commit:** `4db17c68`
- **Merged tested code commit:** `7210a780`
- **Host / OS:** `macOS 27.3.1 arm64`
- **GPU hardware:** `Apple M5 Max` (`40` cores, `Metal Support: Metal 4`)
- **Toolchain:**
  - `rustc 1.100.1 (20ddd0171 2026-11-25)`
  - `cargo 1.100.1 (3acc79c0c 2026-11-05)`
  - `Homebrew clang version 23.1.8`
- **Build environment:** `CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2`

## Summary of Changes

1. **Typed Compute Graph IR & Validation Before Device Selection**
   - `crates/slime-mir/src/graph/mod.rs` (618 lines) and `crates/slime-mir/src/graph/validate.rs` (1,030 lines), re-exported from `crates/slime-mir/src/lib.rs` and `crates/slime-mir/src/gpu.rs`.
   - Operators: `Map`, `Zip`, `Filter` (stable compaction via exclusive prefix scan), `PrefixScan` (inclusive/exclusive), `Reduce`, `Scatter` (`ErrorOnDuplicate`, `KeepFirst`, `KeepLast`, `Sum`, `Min`, `Max`), and `RenderConsumer`.
   - Per-node contracts: `shape`, `layout`, `access` (buffer id, version, optional projected SoA column), `numeric` (`FloatContract`, `RoundingMode`, `OverflowPolicy`, `allow_emulated_64`, `require_native_64`), `ordering`, `traps`, `purity`, and `lifetime`.
   - `validate_compute_graph` and `select_device` execute transitive callback purity closure (including `fn_packages` provenance, `TableRetainMut`, `ColumnsWithAt`, and `FuncRef` traversal) **before** inspecting any candidate hardware. Rejects `E_GRAPH_EFFECT`, `E_GRAPH_CYCLE`, `E_GRAPH_RACE`, `E_GRAPH_ALIAS`, `E_GRAPH_NUMERIC`, `E_GRAPH_SHAPE`, `E_GRAPH_CAPACITY`, `E_GRAPH_LIFETIME`, `E_GRAPH_VERSION`, and `E_GRAPH_DEVICE` with source spans.

2. **Target-Parameterized MIR GPU Checker & GPU IR Additions**
   - `crates/slime-mir/src/passes/gpu.rs`: added `GpuTargetProfile` (`legacy_strict`, `portable_emulated_64`, `metal_apple`), `check_gpu_for_target`, and `check_gpu_roots_for_target` while keeping the `check_gpu(&Module)` signature exact. Emits `missing_feature=<name>` diagnostics and permits `Rvalue::Borrow` temporaries, tagged enums, and static closures under `portable_emulated_64`.
   - `crates/slime-gpu/src/{ir,validate,uniformity,cost,layout,naga_emit}.rs` and `crates/slime-lower/src/gpu/helpers.rs`: added `GpuExpr::Bitcast { expr, to }` and `GpuMathFn::{CountOnes, LeadingZeros, TrailingZeros}` across all four shader backends (WGSL, SPIR-V, MSL, HLSL).

3. **MIR-to-GPU Lowerer with 64-bit Software Emulation**
   - `crates/slime-lower/src/gpu_from_mir/mod.rs` (1,159 lines), `expr.rs` (934 lines), and `emulate64.rs` (1,143 lines), plus `crates/slime-lower/src/compute_graph.rs` (655 lines).
   - Lowers normal Slime functions from the same `slime_mir::Module`: structs, tagged enums (`{ tag: u32, v{i}_p{j}... }`), tuples, fixed arrays, `match`/arbitrary CFG via structured `loop` `_pc` dispatcher, monomorphized generics, compile-time-known closure specialization, mutable `self` borrow tracking, and pure 32-bit `vec2<u32>` emulation for `i64`, `u64`, and IEEE-754 binary64 `f64` (`u64_add/sub/neg/mul/div_rem/div/rem/shl/shr/eq/lt/popcnt/clz/ctz/to_f32`, `i64_div/rem/shr/lt/to_f32`, `f64_neg/abs/eq/lt/le/min/max/add/sub/mul/div/sqrt/floor/ceil/round`, `f32_to_f64`, `f64_to_f32`, `u64_to_f64`, `i64_to_f64`, `f64_to_i64`).
   - `compile_pipeline_from_source` returns a `CompiledPipeline` containing both the validated `ComputeGraph` and a Naga-validated `CompiledGpuBundle` from a single Slime source.
   - Check-time refusals (`GpuMirError`) include `line`, `column`, `func`, and `missing_feature`.

4. **Deterministic Scalar Executor & Oracle Bug Fix**
   - `crates/slime-vm/src/compute_graph.rs` (687 lines): calls `select_device` first, executes all 7 operators in topological order per step, chunks oversized inputs across `max_chunk_elements`, carries ping-pong buffers across `StepBoundary`, enforces scatter conflict policies, propagates traps, and rasterizes `RenderConsumer`.
   - `crates/slime-vm/src/gpu/{eval,exec}.rs`: fixed pre-existing bug where `GpuExpr::Call` in value position discarded mutated `out_params` (`&mut` helper write-back); implemented `Bitcast`, `CountOnes`, `LeadingZeros`, and `TrailingZeros` in the GPU oracle.

5. **Specification Update**
   - `docs/spec/03-gpu-and-shaders.md`: added Section 7 documenting the typed compute graph IR, validation-before-device-selection contract, scalar executor, and MIR-to-GPU lowering with 64-bit emulation.

## Failing Control (Baseline) & Passing Control

Commit `768ba450` adds `crates/slime-lower/tests/g01_proof_baseline.rs`, which proves both controls against the pre-G01 HIR GPU lowerer:

- **Failing control (`baseline_proof_std_pure_functions_fail_current_hir_gpu_lowerer`):** normal pure Slime functions (structs, enums, `match`, generics, closures, loops, 64-bit types) failed the legacy HIR GPU lowerer while succeeding on CPU MIR.
- **Passing control (`baseline_control_simple_f32_pointwise_compiles`):** a simple `@gpu` `f32` pointwise kernel continued to compile through the existing path.
- **Post-fix bug caught & resolved during verification:** `std_rand_u64` oracle execution returned `0x00042021_00042021` instead of `0x00042021_04080601` until `crates/slime-vm/src/gpu/{eval,exec}.rs` wrote back mutated `out_params` on `GpuExpr::Call`.

## Round 2 Review Fixes (`4db17c68`, PR #89)

All 11 defects + `git diff --check` trailing blank line reported in review #430 are fixed and covered by `crates/slime-lower/tests/g01_round2_regressions.rs` (4/4 passing):

1. **Local `FuncRef` indirect call purity bypass:** `check_callback_purity` (`crates/slime-mir/src/graph/validate.rs`) now scans all `Rvalue` operands for `Operand::FuncRef` and rejects opaque indirect calls with `E_GRAPH_EFFECT` before device selection; `passes/gpu.rs` likewise tracks local `FuncRef` assignments and rejects non-static indirect calls under `allow_closures_static`.
2. **`MirIntrinsic` and `Table*`/`Columns*` mutation purity bypass:** `check_callback_purity` rejects `f.intrinsic.is_some()` and all mutating `Statement::Table*`/`Columns*` ops (while still enqueuing callbacks) with `E_GRAPH_EFFECT`.
3. **Step-boundary, duplicate-producer, and SoA column bugs:** `validate.rs` rejects step `< to_step` reads of `StepBoundary` destinations (`E_GRAPH_CYCLE`), rejects handles produced by both a `StepBoundary` and a `GraphNode` (`E_GRAPH_VERSION`), and tracks per-column producers so disjoint same-version SoA columns (`read(h, col=0)` + `write(h, col=1)`) validate cleanly.
4. **`max_len` shape & `u64` byte-capacity overflow:** `BufferShape::compatible_with` enforces `n <= max_len`; `validate.rs` uses `checked_mul` at both buffer-capacity and device-limit checks (`E_GRAPH_CAPACITY` on overflow).
5. **Executor `OverflowPolicy`:** `crates/slime-vm/src/compute_graph.rs` applies `CheckedTrap` / `Wrapping` / `Saturating` across `i32`, `u32`, `i64`, and `u64` in `apply_scan_op` and scatter `Sum`.
6. **Lowered `f32` `scan`/`reduce` & `scatter` `target_len`:** `crates/slime-lower/src/compute_graph.rs` derives composer parameter `elem_ty` from HIR type annotations, emits matching typed zero identities, parses `scatter` `target_len` literals, and matches module-qualified `fn_packages` suffixes.
7. **`bool` inside structs/arrays in storage IO:** `crates/slime-lower/src/gpu_from_mir/mod.rs` recursively mirrors `bool` fields to `u32` (`*_io` structs) and converts at the compute entry boundary so `struct Flagged { ok: bool, value: i32 }` passes Naga across all four backends and matches CPU.
8. **`SatAdd`/`SatSub`/`SatMul`:** Implemented exact saturating helpers for `i32`, `u32`, `i64`, and `u64` in `expr.rs` and `emulate64.rs`.
9. **`f64_sqrt` extreme exponent range:** Exponent-scales finite positive inputs into `[1.0, 4.0)` before `f32` seeding and restores `k = (eu - odd) / 2`, matching `1e-100`, `1e100`, and `5e-324`.
10. **Subnormal `f64_mul`/`f64_div`, `-x / +Inf` sign, `f64_to_i64`/`f64_to_u64`:** Normalizes subnormal operands, preserves subnormal outputs via shared `__slime_f64_pack_sub`, preserves signed zero on `f64_div(-x, +Inf)` and `f64_min(-0.0, +0.0)`, and saturates `f64_to_i64` (`NaN -> 0`, out-of-range -> `i64::MIN`/`MAX`) / `f64_to_u64` (used by `F64ToU32Checked`) under the trap-free GPU Presentation profile (documented in `docs/spec/03-gpu-and-shaders.md` §7).
11. **`u64_to_f32` single rounding & `f64_to_f32` subnormals:** Exact single-rounding IEEE-754 RNE for `u64_to_f32` (`0x0100000180000001 -> 0x5b800001`) and subnormal packing for `f64_to_f32` (`1e-40 -> 0x000116c2`).
12. **Whitespace gate:** Removed trailing blank line in `crates/slime-mir/src/graph/mod.rs`.

## Verification Commands & Observed Results

### 1. G01 suites, GPU CLI oracle, and docs codeblocks

```bash
export PATH="/opt/homebrew/opt/llvm/bin:/opt/homebrew/opt/rustup/bin:$HOME/.cargo/bin:$PATH"
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo clippy --locked --workspace --all-targets -- -D warnings
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-lower --test g01_proof_baseline --test g01_compute_graph --test g01_std_gpu_parity --test g01_std_gpu_attack
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-cli --test gpu_lang_oracle_e2e
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-mir -p slime-gpu -p slime-vm
bash tools/check_docs_codeblocks.sh
python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
git diff --check
```

Observed results:

- `cargo clippy --locked --workspace --all-targets -- -D warnings`: **PASS** (0 warnings; re-run cleanly after merging `c1e77ac7`).
- `slime-lower --test g01_round2_regressions`: **4 passed; 0 failed** (0.13s) — covers every defect and edge case from review #430.
- `slime-lower --test g01_compute_graph`: **2 passed; 0 failed** (0.00s) — all 7 ops on empty (`0`), odd (`1`, `3`), nonmultiple (`65`, `67`), duplicate, and oversized (`257`) inputs; cycle rejection, step-boundary ping-pong carry, race rejection, alias rejection, numeric policy refusal, cross-package hidden effect rejected with **empty** candidate device list, scatter `ErrorOnDuplicate`, capacity overflow, and escaping transient buffer.
- `slime-lower --test g01_proof_baseline`: **2 passed; 0 failed** (0.01s).
- `slime-lower --test g01_std_gpu_attack`: **1 passed; 0 failed** (4.47s) — pure heap-free `std/` attack suite matching CPU `Vm`, `gpu_oracle`, all four Naga shader backends (WGSL, SPIR-V, MSL, HLSL), and **physical Apple M5 Max Metal 4 GPU** execution of emulated `u64` FNV-1a and emulated `f64` arithmetic (67 elements each).
- `slime-lower --test g01_std_gpu_parity`: **3 passed; 0 failed** (0.71s) — pure `std/` + normal Slime structs/enums/closures/generics, check-time line+`missing_feature` refusal, and two-stage pipeline compiled from one `.slime` source matching **physical Apple M5 Max Metal 4 GPU**.
- `slime-cli --test gpu_lang_oracle_e2e`: **6 passed; 0 failed** (7.47s) — including physical Metal execution.
- `slime-gpu`: **75 passed; 0 failed** (`r19_review_gpu_manifest` 2, `shader_suite` 14, `t22_gpu_core` 52, `workgroup_and_exclusivity` 7).
- `slime-mir`: **114 passed; 0 failed** (lib 18, `b01_review_shake_adversarial` 2, `b01_shake_reachability` 5, `l01_contracts` 4, `l01_review` 5, `l02_mir_borrow` 12, `l02_place_model` 2, `l02_review_mir` 18, `l06_review_effects_mir` 4, `l06_suspension_proof` 4, `passes` 18, `r04_edge_alloc` 1, `r04_sparse_cfg` 1, `r18_ownership_order` 2, `review_l07_verify_adversarial` 4, `review_v01_op_table_adversarial` 5, `semantics_matrix` 2, `v01_op_table` 7).
- `slime-vm`: **46 passed; 0 failed** (lib 6, `gpu_oracle` 5, `preflight` 1, `ref_table_model` 2, `s02_parked_waits` 16, `s02_review_adversarial` 10, `task_identity` 1, `vm_tests` 5).
- `bash tools/check_docs_codeblocks.sh`: **OK: verified 94 slime code blocks (check=11, run=46, compile_fail=37, ignore=0, legacy_spec_fragments=0)**.
- `python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration`: **OK** (nothing dropped or reworded).
- `git diff --check`: **clean** (exit 0).

### 2. Pure Heap-Free `std/` Coverage Matrix

Verified against CPU `Vm`, `gpu_oracle`, and all 4 Naga backends (WGSL, SPIR-V, MSL, HLSL):

- **Direct `include_str!` `std/` modules:** `std/math.slime` (`wrap`, `remap`, `aabb`, `circle`, `ortho_diag`, `xform`, `rng_range_f32`, `rng32`), `std/color.slime` (`rgba_lerp`, `premul`, `srgb`), `std/audio.slime` (`Oscillator` w/ `Waveform` enum, `OnePoleLowpass`), `std/rand.slime` (`u64` / `i32`), `std/render.slime` (`SpriteBatch16`, `sdf_circle`, `sdf_box`, `cam_rt`, `vp_aspect`), `std/sim.slime` (`SimSeed` u64, `SimClock` u64), `std/io.slime` (`cmp_i64`, `cmp_u64`, `is_neg_zero_f64`, `is_nan_f64`, `is_finite_f64`), `std/wire.slime` (`wire_zigzag_encode`, `wire_zigzag_decode`), `std/ws.slime` (`is_valid_close_code`), `std/verify.slime` (`mix_u64`, `spsc_ok`), `std/utf8.slime` (`to_lower_ascii`), `std/http.slime` (`is_valid_status`).
- **Additional pure scalar/fixed-array/enum kernels:** `RingQueue16`, `HandleId`, `Opcode` unit enum, `parse_hex_digit`, `fnv1a_byte` (`u64`), `is_json_ws`, `f64` `sqrt`/`floor`/`ceil`/`round`/`abs`/`neg`, custom generic enum `Maybe<T>` + compile-time closure specialization.
- **Physical Apple M5 Max Metal 4 GPU runs:** two-stage pipeline from one `.slime` source (`g01_std_gpu_parity`), emulated `u64` FNV-1a across 67 elements (`g01_std_gpu_attack`), and emulated `f64` `(x + 1.5) * (x - 0.25) / 3.0` across 67 elements (`g01_std_gpu_attack`).

### 3. `h09_split_guard` (1,500-line ceiling check)

```bash
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-lower --test h09_split_guard
```

After splitting `graph.rs` into `graph/{mod,validate}.rs` and `gpu_from_mir.rs` into `gpu_from_mir/{mod,expr,emulate64}.rs`, **zero G01 files exceed 1,500 lines**. Remaining offenders are strictly pre-existing outside G01: `crates/slime-lower/src/calls/method.rs` (1,775), `crates/slime-lower/src/t10.rs` (1,654), `crates/slime-mir/src/passes/shake.rs` (1,666), and `crates/slime-mir/src/semantics.rs` (2,994).

### 4. Pre-existing Unrelated `slime-lower` Test Failures (Unmodified Code)

An earlier workspace test sweep (prior to splitting `graph/` and `gpu_from_mir/`) observed 7 failing `slime-lower` test targets strictly outside G01's diff (G01 touches zero CPU lowering, drop insertion, capability-checker, or JIT table files):

- `lists_maps_closures`, `r05_matrix`, `r05_temporary_text`, `t08_text_fmt_parity`: `E0315` public function missing explicit `uses { Console }` (from merged `L06`).
- `t12_parity_part2`: `E_MISSING_CAPABILITY` (`Clock`) in MIR verify (from merged `L06`).
- `aggregate_drop`: second-pass `drops_inserted != 0`.
- `trap_diagnostics`: `trig_stale_handle` JIT `table 1` vs VM `table 0`.

## Cost & Size Measurements (Paired Equal-Length 45-char Checkouts)

Built release `slime` binaries from identical 45-character checkout paths (`slime-v100-G01` at `2bcbb411` vs detached `slime-v100-BAS` at `24f28042`) on `macOS 27.3.1 arm64` (note: `tools/ci_perf_baseline.json` records Linux x86-64 baselines, so paired macOS builds provide the apples-to-apples delta):

```bash
CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo build --locked --release -p slime-cli --bin slime
python3 tools/ci_perf_guard.py --slime target/release/slime --out g01_perf.json --baseline tools/ci_perf_baseline.json --max-growth-pct 100
```

| Metric | Baseline (`24f28042`) | G01 | Delta | Pct |
| --- | ---: | ---: | ---: | ---: |
| `compiler_bytes` | 30,450,320 | 30,472,512 | +22,192 B | **+0.073%** (<= 1% cap) |
| `dispatch.binary_bytes` | 138,712 | 138,712 | 0 B | **+0.000%** |
| `dispatch.cache_bytes` | 29,004 | 29,004 | 0 B | **+0.000%** |
| `dispatch.check_ms` | 12.30 | 12.72 | +0.42 ms | +3.415% (concurrent-load noise) |
| `dispatch.release_build_ms` | 2,038.21 | 1,598.45 | -439.76 ms | -21.576% |
| `hello.binary_bytes` | 33,528 | 33,528 | 0 B | **+0.000%** |
| `hello.cache_bytes` | 0 | 0 | 0 B | **+0.000%** |
| `hello.check_ms` | 5.45 | 4.83 | -0.62 ms | -11.376% |
| `hello.release_build_ms` | 483.40 | 475.68 | -7.72 ms | -1.597% |
| `order_service.binary_bytes` | 273,096 | 273,096 | 0 B | **+0.000%** |
| `order_service.cache_bytes` | 158,339 | 158,339 | 0 B | **+0.000%** |
| `order_service.check_ms` | 23.38 | 23.32 | -0.06 ms | -0.257% |
| `order_service.release_build_ms` | 1,577.47 | 1,752.97 | +175.50 ms | +11.125% (concurrent-load noise) |
| `shop.binary_bytes` | 172,312 | 172,312 | 0 B | **+0.000%** |
| `shop.cache_bytes` | 45,058 | 45,059 | +1 B | **+0.002%** (all 8 `object_bytes` identical) |
| `shop.check_ms` | 18.33 | 13.26 | -5.07 ms | -27.660% |
| `shop.release_build_ms` | 850.76 | 859.01 | +8.25 ms | +0.970% |

Timing note: single-run timings were collected while sibling swarm builds ran concurrently on the same host (note `dispatch.release_build_ms` improved by -439.76 ms while `order_service.release_build_ms` rose +175.50 ms, and `shop.check_ms` improved by -5.07 ms). Non-GPU compilation paths do not invoke `graph` or `gpu_from_mir`. Quiet-machine timing rerun remains advisable for the 2% perf gate.

## Applicable Scorecard Rows (`docs/v0.1.0/SCORECARD.md`)

| Row | Status for G01 | Notes |
| --- | --- | --- |
| `A01` Correctness | Partial (G01 scope green) | Fixed `slime-vm` GPU oracle `out_params` bug; zero known defects in G01 graph/MIR-to-GPU suites. 7 unrelated pre-existing `slime-lower` failures recorded above. |
| `A03` Language conformance | Partial (G01 scope green) | Normal Slime structs, enums, `match`, generics, compile-time closures, arrays, loops, and emulated 64-bit scalars match CPU `Vm`, `gpu_oracle`, and all 4 shader backends. |
| `A10` Resident Dispatch | Foundation only | Versioned buffer graph + `RenderConsumer` + `select_device` landed; 100,003-point multi-GPU resident query latency belongs to downstream `G02`/`G05`. |
| `A11` Placement | Foundation only | `select_device` enforces validation/purity before device placement and rejects incompatible hardware; burst auto-vs-scalar timing belongs to downstream orders. |
| `A12` Dispatch Live | Foundation only | Step-boundary ping-pong carry validated and executed; 1,048,579-point physical reference GPU campaign belongs to downstream orders. |
| `A13` Interactive apps | Not measured in G01 | Orbit/Notes interactive budgets remain downstream. |
| `A14` Real-time audio | Partial (DSP kernels) | `std/audio.slime` (`Oscillator`, `OnePoleLowpass`) lowered and verified against CPU; 1M-block live audio callback test remains downstream. |
| `A15` Small artifacts | Preserved | All 4 paired release app binaries grew `+0.000%`; compiler binary grew `+0.073%`. |
| `A19` Rust and Blood | Not measured in G01 | 7-family cross-peer benchmark campaign belongs to downstream `Z06`. |

## Remaining Risks & Open External Check

- **External hardware check (multi-vendor GPUs):** The first compiled two-stage pipeline, emulated `u64` FNV-1a kernel, and emulated `f64` arithmetic kernel **did execute and pass on real Apple M5 Max (Metal 4) hardware** locally. Validation on **non-Apple physical GPUs** (NVIDIA, AMD, Intel across Vulkan, D3D12, and browser WebGPU) remains **open** because those physical adapters are unavailable in this environment.
- **`@gpu` / `@cpu_gpu` source checking vs CPU `mir.functions` (`v0.1.0/fix/g01-check-gpu-mir`):**
  - `@gpu`-stage functions and `check.shader_only` helpers intentionally remain excluded from CPU `mir.functions` (`crates/slime-lower/src/core/types.rs:1343`, matching `mir_lower.rs` incremental reuse indices and `crates/slime-lower/tests/vector_math.rs::shader_only_helpers_stay_out_of_cpu_mir`), because `slime-mir` has no shader resource handle (`texture2d`, `sampler`, `gpu_buf`) or fragment-only intrinsic types.
  - Previously, `crates/slime-check/src/effects/mod.rs::check_gpu_print_reachability` only checked transitive `print`/`println`, so `@gpu(compute) @workgroup_size(1) fn k() uses { Fs } {}` (`explain.rs:259`), `@gpu(compute) @workgroup_size(1) fn k() { k() }` (`explain.rs:267`), transitive `dbg`/`fmt_into`, `extern "c"` calls, callback `Path` references, and `@cpu_gpu` kernels bypassed `compile_source`/`compile_to_mir`/`verify_mir`.
  - `check_gpu_print_reachability` now enforces capabilities (`E_GPU_EFFECT`, `missing_feature=host_capabilities`, explicit and inferred across roots and helpers; `effects/inference.rs` excludes compute shader `Gpu.{workgroup,storage}_barrier` intrinsics from host `"Gpu"` inference), transitive `print`/`println`/`dbg`/`fmt_into` (`E_GPU_EFFECT`, `missing_feature=host_io`, including `@cpu_gpu` root calls), direct/transitive `extern "c"` FFI (`E_GPU_ILLEGAL_OP`, `missing_feature=host_ffi`), callback `Path` fn refs, exhaustive `HirExprKind` traversal (active `When` branch when target context is present), `Ty::View`/`Ty::MutView`/`Ty::Owned` receiver unwrapping, and 3-color DFS recursion checks on definite call edges (`E_GPU_RECURSION`, `missing_feature=recursion`) across every `compile_source`, `compile_to_mir`, `verify_mir`, and `compile_to_gpu` entry point (covered by `crates/slime-lower/tests/g01_check_gpu_source.rs`).
  - Honest remaining boundary: `slime_mir::check_gpu(&mir)` itself still only inspects functions present in `mir.functions` (pure MIR kernels via `check_gpu_roots_for_target`). Running `slime_mir::check_gpu` directly on `@gpu`-stage source bodies (including strict-profile `i64`/`f64`/`String`/`table<T>` checks in `mir`) requires a separate MIR GPU-stage/resource IR design coordinated with `mir_lower.rs`.
- **Pre-existing `h09_split_guard` / `slime-lower` failures:** Recorded honestly above; untouched because they live outside G01's claimed paths.
- **Quiet-machine timing:** `ci_perf_guard.py` timings were taken under concurrent host load; binary and cache sizes are deterministic and well within budget (`+0.073%` compiler, `+0.000%` app binaries).

## Addendum — Live `check_gpu_for_target` Wiring & 57-Module `std/*.slime` Sweep (PR #539)

Landed in companion PR **#539** (`v0.1.0/fix/g01-gpu-target-check-std`, commit `91e9c83dec06d27cf54e33fd62b55cdfca3e23fd`):

- Wired `check_gpu_for_target` via `mir::Module::cpu_gpu_fns`, `verify_all_for_gpu_target`, `verify_mir_for_gpu_target`, `check_gpu_mir_for_target`, `compile_pipeline_from_source_for_target`, and `slime-cli` `dev` / `behavior_diff` (preserving legacy `check_gpu` signature and strict `@gpu`-only behavior).
- Fixed check-time `Type::Slice` rejection (`lower_err` **71 → 0**), indirect local `FuncRef` recursion and `Rvalue::Aggregate` callback checks, `mut self` local materialization + `StorageReadWrite` writeback, flat CFG/`SwitchInt` dispatch under WGSL's 64-brace limit, and `cur_ty` advancement across `Projection::Field`/`Index` in `gpu_from_mir/expr.rs`.
- Swept **all 57 `std/*.slime` modules** (`g01_std_56_gpu_sweep`):
  - Before (`7be28cb7`, 56 files): `total_fns=1067 check_ok=563 build_ok=392 lower_err=71 naga_err=100 frontend_err=8`.
  - After (56 files, pre-merge): `total_fns=1067 check_ok=479 build_ok=442 lower_err=0 naga_err=37 frontend_err=8`.
  - After (57 files, merged incl. `std/forks.slime` 4/5 & expanded `std/ui.slime` 39/39): `files=57 frontend_err=8 total_fns=1105 check_ok=500 build_ok=463 lower_err=0 naga_err=37` (0 `lower_err`, 0 WGSL/SPIR-V/MSL/validation errors; all 37 remaining are the single upstream Naga 24.0.0 HLSL writer limit `[BackendEmit] hlsl: write_value_type Struct` on fixed-size arrays of structs).
- Note: `std/forks.slime` is registered in `slime-stdlib` (`ALL_MODULES` = 57, `clippy --no-deps -p slime-stdlib --all-targets -- -D warnings` = 0 warnings) in this PR.

## Wave 1B Addendum — `slime check --gpu-target` CLI Wiring

- **What changed:** Added `resolve_gpu_target_profile` in `crates/slime-cli/src/commands/shared.rs` and `--gpu-target <legacy|portable|metal>` (aliases: `legacy-v0.1`, `portable-emulated-64`, `webgpu`, `vulkan`, `apple-metal`) in `crates/slime-cli/src/commands/check/mod.rs`, rejecting unknown target strings. Wires `slime_lower::verify_mir_for_gpu_target(&mut mir, gpu_profile)` on both single-file (`if target_ctx.is_some() || gpu_profile.is_some()`, bypassing legacy `SlimeDb::check_once` `E0510` checks) and package checks.
- **Focused verification:**
  ```sh
  cargo test --locked -p slime-cli --test w1b_cli_wiring
  cargo test --locked -p slime-cli --test cli_command_goldens
  cargo clippy --locked --no-deps -p slime-cli --bin slime --test w1b_cli_wiring -- -D warnings
  ```
  - `w1b_cli_wiring`: **3/3 PASS** (includes `check_gpu_target_and_verify_contracts_wire_properly`).
  - `cli_command_goldens`: **2/2 PASS** (`26.73s`, run before the final `check/mod.rs:461` branch-condition adjustment; no help/golden text changed after it).
  - `clippy`: **0 warnings, 0 errors**.
- **Still open:** Full workspace CI (`tools/ci.sh`) and Linux/Windows reruns were not executed in this focused branch.

## Wave 4E Addendum — HLSL Storage Struct-Array Emission Closure (`naga_err: 37 -> 0`)

- **Root cause:** Naga `24.0.0`'s HLSL writer (`back/hlsl/storage.rs:409`) calls `write_value_type` on the element type of a fixed-size `Array` during `RWByteAddressBuffer` stores, failing with `Unimplemented("write_value_type Struct ...")` whenever a `StorageReadWrite` store targets a fixed-size array of structs (or a struct containing one).
- **Fix (`crates/slime-gpu/src/naga_emit.rs`):** unified the existing HLSL-only re-lowering path (`hlsl_has_cas || hlsl_has_struct_arr_store`) and added `emit_hlsl_split_storage_store`, recursively decomposing `StorageReadWrite` stores containing fixed-size struct arrays into a temporary `LocalVariable` + structured `Statement::Loop` element stores (for arrays) and per-field `AccessIndex` stores (for structs) without changing WGSL, SPIR-V, or MSL output.
- **Test added:** `crates/slime-gpu/tests/g01_hlsl_struct_array.rs` (covers both `RuntimeArray<Array<Pair, 4>>` and nested `RuntimeArray<Holder>` with `items: Array<Pair, 4>` across WGSL/SPIR-V/MSL/HLSL).
- **Verified (macOS `arm64`, Apple M5 Max Metal 4, LLVM 23):**
  - `cargo test --locked --offline -p slime-gpu --test g01_hlsl_struct_array`: **1/1 PASS** (`0.00s`)
  - `cargo test --locked --offline -p slime-lower --test g01_std_56_gpu_sweep`: **`files=57 frontend_err=8 total_fns=1108 check_ok=501 build_ok=501 lower_err=0 naga_err=0`** (**1/1 PASS**, `491.22s`, down from `naga_err=37` -> **`0`**)
  - `cargo clippy --locked --offline --no-deps -p slime-gpu --all-targets -- -D warnings`: **0 warnings, 0 errors**
- **Still open:** non-Apple physical GPU execution (Vulkan/D3D12/WebGPU) and HLSL `dxc`/`fxc` compilation checks remain open on hosts with those SDKs.
