# W03 Evidence — Try ten thousand futures at once

Order: `W03` · Branch: `v0.1.0/work/W03-try-ten-thousand-futures-at-once` · Base: `v0.1.0/integration` (`08e436e2`) · Ledger agent: `helium-y03`

## Machine & Tool Versions

- Host: Apple M5 Max (`arch=apple9`), 128 GiB RAM, `macOS 27.3.1 (Build 26C91)`, arm64
- Rust: `rustc 1.100.1` / `cargo 1.100.1`
- Slime CLI: `slime 0.0.10`
- C/Obj-C compiler: `Apple clang version 21.0.0 (clang-2100.5.3.3)` (builds `runtime/slime-rt-gpu/slime_gpu_metal`)
- Note: language-level `forks(start, n) |mut world, i| { ... }` sugar remains **proposed** syntax in `docs/v0.1.0/work/W03.md`; `crates/slime-forks/` and `std/forks.slime` run today with zero new external Cargo dependencies and `#![forbid(unsafe_code)]`.

## Deliverables

1. **`crates/slime-forks/`** (workspace member in `Cargo.toml` + `Cargo.lock`, zero new third-party deps, zero `unsafe`, depends only on `slime-gpu`):
   - `src/effect_guard.rs`: rejects all 7 external host effects (`Fs`, `Net`, `Db`, `Clock`, `Stdio`, `Process`, `OsRng`) with `E_FORK_EFFECT(...)`, preventing repeated external side effects when forking snapshots.
   - `src/grouping.rs`: online reversible bucket permutation (`ForkPermutation::from_keys`, `gather`, `scatter`) implementing E07's path-similarity grouping lesson while preserving original fork indices identically.
   - `src/physics.rs`: exact `std/physics2d.slime` / E07 8-body 2D physics world (`dt=1/60`, `damping=0.995`, `gravity=(gx, -9.8)`, 240 ticks): scalar reference, copy-major SoA `PhysicsColumns` (`57 * count` `f32` words), 4-wide cross-world packed CPU executor with dynamic grouping **and** any-lane skips including bounce bounds (closing E07's bounce-loop gap), multi-core CPU executor (`std::thread::scope`), FMA-mutant negative control (`mul_add`), and Fisher-Yates distinct random pull-out verification (`verify_physics_pullout`).
   - `src/domains.rs`: the three remaining W03 domains with exact integer/fixed-point arithmetic, multi-core execution, Fisher-Yates distinct random pull-out verification, and deterministic `select_best_fork` (tie-break: lowest index):
     - `ShopWorld` (price sweep `[800, 3200]` cents, stockout/revenue/profit)
     - `MatchWorld` (4-player integer-mm arena, input delay & seed variation)
     - `RetryWorld` (exponential backoff, jitter, outage burst, retry amplification)
   - `src/gpu.rs`: real native Metal compute backend via `slime_gpu::NativeGpuDriver` (zero `unsafe`, zero silent CPU fallback). Uses pure-integer `u32`/`u64` IEEE-754 binary32 round-to-nearest-even (`fadd_rn`, `fsub_rn`, `fmul_rn`, `fdiv_rn`, `fsqrt_rn`, plus pure-`u32` `fisnan`/`fkey` comparisons `fgt`/`flt`/`fle`/`fge` and pure-`u32` `0`/`Inf`/`NaN` handling — zero `as_type<float>` escapes), plus `PHYSICS_MSL_FMA_MUTANT` negative control, `u32::try_from(count)` + checked buffer-size arithmetic, and shader compilation even for `count == 0`.
   - `tests/w03_forks.rs`: end-to-end verification across purity guard, columnar round-trip, interleaved odd/even bijection (`0..=17`), FMA mutant divergence (CPU & GPU), grouping efficiency, all 4 domains (`10,000` copies each, `1,000/1,000` distinct pull-outs), real Apple M5 Max Metal GPU (`10,000` & `100,000` worlds), subnormal `inv_mass` end-to-end GPU collision parity, `43×43` IEEE-754 corner-matrix (`16,641` ops, `0` mismatches) executing the exact shipped MSL helper source, and invalid-shader error propagation (both non-empty and empty batches).
2. **`std/forks.slime`**: pure `@no_alloc` Slime standard-library helpers (`ForkSpec`, `ForkSummary`, `fork_purity_ok`, `fork_bucket_key`, `fork_hash_u32`, `fork_select_best`, `fork_shop_profit`) with passing unit tests.

## Exact Reproduction Commands

```sh
export PATH="/opt/homebrew/opt/rustup/bin:/opt/homebrew/opt/llvm/bin:/opt/homebrew/bin:$HOME/.cargo/bin:$PATH"
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2
export CARGO_TARGET_DIR="$PWD/.slime-local/targets/W03"

bash runtime/slime-rt-gpu/build.sh "$CARGO_TARGET_DIR/rt-gpu"
export SLIME_GPU_METAL="$CARGO_TARGET_DIR/rt-gpu/slime_gpu_metal"

slime test std/forks.slime
cargo test --offline --release -p slime-forks -- --nocapture
cargo clippy --offline -p slime-forks --all-targets -- -D warnings
```

## Results & Failing-First Controls

- **`slime test std/forks.slime`**: `1 passed; 0 failed` (purity gate, sortable IEEE-754 float bucket key, tie-breaking/all-negative/empty `fork_select_best`, `fork_shop_profit` incl. zero-stock control).
- **`cargo clippy --offline -p slime-forks --all-targets -- -D warnings`**: exit `0` (0 warnings).
- **Purity guard negative controls**: all 7 external capabilities (`Fs`, `Net`, `Db`, `Clock`, `Stdio`, `Process`, `OsRng`) rejected with `E_FORK_EFFECT(...)`.
- **FMA-mutant failing controls (CPU & Metal GPU)**: `mul_add` / `fma(...)` mutant shaders diverge bit-for-bit from exact scalar reference and fail comparison as expected.
- **Round 2 review fixes (all 3 blocking bugs + 2 non-blocking checks resolved)**:
  - `gpu.rs` `fgt`/`flt`/`fle`/`fge`: replaced native `as_type<float>` comparisons (which flushed subnormal `inv_mass = 0x0000_0001` to zero under stock `MTLMathModeFast`) with pure-`u32` `fisnan`/`fkey` IEEE-754 comparisons (unordered NaN, `-0.0 == +0.0`, exact subnormal ordering). Verified end-to-end subnormal collision (`inv_mass = 0x0000_0001` vs static `0.0`) matches scalar bit-for-bit on Metal GPU.
  - `gpu.rs` `fadd_rn`/`fmul_rn`/`fdiv_rn`/`fsqrt_rn`: eliminated all `as_type<float>` escapes; handled `NaN`, `Inf`, `0.0 * ±Inf`, `±0.0 / ±subnormal`, `±subnormal / ±0.0`, `±subnormal * ±Inf`, `±Inf / ±f32::MAX`, and `fsqrt` negative/NaN inputs in pure `u32`. Verified directly against Rust `f32` via `metal_ieee_helpers_corner_matrix_exact` (`43×43` = `1,849` pairs × `9` ops = **`16,641` ops, `0` mismatches**).
  - `physics.rs` `build_physics_forks(count, true)`: fixed odd-`count` mapping with `let half = count.div_ceil(2); if w % 2 == 0 { w / 2 } else { half + w / 2 }` and asserted exact sorted `gravity_x` bijection for `count` in `0..=17`.
  - `gpu.rs` `run_physics_metal_gpu`: validated `u32::try_from(count)` and called `compile_pipeline` before the `count == 0` early return so invalid shaders fail even for empty batches.
- **Round 3 review fix (`NaN` branch polarity)**: aligned `step_physics_world_scalar` (`physics.rs`) and `PHYSICS_MSL_SOURCE` (`gpu.rs`) with `step_group4` using NaN-safe strict `>`/`<` checks (`inv_sum.is_nan() || inv_sum <= 0.0`, `!(min_dist > 0.0 && dist_sq < min_dist * min_dist)`, `b.inv_mass.is_nan() || b.inv_mass <= 0.0`, and `!fgt`/`!flt`), ensuring bit-identical `NaN` behavior across scalar, packed CPU, parallel CPU, and Metal GPU (regression-tested with `inv_mass = f32::INFINITY` vs static `0.0`).
- **Invalid MSL error propagation**: bad shader fails with `Err(GpuError { kind: ShaderInvalid, ... })` for both non-empty and empty batches — zero silent CPU fallback.
- **Initial Metal fast-math failing observation (before pure-`u32` IEEE-754 RN fix)**: stock `runtime/slime-rt-gpu/slime_gpu_metal.m:288` compiles with `options:nil` (`MTLMathModeFast` default), causing `9,954 / 10,000` worlds (`115,403` fields, first diff `t=10` `py[4]` 1-ULP `3190682562 vs 3190682563`) to diverge even with `#pragma clang fp contract(off)`. Switching `PHYSICS_MSL_SOURCE` to pure-`u32`/`u64` IEEE-754 RN achieved **`0 / 10,000` mismatches (`0 / 560,000` bits)** on the stock unmodified runtime binary!
- **Dynamic path grouping (1,000 physics worlds × 240 ticks)**:
  - `sorted_active_pairs = 137,978`
  - `inter_ungrouped_active_pairs = 217,181`
  - `inter_grouped_active_pairs = 137,978` (exact recovery of optimal lane density in `20–29 us` grouping cost!)
  - `bounce_skipped = 334,259` vectors skipped (closing E07's bounce-loop gap)
  - Multi-core CPU (4 cores) hash == grouped packed CPU hash == scalar hash.
- **All four domains (`10,000` copies each, `1,000` distinct Fisher-Yates random pull-outs each)**:
  - `PhysicsWorld` (240 ticks): **`1,000 / 1,000`** bit-exact match across packed CPU, parallel CPU, and Apple M5 Max Metal GPU.
  - `ShopWorld` (60 ticks): **`1,000 / 1,000`** exact match (`best_shop_price = 1899c`, `best_shop_profit = 1,961,697c`).
  - `MatchWorld` (120 ticks): **`1,000 / 1,000`** exact match (`best_match = 5821`).
  - `RetryWorld` (80 requests): **`1,000 / 1,000`** exact match (`best_retry_base = 230 ms`, `max_retries = 2`, `ok = 80`).

## Real Apple M5 Max Metal (`arch=apple9`) Measurements

Measured against 1-core release Rust scalar (`step_physics_world_scalar`):

| Kernel / Runtime | Worlds | 1-Core Scalar | Packed CPU | 8-Core CPU | GPU Kernel | GPU Wall (upload+run+readback) | Kernel Speedup | Wall Speedup | Bit Mismatches |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Stock `slime_gpu_metal` + pure-`u32` IEEE-754 RN (`PHYSICS_MSL_SOURCE`, post-Round-2) | 10,000 | 107.26 ms | 78.46 ms | 12.18 ms | 48.388 ms | 54.467 ms | **2.22×** | **1.97×** | **0 / 10,000 (0 / 560,000)** |
| Stock `slime_gpu_metal` + pure-`u32` IEEE-754 RN (`PHYSICS_MSL_SOURCE`, post-Round-2) | 100,000 | 1,051.46 ms | — | — | 197.988 ms | 214.543 ms | **5.31×** | **4.90×** | **0 / 100 pull-outs** |
| Target-dir `MTLMathModeSafe` probe + native hardware `f32` (`#pragma clang fp contract(off)`) | 10,000 | 108.96 ms | — | — | 6.604 ms | 11.847 ms | **16.50×** | **9.20×** | **0 / 10,000 (0 / 560,000)** |
| Target-dir `MTLMathModeSafe` probe + native hardware `f32` (`#pragma clang fp contract(off)`) | 100,000 | 1,051.46 ms | — | — | 16.711 ms | 29.669 ms | **62.92×** | **35.44×** | **0 / 100,000 (0 / 5,600,000)** |

## What Is Still Open / Not Yet True

- **Open external hardware (`OWNER-LIST.md` / `plan.json`):** `hardware: a mid range graphics card for the hundred times figure`. Only Apple M5 Max (high-end integrated Metal) was measured; no discrete mid-range GPU (NVIDIA/AMD/Intel) was run.
- **100× speedup target at 10,000 physics worlds:** Not reached on Apple M5 Max (`16.50×` kernel / `9.20×` wall with native `MTLMathModeSafe` hardware `f32`; `2.22×` kernel / `1.97×` wall with stock runtime pure-`u32` IEEE-754 RN; `62.92×` kernel / `35.44×` wall at `100,000` worlds where all GPU cores saturate). A follow-up change outside W03's claimed scope should expose an opt-in `MTLMathModeSafe` compile flag in `runtime/slime-rt-gpu/slime_gpu_metal.m` (keeping strict IEEE-754 rounding without software `u64` emulation).
- **Proposed `forks(...)` compiler syntax:** `forks(start, n) |mut world, i| { ... }` sugar and lowering from arbitrary Slime closures into GPU shaders are not implemented in `slime-syntax`/`slime-lower`/`slime-llvm`; `crates/slime-forks` and `std/forks.slime` provide the library foundation and explicit backends today.
- **Other OSes/backends:** Vulkan/D3D12/WebGPU GPU fork kernels, Linux x86-64 AVX2/AVX-512, and Windows runs were not executed on this macOS arm64 host.
- **Guarded binary size/speed:** Adds standalone crate `crates/slime-forks` and `std/forks.slime`; does not modify `slime-cli` or existing compiler crates/runtimes.

## Addendum — Wave 2C (`v0.1.0/feat/w2c-s05-w03-b05-q04`)

- **Portable WGSL/WebGPU & Vulkan compute plumbing (`crates/slime-forks/src/{gpu,lib}.rs`, `tests/w2c_webgpu_vulkan.rs`):**
  - Added `PHYSICS_WGSL_SOURCE` and `PHYSICS_WGSL_FMA_MUTANT` using pure-`u32` (two-word `vec2<u32>` 64-bit) IEEE-754 binary32 round-to-nearest-even arithmetic (zero `f64`/`u64` extensions, zero fast-math drift), plus `run_physics_webgpu_chrome` (headless Chrome CDP runner over a loopback secure context, validating `getCompilationInfo()` even for empty batches; zero silent CPU fallback).
  - Extracted shared `run_physics_native_gpu` enforcing backend identity and added `run_physics_vulkan_gpu` (validates SPIR-V magic `0x07230203` + length/4-byte alignment + `GpuBackendKind::Vulkan`).
- **Verified (macOS `arm64`, Apple M5 Max, Chrome WebGPU `vendor=apple arch=metal-3`):**
  - `cargo test --locked --offline --release -p slime-forks -- --nocapture`: `w03_forks` **6/6**, `w03_review_spruce_adversarial` **7/7**, `w2c_webgpu_vulkan` **2/2** (**0/1,000** bit mismatches across scalar CPU, Metal GPU, and Chrome WebGPU × 240 ticks; `1,000/1,000` pull-outs; subnormal & `+Inf` collision edge cases exact; `ShaderInvalid` rejected on empty & non-empty batches; WGSL FMA mutant diverges; bad SPIR-V & Metal-as-Vulkan rejected; `webgpu_ok wall_ms=6963.70`).
  - `cargo clippy --locked --offline --no-deps -p slime-forks --all-targets -- -D warnings`: **0w/0e**.
- **Still open:** Live Vulkan driver execution requires a host with Vulkan headers/ICD (`glslangValidator`/`vulkaninfo` absent on this macOS host); discrete mid-range GPU 100× figure and `forks(...)` syntax remain open.

## Wave 2E Addendum — `forks(start, count) |mut world, i| { ... }` Syntax & Lowering

- Parsed contextual `forks(start, count) |mut world, i| { ... }` in `crates/slime-syntax/src/forms/expression/primary.rs` (ordinary `forks(...)` calls without trailing `|...|` stay unchanged) via reserved `BuiltinSym::FnForks` (`__slime_forks`) without modifying `slime-pkg`/`slime-db`/`slime-cli`.
- Type-checked in `crates/slime-check/src/calls/builtins.rs`, enforcing `@copy` snapshots (no cross-fork aliasing), integer counts, exact 2-param `|mut world, i|` bindings (`i: u64`), pure effect-isolated bodies (`active_caps` cleared), and `Vec<R>` return typing (or `Vec<W>` for `Unit` bodies).
- Lowered in `crates/slime-lower/src/calls/direct.rs` to deterministic per-iteration world copies backed by `TableNew` / `TableInsert` with checked non-negative conversion on signed counts.
- Verified with `crates/slime-lower/tests/w03_forks_syntax.rs` across VM and Cranelift JIT (including negative count traps, `Console` rejection, and non-`Copy` rejection).

## Wave 1C Addendum (Opt-in `MATH_MODE`)

Added `MATH_MODE <default|safe|fast>` to `runtime/slime-rt-gpu/slime_gpu_metal.m` and `NativeGpuDriver::set_math_mode` in `crates/slime-gpu/src/native_rt.rs`. `"default"` preserves `options: nil` so default pure-`u32` IEEE-754 RN exactness is completely unchanged; `"safe"` enables `MTLMathModeSafe` + `MTLMathFloatingPointFunctionsPrecise` (macOS 15+, `fastMathEnabled = NO` fallback); unknown modes fail closed with `E_GPU_UNSUPPORTED`.

Verified on live Apple Metal 4:
```sh
cargo test --locked --offline -p slime-gpu --test w1c_native_rt_and_gpu
```
- `w03_metal_math_mode_opt_in_and_default_preserved`: `ok` (safe-mode division kernel bit-exact vs `f32::to_bits()`, invalid mode rejected, default/fast restored).
- Still open: `forks(start, n) |mut world, i| { ... }` compiler syntax/lowering and non-Metal backends in `crates/slime-forks/src/gpu.rs`.
