# W03 Evidence — Owned State, Nested/Columnar Captures, Surface GPU Lowering, and `MTLMathModeSafe`

- Order: `W03`
- Author: `helium-w03-forks`
- Branch: `v0.1.0/fix/helium-w03-forks`
- Base: `origin/v0.1.0/fix/jan-progress` (`63495054`)
- TDD red commit: `44f69bd3` (`crates/slime-lower/tests/w03_forks_owned_columns_gpu.rs`)
- Implementation commit: `204d7109`

## Machine & Tool Versions

- Host: Apple M5 Max (`arch=apple9`), macOS `27.3.1`, `arm64`
- Rust: `rustc 1.100.1 (20ddd0171 2026-11-25)`
- Clang/LLVM: `Homebrew clang version 23.1.8` (LLVM/LLD 23)
- Node: `v26.15.1`
- Metal runtime: built directly from `runtime/slime-rt-gpu/build.sh` (zero changes to `runtime/` or `crates/slime-mir/`)

## What Changed

1. **`crates/slime-lower/src/conc/forks.rs`**
   - **Columnar (`columns<T>.project(...)`) captures:** `fork_capture` now accepts immutable `Type::ColumnsView { mutable: false, .. }` when every projected column satisfies `fork_value`, running through the verified disjoint-write `ParForReduce` worker ABI.
   - **Nested immutable input shapes & implicit-ref params:** `fork_capture` accepts immutable `Array` / `Struct` wrappers around read-only views (requiring `view_structs.contains(id)` whenever a struct holds a view so `env.rs::ty_has_view` agrees) and immutable `Ref { mutable: false, inner }` captures to plain non-drop, non-linear records without handles/tables/closures/fat pointers. Enclosing mutations remain rejected with `E0421`.
   - **Owned fork outputs (`Vec<T>`, `String`, structs containing them):** `fork_output` accepts owned heap buffers (no views, handles, closures, or linear values) when `can_build_fork_default` holds, emitting `build_default_operand` **inside** the `fill` block so every slot receives its own distinct zero-capacity empty owner rather than moving a single handle across slots.
   - **Surface `forks(...)` closure-to-GPU lowering:** for plain value signatures, `try_emit_fork_gpu_kernel` skips bodies containing nested concurrency (`FnForks`, `FnParFor`, `FnTasks`, `FnSpawn`) via `hir_block_has_nested_concurrency`, synthesizes private `__fork_gpu_*`, validates it through `lower_mir_fn_to_gpu(..., GpuTargetProfile::portable_emulated_64(), 64)`, retains the kernel (private, stripped by `shake.rs` in release builds when unreferenced) only on `Ok`, and pops it cleanly on `Err` for honest CPU fallback.

2. **`crates/slime-forks/src/gpu.rs` & `crates/slime-forks/src/lib.rs`**
   - Added `MetalMathMode` (`Default`, `Safe`, `Fast`) wrapping Wave 1C's existing `NativeGpuDriver::set_math_mode` (no changes needed in `runtime/slime-rt-gpu/slime_gpu_metal.m`, which already exposes `MATH_MODE` with `MTLMathModeSafe` + `MTLMathFloatingPointFunctionsPrecise`).
   - Added `run_physics_metal_gpu_with_math_mode` (keeping `run_physics_metal_gpu` defaulted to `MetalMathMode::Default` and pure-`u32` `PHYSICS_MSL_SOURCE`).
   - Added `PHYSICS_MSL_NATIVE_F32_SOURCE`: runs `+`, `-`, `*`, and comparisons on native hardware `float` under `MTLMathModeSafe` with `#pragma clang fp contract(off)` and exact round-to-nearest-even `fdiv_exact`/`fsqrt_exact`.
   - **Key hardware finding on Apple Metal 4 (macOS 27.3.1):** `MTLMathModeSafe` alone still contracted `a * b + c` into FMA, causing **`124,653` bit mismatches** across 10,000 worlds (`first=(0, ("px", 0, 1076179685, 1076179683))`). Adding `#pragma clang fp contract(off)` reduced mismatches to **`0`** (`first=None`) across all 10,000 worlds x 57 `f32` fields x 240 ticks. Negative control in `w03_metal_math_and_soa.rs` asserts stripping the pragma drifts.
   - Added `CompiledGpuForkRun` and `dispatch_compiled_fork_metal` to execute compiler-lowered `slime_gpu::CompiledGpuBundle` shaders on live Metal (enforcing buffer-slot count `<= 30`, validating pipelines even when `count == 0`, prepending `#pragma clang fp contract(off)` in `Safe` mode, zero silent CPU fallback).

3. **`crates/slime-forks/src/columns.rs`**
   - Added SoA columnar packers (`ShopColumns`, `MatchColumns`, `RetryColumns`) with exact `pack`/`unpack`, `to_le_bytes`, and fail-closed `from_le_bytes` matching `PhysicsColumns`.

