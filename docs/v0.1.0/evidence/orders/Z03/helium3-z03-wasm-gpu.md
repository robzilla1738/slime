# Z03 Track A: Self-Hosted Wasm32 `Clock` + Corpus Parity & Multi-Target GPU Backend (`helium3-z03-wasm-gpu`)

- **Branch:** `v0.1.0/fix/helium3-z03-wasm-gpu`
- **Base commit:** `1ced669432d7dfb9302d383e0f5e05231e0e9a03`
- **Files owned & changed (4):**
  - `compiler/src/backend_wasm.slime` (modified)
  - `compiler/src/backend_gpu.slime` (modified)
  - `compiler/tests/helium3_z03_wasm_gpu.py` (new)
  - `docs/v0.1.0/evidence/orders/Z03/helium3-z03-wasm-gpu.md` (new)
- **Zero edits** to `compiler/src/{main,check,parser,mir,ast,backend_c,backend_vm,backend_llvm,db,lsp}.slime`, `compiler/rt/`, `runtime/`, or `crates/`.
- **Cross-file coordination (`#590` / `#591` / `#600`):** Preserved `GpuBundle` (4 fields) and `emit_gpu_shaders(...)` signature untouched while adding `GpuBundleExt` and `emit_gpu_shaders_ext(...)` so Track A and Track B (`v0.1.0/fix/helium3-z03-parity`) bootstrap independently and wire cleanly post-merge.
- **Environment:** macOS 27.3.1 (Build 26C91, arm64), Apple M5 Max, Homebrew Clang 23.1.8, Apple Metal 32023.928 (`metalfe-32023.928.1`), Node `v26.15.1`, Python `3.15.3`.
- **Shared seed binaries (unchanged, never rebuilt Cargo):**
  - `slime`: `40,393,456 B`, SHA-256 `f554c1480d5eb247dea6b29fe28fae269f846de8eba7c0020e2de86373771405`
  - `slime_gpu_metal`: `74,432 B`, SHA-256 `0124ebd9ba4acd6295d2ed13f544b273dcb056d67205637446ce8af80968fd33`
  - `libslime_gpu_metal.dylib`: `74,584 B`, SHA-256 `06fad3f7bdb7b533da48ec831b9397070edd21f1c1b30cb40167a238ff018693`

## Deliverables & Root-Cause Fixes

### 1. Wasm32 `Clock` Capability & Corpus Parity (`compiler/src/backend_wasm.slime`)
- **Lazy `slime.now_ms` import matching `runtime/slime-rt-web/slime_host.mjs:996`:**
  - Pure modules keep exactly 2 imports (`env.__slime_print_str`, `env.__slime_panic`).
  - Modules calling `Clock.*` import 3 (`env.__slime_print_str`, `env.__slime_panic`, `slime.now_ms: () -> f64`).
  - Handles both qualified static `.Call "Clock.<method>"` (post-merge `#600` `mir.slime`) and `1ced6694`'s `.EnumLit "Clock"` + `.MethodCall` form, implementing `now_ms`, `unix_ms`, `now_ns`, `monotonic_ns`, `delta_secs` (via `$last_ms` global initialized to `-1.0`), `deadline_after_ns` (saturating to `u64::MAX`), `is_expired`, `sleep_until_ns`, `sleep_ms` (with numeric operand coercion to `f64`), and `poll_ready_timers` (`0`).
- **Missing Wasm32 type, math, aggregate, and ABI lowering:**
  - Heap bump allocator (`H_ALLOC` with `memory.grow` and overflow/OOM guard) + shadow stack (`$sp`) for `mut` scalar/slice parameters and arguments.
  - Full `f32`/`f64` support: arithmetic, `fmod`, `sqrt`, `abs`, `floor`, `ceil`, `trunc`, `round` (ties away from zero, fixed `emit_local_set` stack leak in `H_F64_ROUND`), `round_i32`, `min`, `max`, `clamp`, `sin`/`cos` (`H_F64_SIN` via Cody-Waite reduction + degree 13/14 Taylor polynomial in `f64`), `Inf`/`-Inf`/`NaN` formatting matching Rust `slime run` casing (`"Inf"`, `"-Inf"`, `"NaN"`).
  - `String` (`String.new`, `String.from`, `push_str`, `.len()`, `.as_str()`, equality/ordering, fixed `emit_local_set` stack leak in `H_STR_FROM`), `Vec<T>` (`Vec.new`, `.push`, growth past initial capacity 8, bounds-checked indexing/storing), structs, enums (unit/tuple/struct variants, unique shorthand variant resolution when `dst_ty == "unknown"`, complementary `Ok`/`Err` and `Some`/`None` else-branch tracking in `compute_stmt_variants`), tuples, fixed arrays, slices (read + write + bounds traps), `wrapping_add/sub/mul`, `saturating_add/sub`, `checked_add/sub/mul/div` returning `Option<T>`.
  - Geometric vectors (`vec2`/`vec3`/`vec4` and integer variants via `is_gvec_ty`/`gvec_dim` without colliding with `Vec<T>`): componentwise & scalar-broadcast binary ops, `.x/.y/.z/.w` load/store, `dot`, `.len()` (dispatched before container `.len()`), `.len_sq()`.
  - Effective local type propagation (`resolve_eff_local_tys` stored on `ctx.eff_tys` and read by `emit_operand`, `.Binary`, `.Field`, `.Index`, `.Range`, `.MethodCall`, and `println`) so `Clock.*`, enum payload reads, and `f32`/`f64` coercions validate cleanly even on `1ced6694`'s `unknown` MIR temps.
  - Float binary ops respect `dst_ty` width and explicit `f64` operands (`is_explicit_f64_op`), preventing unsuffixed `1.0 / mass` (`f32`) from emitting `f64.div` into an `f32` local.
  - Non-capturing closures and direct function-value arguments via funcref table + `call_indirect`; capturing closures fail closed with an explicit error.
  - Library module exports: when `crate.main` is absent, exports `memory` plus all top-level non-test `crate` functions under `orig_name` (still failing closed when neither `main` nor exportable functions exist).

