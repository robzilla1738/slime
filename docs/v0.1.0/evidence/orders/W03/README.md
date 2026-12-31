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
   - `src/gpu.rs`: real native Metal compute backend via `slime_gpu::NativeGpuDriver` (zero `unsafe`, zero silent CPU fallback). Uses pure-integer `u32`/`u64` IEEE-754 binary32 round-to-nearest-even (`fadd_rn`, `fsub_rn`, `fmul_rn`, `fdiv_rn`, `fsqrt_rn`) immune to driver fast-math/FMA/FTZ/approx-sqrt, plus `PHYSICS_MSL_FMA_MUTANT` negative control and checked buffer-size arithmetic.
   - `tests/w03_forks.rs`: end-to-end verification across purity guard, columnar round-trip, FMA mutant divergence (CPU & GPU), grouping efficiency, all 4 domains (`10,000` copies each, `1,000/1,000` distinct pull-outs), real Apple M5 Max Metal GPU (`10,000` & `100,000` worlds), and invalid-shader error propagation.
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
- **Invalid MSL error propagation**: bad shader fails with `Err(GpuError { kind: ShaderInvalid, ... })` — zero silent CPU fallback.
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
| Stock `slime_gpu_metal` + pure-`u32` IEEE-754 RN (`PHYSICS_MSL_SOURCE`) | 10,000 | 108.60 ms | 83.28 ms | 11.26 ms | 44.250 ms | 49.291 ms | **2.45×** | **2.20×** | **0 / 10,000 (0 / 560,000)** |
| Stock `slime_gpu_metal` + pure-`u32` IEEE-754 RN (`PHYSICS_MSL_SOURCE`) | 100,000 | 1,051.46 ms | — | — | 185.555 ms | 200.273 ms | **5.67×** | **5.25×** | **0 / 100 pull-outs** |
| Target-dir `MTLMathModeSafe` probe + native hardware `f32` (`#pragma clang fp contract(off)`) | 10,000 | 108.96 ms | — | — | 6.604 ms | 11.847 ms | **16.50×** | **9.20×** | **0 / 10,000 (0 / 560,000)** |
| Target-dir `MTLMathModeSafe` probe + native hardware `f32` (`#pragma clang fp contract(off)`) | 100,000 | 1,051.46 ms | — | — | 16.711 ms | 29.669 ms | **62.92×** | **35.44×** | **0 / 100,000 (0 / 5,600,000)** |

## What Is Still Open / Not Yet True

- **Open external hardware (`OWNER-LIST.md` / `plan.json`):** `hardware: a mid range graphics card for the hundred times figure`. Only Apple M5 Max (high-end integrated Metal) was measured; no discrete mid-range GPU (NVIDIA/AMD/Intel) was run.
- **100× speedup target at 10,000 physics worlds:** Not reached on Apple M5 Max (`16.50×` kernel / `9.20×` wall with native `MTLMathModeSafe` hardware `f32`; `2.45×` kernel / `2.20×` wall with stock runtime pure-`u32` IEEE-754 RN; `62.92×` kernel / `35.44×` wall at `100,000` worlds where all GPU cores saturate). A follow-up change outside W03's claimed scope should expose an opt-in `MTLMathModeSafe` compile flag in `runtime/slime-rt-gpu/slime_gpu_metal.m` (keeping strict IEEE-754 rounding without software `u64` emulation).
- **Proposed `forks(...)` compiler syntax:** `forks(start, n) |mut world, i| { ... }` sugar and lowering from arbitrary Slime closures into GPU shaders are not implemented in `slime-syntax`/`slime-lower`/`slime-llvm`; `crates/slime-forks` and `std/forks.slime` provide the library foundation and explicit backends today.
- **Other OSes/backends:** Vulkan/D3D12/WebGPU GPU fork kernels, Linux x86-64 AVX2/AVX-512, and Windows runs were not executed on this macOS arm64 host.
- **Guarded binary size/speed:** Adds standalone crate `crates/slime-forks` and `std/forks.slime`; does not modify `slime-cli` or existing compiler crates/runtimes.