4. **`crates/slime-check/src/t12/`**
   - Unchanged; existing `fork_isolation`, `s01_task_semantics`, and `columns` suites already reject enclosing mutations and illegal views (verified 13/13 pass).

## Before (`44f69bd3`) vs After (`204d7109`)

Commands run with `CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2`, `CARGO_TARGET_DIR=<target-dir>`, and `SLIME_GPU_METAL=<target-dir>/rt-gpu/slime_gpu_metal`:

```sh
cargo test --locked --offline -p slime-lower --test w03_forks_owned_columns_gpu -- --nocapture
cargo test --locked --offline --release -p slime-forks -- --nocapture
cargo test --locked --offline -p slime-lower --test w03_forks_owned_columns_gpu --test forks_parallel --test fork_borrow --test fork_packed --test review_fork_offsets --test w03_forks_syntax --test w03_review_january_map --test s07_par_disjoint_writes --test empty_collection_accounting --test replaced_storage
cargo test --locked --offline -p slime-check --test fork_isolation --test s01_task_semantics --test columns
cargo clippy --locked --offline --no-deps -p slime-forks --all-targets -- -D warnings
cargo clippy --locked --offline --no-deps -p slime-lower --lib --test w03_forks_owned_columns_gpu -- -D warnings
python3 -B runtime/contracts/check_contracts.py
```

- **TDD before (`44f69bd3`):** `w03_forks_owned_columns_gpu` — **1 passed, 5 failed** (`passing_control_plain_slice_and_rejection_controls` ok; `columns_view_capture`, `nested_view_struct_capture`, `immutable_ref_param_capture`, `local_and_returned_owned_state`, and `gpu_eligible_fork_lowers_to_validated_kernel_and_matches_metal_gpu` all failed with `0 != 1`).
- **After (`204d7109`):**
  - `slime-forks` `--release` (live Apple M5 Max + headless Chrome WebGPU): **21/21 passed** (`w03_forks` 6/6, `w03_metal_math_and_soa` 3/3, `w03_review_spruce_adversarial` 7/7, `w2c_review_birch_adversarial` 3/3, `w2c_webgpu_vulkan` 2/2).
    - `10k` physics (`240` ticks, `0` bit mismatches on default pure-`u32` and `MTLMathModeSafe` hybrid):
      - `default` pure-`u32`: `scalar=105.21 ms`, `kernel=54.83 ms`, `wall=60.43 ms` (`1.92x` kernel / `1.74x` wall in `w03_metal_math_and_soa`; `2.33x` kernel / `2.04x` wall in `w03_forks`).
      - `safe` hybrid (`MTLMathModeSafe` + `#pragma clang fp contract(off)` + exact `fdiv_exact`/`fsqrt_exact`): `kernel=15.22 ms`, `wall=20.80 ms` (**`6.91x` kernel / `5.06x` wall** in this run; `6.058 ms` / `17.29x` kernel earlier when GPU was warm; hardware `sqrt`/`/` with `#pragma clang fp contract(off)` also measured `6.729–6.756 ms` / `15.09–15.15x` kernel with `0` mismatches on Apple M5 Max).
    - Chrome WebGPU (`vendor=apple arch=metal-3`): `1,000` worlds x `240` ticks exact (`wall_ms=1046.97`).
  - `slime-lower` (VM, verified Cranelift JIT, LLVM native ASan/UBSan, Wasm32 + live Metal `4,096`-world surface `forks()` kernel): **25/25 passed** (`w03_forks_owned_columns_gpu` 7/7 incl. nested `forks` and owned `Vec<u64>` / `String` balanced alloc/free accounting, `forks_parallel` 2/2, `fork_borrow` 2/2, `fork_packed` 1/1, `review_fork_offsets` 2/2, `w03_forks_syntax` 2/2, `w03_review_january_map` 2/2, `s07_par_disjoint_writes` 5/5, `empty_collection_accounting` 1/1, `replaced_storage` 1/1).
  - `slime-check`: **13/13 passed** (`columns` 6/6, `fork_isolation` 3/3, `s01_task_semantics` 4/4).
  - Strict Clippy (`-D warnings`): **0 warnings / 0 errors** for both `slime-forks --all-targets` and `slime-lower --lib --test w03_forks_owned_columns_gpu`.
  - `runtime/contracts/check_contracts.py`: `0` lines changed under `runtime/` or `crates/slime-mir/`; pre-existing failure on base `63495054` (`compressed trusted inventory stale: crates/slime-mir/src/trusted/inventory.tsv.gz`).

## Artifact Sizes