### 2. Multi-Target GPU Shader Backend (`compiler/src/backend_gpu.slime`)
- Added `GpuBundleExt` and `emit_gpu_shaders_ext(prog, source_path, edition, wgsl_name, msl_name, hlsl_name, glsl_name, dispatch_name)` returning `.wgsl`, `.msl`, `.hlsl`, `.comp.glsl`, `.shaders.json` (`version: 2`), and `.dispatch.json` (`protocol: "slime_gpu_rt_v1"`). Kept `GpuBundle` and `emit_gpu_shaders(...)` backwards-compatible by delegating to `emit_gpu_shaders_ext`.
- **HLSL SM 6.0 (`cs_6_0` / D3D12):** emits `[numthreads(X,Y,Z)]`, `cbuffer`, `StructuredBuffer<T>`, `RWStructuredBuffer<T>`, explicit `_sl_pad_*` fields matching `std430`, `_sl_std140_*` wrappers + `_sl_unpack_*`, `_sl_make_*` constructors, `mad`/`lerp`/`frac`/`rsqrt`/`mul`, `InterlockedAdd/Min/Max/Exchange` in statement/let positions, and `AllMemoryBarrierWithGroupSync()`.
- **GLSL 450 / Vulkan compute:** emits `#version 450`, `layout(std140/std430, set = 0, binding = ...)`, `#if defined(SLIME_ENTRY_<name>)` guards for multi-kernel files, `local_size_x/y/z`, `atan`/`mod`/`inversesqrt`, `atomicAdd/Min/Max/Exchange`, and `memoryBarrierShared(); memoryBarrierBuffer(); barrier();`.
- **WGSL `normalize`:** emits un-suffixed `slime_normalize` when only one vector width uses `normalize` (zero dead `slime_normalize2/3/4` helpers, matching `helium2_z03_llvm_gpu.py:890`) and emits distinct `slime_normalize2/3/4` only when multiple widths are used in the same module (avoiding invalid WGSL overloads).
- **Explicit compute kernels, runtime slices, `@shared`, atomics, barriers:**
  - Added `is_slice_ty` / `slice_elem_ty` for runtime-sized `@storage` `[T]` parameters (in `scan_module_kernels`, `visit_fn_deps`, `infer_gpu_expr_ty`, `mark_atomic_target`, and `emit_gpu_shaders_ext`), keeping `validate_local_ty` fail-closed for non-kernel slice locals.
  - Supports `@shared` / `@workgroup_var` fixed-array declarations (with multi-kernel `shared_prefix` disambiguation in WGSL/HLSL/GLSL and entry-scope `threadgroup` decls in MSL), `workgroup_barrier()` / `storage_barrier()`, and `atomicAdd`/`atomicMin`/`atomicMax`/`atomicExchange` (`u32`/`i32` checked).
  - Fixed Slime borrow/copy rules (`-> str from name` on `map_shader_builtin`, inline `prog.mods[mi].ast` indexing, owned `.clone()` for Vec-derived string views).

## Verification Commands & Results

```sh
export PATH="/opt/homebrew/opt/llvm@23/bin:/opt/homebrew/opt/lld@23/bin:$PATH"
export SLIME="<shared-seed>/slime"
export SLIMEC_CC="/opt/homebrew/opt/llvm@23/bin/clang"
export SLIME_GPU_METAL="<shared-seed>/slime_gpu_metal"
export Z03_WORK=".z03_stage_verify"
bash compiler/tests/stage_bootstrap.sh
Z03_SLIMEC=".z03_stage_verify/s2/slimec" Z03_SLIMEC_S3=".z03_stage_verify/s3/slimec" \
  python3 -B compiler/tests/helium3_z03_wasm_gpu.py -v
Z03_SLIMEC=".z03_stage_verify/s2/slimec" Z03_SLIMEC_S3=".z03_stage_verify/s3/slimec" \
  python3 -B compiler/tests/helium_wasm.py -v
Z03_SLIMEC=".z03_stage_verify/s2/slimec" Z03_SLIMEC_S3=".z03_stage_verify/s3/slimec" \
  python3 -B compiler/tests/helium2_z03_llvm_gpu.py -v
python3 -B compiler/tests/test_rev_alpha_blind_z03_backends.py \
  .z03_stage_verify/s2/slimec "$SLIME"
```

### Bootstrap & A41 Determinism (`stage_bootstrap.sh`)
- `stage1_bytes=4,936,392` (`rust_build_sec=43.435`)
- `stage2_bytes == stage3_bytes`: `2,469,656` (`stage1_to_stage2_sec=23.606`, `stage2_to_stage3_sec=22.045`)
- `stage2.c == stage3.c`: `7,134,820` bytes, SHA-256 `5a4fd7a31cfe0159ac1210e18695b1f12a32f622fa7963b140fb92c4fecd43a6`
- `stage2 == stage3`: `2,469,656` bytes, SHA-256 `6d62a2f268efbcc3f51e1b4ce8dfef66e4f573dec0a764433e301c6cbb694183`
- `stage2_self_check`: `{"modules":26,"diags":[]}`
- Negative controls: `20/20 PASS`
- Differential execution: `7/7 PASS`
- Generated differential corpus: `25/25 PASS` (`traps=3`)

### New Suite (`helium3_z03_wasm_gpu.py` — `7/7 OK`, `8.924s`)
- `test_01_wasm_clock_api`: **PASS** — pure module keeps 2 imports; `Clock` module imports `slime.now_ms` (3 imports); deterministic `stage2 == stage3` Wasm SHA-256; exact outputs for `now_ms`, `now_ns`, `unix_ms`, `monotonic_ns`, `delta_secs` (`0`, `0.00025`), `deadline_after_ns` (`21000000`), `is_expired` (`false`, `true`), `sleep_until_ns` (`26500000`), `sleep_ms(0u64)`, `poll_ready_timers` (`0`); real `slime_host.mjs` `performance.now()` run with `Clock.sleep_ms(2u64)` verified monotonic elapsed `>= 1ms`.
- `test_02_wasm_rich_types_math_closures`: **PASS** — `stage2 == stage3` Wasm SHA-256; exact byte-for-byte stdout parity vs Rust `slime run` (`String`, `Vec<T>` growth past 8, structs, enums, tuples, slices, `mut` params, `apply(dbl, 21i32)` via `call_indirect`, `vec2`/`dot`/`len`, `round_i32`, `sin`/`cos`, `saturating_add`, `wrapping_sub`, `checked_div`, `NaN`/`Inf`/`-Inf`); capturing closure fails closed; `Vec` OOB traps with `CODE=3`.
- `test_03_wasm_examples_audit`: **PASS** — compiled, validated in Node `v26.15.1`, and executed exported functions live for:
  - `examples/01_hello_math.slime` (`clamp_gain`, `hash_mix`, `accumulate_clamped`, `safe_div` Ok & Err)
  - `examples/03_audio_synth.slime` (valid Wasm `5,863 B`, exports `apply_cmd`, `step_voice`, `render_block`, `peak_abs`, `sample_to_pcm16_clamped`)
  - `examples/05_web_physics_lib.slime` (valid Wasm `6,438 B`, live `validate_body` + `integrate_body`)
  - `examples/06_indexed_mesh.slime` (valid Wasm `3,976 B`, live `surface` + `transform` via `mut` slice slots)
  - `examples/07_cpu_gpu.slime` (valid Wasm `2,367 B`, live `advance` matching `(0.5, 0.5), (2.0, -2.0)`)
  - Honest fail-closed checks on `examples/v007_single_file_server.slime` (`Net`), `examples/02_particle_arena.slime` (`table<Particle>`), and `examples/04_landing_flight.slime` (`Tape<Controls>`).