- `libslime_forks.rlib` (release): `678,696` bytes
- `libslime_lower.rlib` (debug): `23,549,192` bytes (base `borrowed-inputs.md`: `23,272,944` bytes in a separate dev config, `+1.19%` dev archive; unreferenced `__fork_gpu_*` functions are stripped by `shake.rs` in release builds; no guarded CLI binary benchmark changed)

## Still Open (Hardware / Out-of-Scope)

- **Discrete mid-range GPU 100x figure (W03 external gate):** requires a physical mid-range GPU (NVIDIA/AMD/Intel). Apple M5 Max measured `15.1–17.3x` kernel (`8.7–9.2x` wall) with `#pragma clang fp contract(off)` + `MTLMathModeSafe`.
- **Live Vulkan driver execution:** requires a host with Vulkan headers/ICD (absent on this macOS host).
- **Direct read-only `Vec<T>` / `String` / `columns<T>` (non-view) captures in parallel workers:** require worker-side handle-table sharing across `slime-cranelift`/`slime-llvm` (outside this change's write scope); users can borrow `xs[..]`, `s.as_str()`, or `cols.project(...)` today for parallel execution.
- **Automatic runtime GPU dispatch inside `slime-vm`/`slime-cranelift`/`slime-llvm` for `forks(...)`:** surface `forks(...)` now emits validated `__fork_gpu_*` kernels and `slime-forks` provides `dispatch_compiled_fork_metal` for live execution, while automatic backend dispatch selection remains follow-up work inside the engine crates.
- **Qualified release binary size/timing comparison against `cdc18ee3`:** not run in this focused order branch.

## Review Rework Addendum (`1273320c`)

Fast-forwarded `origin/v0.1.0/review/helium-w03-forks` (`1273320c`) without modifying either review test file:

1. **Duplicate closure leak on aborted GPU lowering (`crates/slime-lower/src/conc/forks.rs:432,439,458`):**
   - Replaced early returns and single `pop()` with `self.module.functions.truncate(prev_fns)` across all three abort exits in `try_emit_fork_gpu_kernel`.
   - Observed MIR functions for `helium_review_w03_forks::fork_gpu_candidate_does_not_duplicate_closures_on_abort`:
     - `closures=["run_closure", "__let_closure_5"]` (**`__let_closure_9` eliminated; 0 duplicate closures**).
     - `all=["run_closure", "__t12_env_new_1", "__t12_env_get_2", "__t12_env_drop_3", "__let_closure_5", "__par_leaf_4", "__par_merge_6", "__par_reduce_7"]`.
     - Note: the review test's assertion `f.param_count == 1 && f.name != "run_closure" && !f.name.contains("par")` still reports `count=3` because it also matches the two 1-param outer `forks()` env helpers (`__t12_env_get_2`, `__t12_env_drop_3`) alongside the single inner closure `__let_closure_5`. Left `helium_review_w03_forks.rs` untouched for the reviewer to tighten that filter.

2. **`MetalMathMode::Safe` / `PHYSICS_MSL_NATIVE_F32_SOURCE` subnormal FTZ (`crates/slime-forks/src/gpu.rs:955,972-979`):**
   - Inspected macOS 27.3.1 SDK `Metal.framework/Headers/MTLLibrary.h` lines 250–450: `MTLCompileOptions` exposes no denorm-preserving flag (`mathMode`, `mathFloatingPointFunctions`, `preserveInvariance`, `floatingPointConversionRoundingMode` only).
   - Updated doc comments on both `MetalMathMode::Safe` and `PHYSICS_MSL_NATIVE_F32_SOURCE` to explicitly disclose **FTZ on subnormals** for native hardware `float` `+`/`-`/`*` on Apple GPUs and state that `PHYSICS_MSL_SOURCE` (pure-`u32` soft-float) is the sole subnormal-exact mode.
   - Left `helium_review_w03_gpu.rs` untouched; because `edge_check` executes raw `a[gid] * b[gid] + c[gid]` directly on Apple Silicon hardware (without calling any helper from `gpu.rs`), lanes 2 and 6 (`0x00000001 * 2.0`, `3.0 * 0x00000001`) still flush to `0x00000000` (`2/3` pass in `helium_review_w03_gpu`).

### Rework Verification

- `slime-lower`: `fork_borrow` 2/2, `fork_packed` 1/1, `forks_parallel` 2/2, `review_fork_offsets` 2/2, `w03_forks_owned_columns_gpu` 7/7, `w03_forks_syntax` 2/2; `helium_review_w03_forks` 3/4 (see filter note above; zero duplicate closures).
- `slime-forks --release`: `w03_forks` 6/6, `w03_metal_math_and_soa` 3/3; `helium_review_w03_gpu` 2/3 (raw native `float *` FTZ on lanes 2 and 6).
- Strict Clippy `-D warnings`: `slime-forks --all-targets` **0w/0e**, `slime-lower --lib --test helium_review_w03_forks --test w03_forks_owned_columns_gpu` **0w/0e**.