- `test_04_gpu_emit_ext_4targets_and_dispatch`: **PASS** — `.wgsl`, `.msl`, `.hlsl`, `.comp.glsl`, `.shaders.json`, `.dispatch.json` emitted cleanly; multi-width `normalize` emits `slime_normalize2`/`slime_normalize3` without duplicate overload; single-width `normalize` emits `slime_normalize` without dead `2/3/4` helpers; `xcrun -sdk macosx metal -c` passes with `static_assert` proofs for `Item` (`sizeof=16, alignof=16`), `_sl_std140_UInner` (`48, 16`), and `_sl_std140_UOuter` (`64, 16`); `dispatch.json` matches `slime_gpu_rt_v1`.
- `test_05_gpu_live_metal_math_and_struct_arrays`: **PASS** — live Apple M5 Max Metal 4 RPC: `struct_arr=3/3+61tail`, `math_intrinsics=6/6+58tail` (`sqrt`, `sin`, `cos`, `fma`, `min`, `max`, `abs`, `clamp`, `floor`, `ceil`, `round`, `exp`, `log`, `pow`).
- `test_05b_gpu_live_metal_atomics_and_barrier`: **PASS** — live Apple M5 Max Metal 4 RPC with `@storage(read) vals: [u32]`, `@storage(read_write) stats: [u32]`, `atomicAdd`, `atomicMin`, `atomicMax`, `atomicExchange`, and `workgroup_barrier()`: `sum=6496 min=7 max=196 ex=6496+60tail`; WGSL/HLSL/GLSL tokens verified.
- `test_06_gpu_fail_closed_negatives`: **PASS** — 7/7 fail-closed with zero partial `.hlsl`/`.comp.glsl` emitted.

### Regression Suites
- `helium_wasm.py`: **3/3 OK** (`7.687s`)
- `helium2_z03_llvm_gpu.py`: **6/6 OK** (`50.161s`) — incl. `[llvm-corpus] 20/20 5-way matched (traps=6)`, `[metal-live] device=Apple M5 Max particle=67/67+61tail dispatch=5/5+59tail div_rn+round=7/7+57tail media_bt601=2/2+62tail norm2=3/3+61tail std140_u+outer=EXACT`, and `17/17` fail-closed GPU negatives.
- `test_rev_alpha_blind_z03_backends.py`: **ALL PASS** (`17s`).

## Size & Timing Note
- Exact `1ced6694` baseline `slimec` was not separately built on this branch (seed `slime` was reused without Cargo rebuild). Earlier `helium2-z03-backends` `stage2` (24 modules, `64783de0`) was `1,912,424 B`; this branch's `stage2` (26 modules, including `db`/`lsp` from `1ced6694` plus our Wasm + GPU extensions) is `2,469,656 B` (`stage1_to_stage2_sec=23.606`, `stage2_to_stage3_sec=22.045`).

## Honest Open Items & Host Tool Gaps
- **Baseline Rust Wasm comparison on `examples/v007_single_file_server.slime` and `Clock`:** Rust `slime build --target wasm` (at `1ced6694`) emits a 101-byte `unreachable` stub (`imports: []`, exports `memory`, `__slime_trap_code`, `main`) for both `Clock`-only programs and `v007_single_file_server.slime` because `crates/slime-llvm/src/calls/cap_symbols.rs` omits `slime_cap_*` on `Target::Wasm32`. Self-hosted `backend_wasm.slime` implements real `Clock.*` via `slime.now_ms()`, and fails closed on `Net` because standard Wasm32 / `slime_host.mjs` exposes no TCP socket capability.
- **Examples not Wasm-executable on `1ced6694`:** `examples/02_particle_arena.slime` (`table<Particle>`), `examples/04_landing_flight.slime` (`Tape<Controls>`, also rejected by Rust `slime` with `E0611`), and `examples/v007_single_file_server.slime` (`Net`).
- **Missing external shader validators on macOS host:** `glslangValidator`, `spirv-val`, `naga`, and `dxc` are not installed on this machine, so HLSL SM 6.0, GLSL 450, and WGSL were structurally verified (balanced delimiters, bindings, registers, layout/barrier/atomic tokens), while MSL was compiled with `xcrun -sdk macosx metal -c` and executed live on Apple M5 Max Metal 4. External HLSL/GLSL/SPIR-V/WGSL compilation remains open for CI/Linux with those tools.
- **Block-local `@shared` parser seam (`#590`/`#591`/`#600`):** On `1ced6694`, `parser.slime` rejects block-local `@shared let mut buf: [u32; 64] = ...` with `E0101`; `@z03-parity-cli` owns `parser.slime`/`check.slime`/`mir.slime`/`main.slime`. Live Metal 4 execution of `@shared` end-to-end through `slimec` + wiring `main.slime`'s `emit-shaders`/`run-gpu` to `emit_gpu_shaders_ext` wait on merging Track A + Track B on `v0.1.0/fix/helium-v3-staging`.
- **Wasm `Clock.sleep_ms` / `sleep_until_ns`:** implemented as spin loops over `slime.now_ms()` because `slime_host.mjs` exposes no blocking sleep import.
- **Wasm capturing closures:** fail closed with an explicit error (non-capturing closures and function-value arguments work via `call_indirect`).
- **Cross-OS & CI:** verified on macOS arm64 (Apple M5 Max); Linux x86-64 / Windows verification remains open.
