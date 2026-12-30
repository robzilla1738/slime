# V03 Evidence · SIMD without the pain

## Metadata

- **Order:** `V03` · SIMD without the pain (`docs/v0.1.0/work/V03.md`)
- **Branch:** `v0.1.0/work/V03-simd-without-the-pain`
- **Base (`origin/v0.1.0/integration` at claim):** `71b2939143a18eb6a0b35b9154e2bf08fce352b6`
- **Merged `origin/v0.1.0/integration`:** `cddde5998285036aa9d90880838623171639439f` (includes `D04`, `D05`, `D07`, `S06`, hotfix PR #113 `native/crypto_openssl/`, and `P05`)
- **Implementation commit:** `a84ce1a71c26e55e743359d2b605b46ac81fc892` (22 files changed, `+9,177 / -8`)
- **Hosts / Toolchains:**
  - **macOS ARM64 (physical NEON):** `arm64-apple-darwin` (Apple M5 Max), `rustc 1.100.1`, Homebrew LLVM/Clang `23.1.8`, Node `v26.15.1`
  - **Linux x86-64 (`boat.dev`, `--from slime-v010-base`, physical AVX-512F; sandbox deleted after run):** AMD EPYC `znver5` (8 vCPU, `sse2`, `sse4_2`, `avx`, `avx2`, `fma`, `avx512f`, `avx512dq`, `avx512bw`, `avx512vl`), Ubuntu Clang/LLVM `23.1.8`, `wasm-ld` 23, Node `v24.22.1`, `qemu-aarch64-static 8.2.2`, `qemu-riscv64-static 8.2.2`, `aarch64-linux-gnu-gcc`, `riscv64-linux-gnu-gcc`
- **Build environment:** `CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0`

## Delivered Artifacts (all files `<= 1,500` lines)

| File | Lines | Purpose |
| --- | ---: | --- |
| `crates/slime-syntax/src/forms/lanes/mod.rs` | 397 | `@lanes` attribute parser/validator (`width = 0\|128\|256\|512`, `lanes = 1..=1024`), pure scalar signature checks, and compile-time `validate_shuffle_indices` (`E0216`). Wired via `forms/mod.rs` and `lib.rs`. |
| `crates/slime-llvm/src/facts/target.rs` | 438 | Extended `TargetCpu` (`Sse2`, `Avx2`, `Avx512`, `Neon`, `Sve`, `Rvv`), `scalar_only` feature disables, capability helpers (`supports_sse2`..`supports_wasm_simd128`, `isa_tier_name`), and canonical `riscv64` datalayout / `generic-rv64` CPU. |
| `crates/slime-llvm/src/simd/vec_elem.rs` | 387 | `VecElemTy` (`i8..f64`), arbitrary-lane `SimdTy` (`legal_chunks`), `SimdIsa` (`Scalar=0`, `Sse2=1`, `Avx2=2`, `Avx512F=3`, `Neon=4`, `Sve=5`, `Rvv=6`, `WasmSimd128=7`), and `llvm_target_attr_group`. |
| `crates/slime-llvm/src/simd/vector_ops.rs` | 723 | Arbitrary-lane (`N >= 1`) binary ops (incl. checked overflow/div/rem with trap-before-write), exact IEEE-754 `fmin`/`fmax` (`-0.0 < +0.0`, canonical qNaN), comparisons returning `u64` bitmask + `i8` mask, validated 1-/2-input shuffles, masked select, strict left-to-right ordered reductions and dot product (no implicit FMA). |
| `crates/slime-llvm/src/simd/lanes_plan.rs` | 461 | `LanesOptions`, `LanesPlan`, `LaneLocalTy`, acyclic Kahn CFG planner (`plan_lanes_func`), rvalue validation, and null/alignment/overlap entry guards. |
| `crates/slime-llvm/src/simd/lanes_ifconv.rs` | 1,112 | Mask-driven CFG if-conversion (`if`/`else`, nested `else if`, diamond merges, `SwitchInt`, early `return`), all 34 `CastKind` variants with masked range checks, masked trap suppression in untaken branches, `llvm.minnum`/`llvm.maxnum` exact `FMin`/`FMax`, deferred-to-exit NaN canonicalization (when no bitcast/precision-cast appears), and 4x-unrolled overflow-batched loop (`vec4:`) with ascending-lane cold scalar replay. |
| `crates/slime-llvm/src/simd/scalable.rs` | 831 | Scalable SVE and RVV IR (`<vscale x K x T>`, `<vscale x K x i1>`, `@llvm.vscale.i64`, `@llvm.get.active.lane.mask`, `@llvm.masked.load/store`, predicated `select` branches, masked traps, and `@llvm.vector.reduce.fadd` without `reassoc` -> hardware `fadda` / `vfredosum`). |
| `crates/slime-llvm/src/simd/multiversion.rs` | 422 | Per-function isolated `"target-features"` multi-version bundling, lock-free monotonic atomic function-pointer dispatch, startup init ctor, `{sym}_selected_tier()` / `{sym}_select_with_mask(i64)`, x86-64 `cpuid` + `xgetbv(0)` (SSE2, OSXSAVE, AVX, FMA, F16C, XCR0 YMM/ZMM, AVX2, AVX-512F+DQ+BW+VL), and Linux ARM64/RV64 `getauxval(AT_HWCAP)` probes. |
| `crates/slime-cranelift/src/simd/{mod,lanes}.rs` | 12 / 1,390 | Safe (`#![deny(unsafe_code)]`) 128-bit Cranelift SIMD backend (`F32X4`/`F64X2`/`I32X4`/`I64X2` + scalar tail) with `compile_vec_binop_kernel`, `compile_vec_shuffle_kernel`, and `compile_lanes_kernel` (masked traps, exact `fmin`/`fmax`). Added safe `slime_cranelift::trampoline::call_simd_kernel`. |
| `std/simd.slime` | 643 | Layer 1 `@no_alloc` freestanding module (`Edition::V04`): `Mask<const N: usize>`, `Simd<T, const N: usize>`, `SimdF32<const N: usize>`, `SimdI32<const N: usize>`, `shade_lanes<const N: usize>`, and inline tests. Registered in `crates/slime-stdlib/src/lib.rs` (`source_no_tests` `54 -> 55`). |
| `crates/slime-llvm/tests/v03_simd_matrix.rs` | 1,306 | 7-test cross-ISA verification matrix (arbitrary lanes 1..24 across all 10 types, IEEE `fmin`/`fmax` edge cases, multi-version dispatch + `%xmm`/`%ymm`/`%zmm` disassembly + no-leak check, SVE/RVV `llc -verify-machineinstrs`, QEMU SVE/RVV execution + fallback, Wasm32 SIMD128 Node execution, negative controls). |
| `crates/slime-llvm/examples/v03_bench20.rs` | 950 | Reproducible 20-kernel benchmark oracle (`N=65543`, 15 rounds x 64 iters, clang `-O3 -ffp-contract=off`) comparing scalar, V03 multi-version dispatch, and hand-tuned `<arm_neon.h>` / `<immintrin.h>` AVX-512F baselines (default and `--strict-nan`). |
| `crates/slime-cranelift/tests/v03_cranelift_simd.rs` | 358 | Safe (zero `unsafe`) Cranelift SIMD & `@lanes` bit-exact and masked-trap parity tests. |
| `crates/slime-stdlib/tests/v03_simd_runtime.rs` | 30 | Executes `std/simd.slime` inline tests on both VM `W32` and `W64`. |

## Real Bugs Caught & Fixed During Hardware / Emulator Verification

1. **LLVM 23 AVX-512F silent downgrade (`-fma`):** On AMD EPYC `znver5`, `v03_shade_avx512f` initially emitted `%ymm` because `"-fma"` in `SimdIsa::Avx512F` disabled `avx512f` via LLVM's subtarget dependency graph (`AVX-512F` implies `FMA`/`F16C`). Fixed in `vec_elem.rs` (removed `,-fma`; non-contraction is guaranteed by omitting `contract` flags), added `"prefer-vector-width"="512" "min-legal-vector-width"="512"`, and added `FMA | F16C` gating in `multiversion.rs`. Confirmed real `%zmm` EVEX instructions and zero `%ymm`/`%zmm` leak into `sse2`/`avx2`.
2. **x86-64 scalar ABI (`lfmin_scalar`):** Disabling `-sse2,-sse` on `x86_64` triggered `SSE register return with SSE disabled` when lowering `llvm.minnum.f32`. Fixed by keeping baseline `+sse2` on `x86_64` while disabling AVX/AVX2/AVX-512/SSE4.2/FMA and disabling loop vectorization via metadata.
3. **RISC-V 64 atomics (`__atomic_load_8` / `__atomic_store_4`):** Linking `mv_shade_dispatch` statically for `riscv64-unknown-linux-gnu` failed because `generic-rv64` lacked `+a`. Fixed by emitting `+m,+a,+f,+d,+c,-v` (Scalar) and `+m,+a,+f,+d,+c,+v` (RVV) for lock-free zero-libatomic dispatch.
4. **Unreachable trap block panic:** `has_trap` in `lanes_ifconv.rs` now iterates `plan.topo` (reachable blocks only) instead of `func.blocks`, preventing `trap_names[0]` panics when an unreachable block contains `Trap`/`Assert`.
5. **H10 split ceiling & Clippy:** Split `lanes_plan.rs` (461 lines) from `lanes_ifconv.rs` (1,112 lines) to stay well below 1,500 lines; boxed `Diagnostic` in `crates/slime-syntax/src/forms/lanes/mod.rs` (`result_large_err`); replaced `unwrap()` with `expect(...)` in tests; added `LanesCfg` / `QemuCase<'a>` aliases (`type_complexity`).

## Reproducible Verification Commands & Results

```bash
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0
cargo test --locked -p slime-syntax forms::lanes
cargo test --locked -p slime-llvm --test v03_simd_matrix -- --nocapture
cargo test --locked -p slime-llvm --test g03_native_cpu_suite --test g03_proof_native_cpu --test h10_public_api_surface
cargo test --locked -p slime-cranelift --test v03_cranelift_simd -- --nocapture
cargo test --locked -p slime-stdlib --test source_no_tests --test module_editions --test v03_simd_runtime
cargo run --locked -p slime-llvm --example v03_bench20
cargo run --locked -p slime-llvm --example v03_bench20 -- --strict-nan
cargo clippy --locked --workspace --all-targets -- -D warnings
bash tools/check_docs_codeblocks.sh
python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
git diff --check
```

### ISA Matrix & Emulation Summary

| ISA / Tier | Host / Runner | Status | Verified Details |
| --- | --- | --- | --- |
| Scalar (`tier=0`) | Apple M5 Max + AMD EPYC `znver5` | PASS | Oracle + fallback parity across all tests & 20 kernels |
| SSE2 (`tier=1`) | AMD EPYC `znver5` | PASS | Disassembly contains `%xmm` with zero `%ymm`/`%zmm`; 0 bit diffs vs scalar |
| AVX2 (`tier=2`) | AMD EPYC `znver5` | PASS | Disassembly contains `%ymm` with zero `%zmm`; 0 bit diffs vs scalar |
| AVX-512F (`tier=3`) | AMD EPYC `znver5` (physical) | PASS | `selected_tier=3`; `%zmm` EVEX disassembly; 0 bit diffs; 20/20 `>= 80%` default & `--strict-nan` |
| NEON (`tier=4`) | Apple M5 Max (physical) | PASS | `selected_tier=4`; 0 bit diffs; 20/20 `>= 80%` default |
| SVE (`tier=5`) | `llc -verify-machineinstrs` + `qemu-aarch64-static 8.2.2` | PASS (emulated) | `whilelo`/`ld1w`/`st1w`/`fadda`; `sve-max-vq=2` (256-bit) & `vq=4` (512-bit) `QEMU_OK tier=5`; `cortex-a53` fallback `QEMU_OK tier=4` |
| RVV (`tier=6`) | `llc -verify-machineinstrs` + `qemu-riscv64-static 8.2.2` | PASS (emulated) | `vsetvli`/`vle32.v`/`vse32.v`/`vfredosum`; `vlen=128` & `vlen=256` `QEMU_OK tier=6`; `v=false` fallback `QEMU_OK tier=0` |
| Wasm SIMD128 (`tier=7`) | Node `v26.15.1` (macOS) + Node `v24.22.1` (Linux) | PASS (emulated) | `WASM_SIMD128_OK` bit-exact `shade` |

### Passing & Failing Controls

- **Passing controls:**
  - `slime-syntax forms::lanes`: **1/1** (`parses_shade_lanes_example_and_rejects_invalid_forms`)
  - `slime-llvm --test v03_simd_matrix`: **7/7** on both macOS ARM64 (`0.33s`, QEMU test skips gracefully when cross-compilers absent) and Linux x86-64 `znver5` (`0.36s`, full QEMU SVE+RVV run)
  - `slime-llvm`: `g03_native_cpu_suite` **5/5**, `g03_proof_native_cpu` **5/5**, `h10_public_api_surface` **3/3** (both macOS & Linux)
  - `slime-cranelift --test v03_cranelift_simd`: **2/2** (both macOS & Linux, `0.01s`, zero `unsafe`)
  - `slime-stdlib`: `source_no_tests` **2/2** (`55` std modules), `module_editions` **2/2**, `v03_simd_runtime` **1/1** (VM `W32` & `W64`, both macOS & Linux)
  - `cargo clippy --locked --workspace --all-targets -- -D warnings`: **0 warnings, 0 errors**
  - `bash tools/check_docs_codeblocks.sh`: **OK: 95/95** (`check=11, run=47, compile_fail=37, ignore=0, legacy_spec_fragments=0`)
  - `python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration`: **OK** (177 work orders, 45 gates, 28 inherited tickets, 427 source items traced)
  - `git diff --check`: **clean**; zero absolute home-directory paths in V03 source/tests/evidence
- **Negative / failing controls:**
  - `lanes_negative_rejects_fast_math_and_wrong_trap_code_anchor`: rejects `@fast_math` kernels (`FastMathEnabled`) and anchors `TrapCode::IntegerOverflow == 1`, `TrapCode::DivideByZero == 2`.
  - `parses_shade_lanes_example_and_rejects_invalid_forms`: rejects 11 malformed `@lanes` items plus out-of-bounds shuffle/permute indices (`E0216`).
  - `multiversion_lanes_shade_safe_div_switch_and_guards_execute_bit_exact`: verifies null/unaligned/overlapping guards return `0` without writes, inactive branch traps do not fire, and active lane traps replay in ascending lane order; verifies no `%ymm`/`%zmm` leakage into lower x86-64 tiers.
  - `slime-llvm --test h10_split_layout`: **0/1** — solely on pre-existing untouched `crates/slime-llvm/src/runtime/tables.rs` (1,780 lines > 1,500 limit). No V03 file exceeds 1,500 lines (largest is `native_cpu.rs` at 1,441 untouched; largest new file is `cranelift/src/simd/lanes.rs` at 1,390).

## 20-Kernel Benchmark Results (`N=65543`, `rounds=15`, `iters=64`, 0 bit diffs)

### AMD EPYC `znver5` — AVX-512F (`tier=3`, default: `20/20 bit-exact, 20/20 >= 80%`)

Range: **90.2% – 115.7%** of hand-tuned `<immintrin.h>` AVX-512F (`1.33x – 16.59x` vs scalar).

| Kernel | Scalar (ns) | V03 (ns) | Hand-tuned (ns) | V03 / HT | Speedup vs Scalar |
| --- | ---: | ---: | ---: | ---: | ---: |
| `k01_shade_f32` | 18645.6 | 3316.9 | 3546.8 | 106.9% | 5.62x |
| `k02_axpy_f32` | 12481.4 | 3083.6 | 3281.5 | 106.4% | 4.05x |
| `k03_relu_f32` | 6756.1 | 1933.9 | 1950.2 | 100.8% | 3.49x |
| `k04_leaky_f32` | 20168.8 | 2094.6 | 2247.2 | 107.3% | 9.63x |
| `k05_clamp_f32` | 24198.7 | 2048.5 | 2034.1 | 99.3% | 11.81x |
| `k06_absdiff_f32` | 25665.2 | 2847.1 | 2768.2 | 97.2% | 9.01x |
| `k07_lerp_f32` | 12830.0 | 2628.2 | 2742.0 | 104.3% | 4.88x |
| `k08_smooth_f32` | 34092.5 | 2686.3 | 2535.4 | 94.4% | 12.69x |
| `k09_fmin_f32` | 50042.9 | 3016.1 | 3490.5 | 115.7% | 16.59x |
| `k10_fmax_f32` | 50200.1 | 3043.7 | 3442.4 | 113.1% | 16.49x |
| `k11_sdiv_f32` | 31020.7 | 2617.0 | 2809.0 | 107.3% | 11.85x |
| `k12_fog_f32` | 22554.6 | 2921.9 | 2965.9 | 101.5% | 7.72x |
| `k13_axpy_f64` | 13751.1 | 10333.1 | 10412.6 | 100.8% | 1.33x |
| `k14_abs_f64` | 12308.2 | 5033.7 | 4538.7 | 90.2% | 2.45x |
| `k15_wadd_i32` | 10083.1 | 3233.7 | 2989.8 | 92.5% | 3.12x |
| `k16_relu_i32` | 14351.6 | 1658.7 | 1751.6 | 105.6% | 8.65x |
| `k17_caxpy_i32` | 29573.8 | 4868.0 | 4510.8 | 92.7% | 6.08x |
| `k18_bitmix_u32` | 18460.7 | 2866.3 | 2963.2 | 103.4% | 6.44x |
| `k19_subclamp_i32` | 18252.8 | 3039.4 | 2753.3 | 90.6% | 6.01x |
| `k20_sum_f32` | 15978.1 | 1480.3 | 1480.9 | 100.0% | 10.79x |

### AMD EPYC `znver5` — AVX-512F (`tier=3`, `--strict-nan`: `20/20 bit-exact, 20/20 >= 80%`)

Range: **82.2% – 102.1%** (`2.37x – 15.55x` vs scalar), even though the C hand-tuned baseline omits per-exit qNaN canonicalization on `k01..k14`.

| Kernel | Scalar (ns) | V03 (ns) | Hand-tuned (ns) | V03 / HT | Speedup vs Scalar |
| --- | ---: | ---: | ---: | ---: | ---: |
| `k01_shade_f32` | 36413.0 | 3996.6 | 3742.0 | 93.6% | 9.11x |
| `k02_axpy_f32` | 24169.1 | 3824.7 | 3240.9 | 84.7% | 6.32x |
| `k03_relu_f32` | 24065.1 | 2389.5 | 2061.7 | 86.3% | 10.07x |
| `k04_leaky_f32` | 32280.1 | 2731.1 | 2477.9 | 90.7% | 11.82x |
| `k05_clamp_f32` | 32307.6 | 2734.3 | 2248.4 | 82.2% | 11.82x |
| `k06_absdiff_f32` | 48455.2 | 3983.2 | 3302.8 | 82.9% | 12.16x |
| `k07_lerp_f32` | 28244.2 | 3755.8 | 3305.3 | 88.0% | 7.52x |
| `k08_smooth_f32` | 51957.4 | 3476.5 | 2983.7 | 85.8% | 14.95x |
| `k09_fmin_f32` | 63952.7 | 4240.6 | 4272.5 | 100.8% | 15.08x |
| `k10_fmax_f32` | 64060.3 | 4118.7 | 4206.2 | 102.1% | 15.55x |
| `k11_sdiv_f32` | 37808.1 | 3626.2 | 3127.6 | 86.2% | 10.43x |
| `k12_fog_f32` | 33664.5 | 3699.0 | 3308.9 | 89.5% | 9.10x |
| `k13_axpy_f64` | 24825.5 | 10476.4 | 10464.2 | 99.9% | 2.37x |
| `k14_abs_f64` | 24452.1 | 5366.3 | 5071.4 | 94.5% | 4.56x |
| `k15_wadd_i32` | 12281.0 | 3087.7 | 2878.2 | 93.2% | 3.98x |
| `k16_relu_i32` | 14282.7 | 1734.7 | 1737.2 | 100.1% | 8.23x |
| `k17_caxpy_i32` | 30307.9 | 4622.6 | 4137.8 | 89.5% | 6.56x |
| `k18_bitmix_u32` | 15250.5 | 2858.2 | 2843.3 | 99.5% | 5.34x |
| `k19_subclamp_i32` | 18415.0 | 2875.5 | 2857.5 | 99.4% | 6.40x |
| `k20_sum_f32` | 16166.4 | 1496.2 | 1501.3 | 100.3% | 10.80x |

### Apple M5 Max — NEON (`tier=4`, default: `20/20 bit-exact, 20/20 >= 80%`)

Range: **87.3% – 107.8%** of hand-tuned `<arm_neon.h>` (`1.55x – 7.96x` vs scalar).

| Kernel | Scalar (ns) | V03 (ns) | Hand-tuned (ns) | V03 / HT | Speedup vs Scalar |
| --- | ---: | ---: | ---: | ---: | ---: |
| `k01_shade_f32` | 18187.5 | 5125.0 | 4765.6 | 93.0% | 3.55x |
| `k02_axpy_f32` | 16906.2 | 4734.4 | 4500.0 | 95.0% | 3.57x |
| `k03_relu_f32` | 17234.4 | 4281.2 | 4359.4 | 101.8% | 4.03x |
| `k04_leaky_f32` | 16546.9 | 4375.0 | 4343.8 | 99.3% | 3.78x |
| `k05_clamp_f32` | 33562.5 | 4625.0 | 4531.2 | 98.0% | 7.26x |
| `k06_absdiff_f32` | 19765.6 | 5515.6 | 5218.8 | 94.6% | 3.58x |
| `k07_lerp_f32` | 16437.5 | 6046.9 | 5281.2 | 87.3% | 2.72x |
| `k08_smooth_f32` | 43453.1 | 8859.4 | 9171.9 | 103.5% | 4.90x |
| `k09_fmin_f32` | 48781.2 | 8093.8 | 7578.1 | 93.6% | 6.03x |
| `k10_fmax_f32` | 49734.4 | 6968.8 | 6875.0 | 98.7% | 7.14x |
| `k11_sdiv_f32` | 18000.0 | 4890.6 | 4890.6 | 100.0% | 3.68x |
| `k12_fog_f32` | 23921.9 | 6468.8 | 6500.0 | 100.5% | 3.70x |
| `k13_axpy_f64` | 18109.4 | 11671.9 | 11781.2 | 100.9% | 1.55x |
| `k14_abs_f64` | 18062.5 | 9609.4 | 9656.2 | 100.5% | 1.88x |
| `k15_wadd_i32` | 13171.9 | 4734.4 | 4875.0 | 103.0% | 2.78x |
| `k16_relu_i32` | 12078.1 | 4359.4 | 4375.0 | 100.4% | 2.77x |
| `k17_caxpy_i32` | 30562.5 | 12671.9 | 13656.2 | 107.8% | 2.41x |
| `k18_bitmix_u32` | 23125.0 | 5187.5 | 5140.6 | 99.1% | 4.46x |
| `k19_subclamp_i32` | 24000.0 | 5250.0 | 5328.1 | 101.5% | 4.57x |
| `k20_sum_f32` | 23000.0 | 2890.6 | 2906.2 | 100.5% | 7.96x |

- **Apple M5 Max `--strict-nan` disclosure:** `20/20 bit-exact, 13/20 >= 80%` (range `71.0% – 106.4%`, `1.78x – 8.09x` vs scalar) because V03 appends qNaN canonicalization (`fcmp uno` + `select`) at exit while the NEON hand-tuned C baseline in `v03_bench20.rs` omits qNaN canonicalization on `k01..k14`. Under `znver5` AVX-512F, `--strict-nan` hits **20/20 >= 80%** (`82.2% – 102.1%`).

## Paired Compiler Size & Guard Metrics (`ci_perf_guard.py`, macOS ARM64)

Measured with equal-length 45-character checkout paths (`slime-base-V03` at `cddde599` vs `slime-v100-V03` at `a84ce1a7`), zero `SLIME_PERF_OVERRIDE`, `tools/ci_perf_baseline.json` untouched:

| Metric | Base (`cddde599`) | Head (`a84ce1a7`) | Delta |
| --- | ---: | ---: | ---: |
| `compiler_bytes` | `32,378,832 B` | `32,396,912 B` | **`+18,080 B (+0.056%)`** |
| `hello.binary_bytes` / `cache_bytes` | `33,528 B` / `0 B` | `33,528 B` / `0 B` | `+0 B` / `+0 B` |
| `dispatch.binary_bytes` / `cache_bytes` | `138,712 B` / `29,033 B` | `138,712 B` / `29,033 B` | `+0 B` / `+0 B` |
| `shop.binary_bytes` / `cache_bytes` | `155,704 B` / `41,118 B` | `155,704 B` / `41,118 B` | `+0 B` / `+0 B` |
| `order_service.binary_bytes` / `cache_bytes` | `290,072 B` / `159,635 B` | `290,072 B` / `159,635 B` | `+0 B` / `+0 B` |

Single-shot timing noise (`check_ms` / `release_build_ms`, no hot-path compiler crates modified): `hello` `5.45 -> 4.39 ms` / `248.86 -> 274.39 ms`, `dispatch` `13.24 -> 13.90 ms` / `1814.66 -> 2181.69 ms`, `shop` `13.73 -> 15.49 ms` / `780.10 -> 835.83 ms`, `order_service` `24.45 -> 25.25 ms` / `1656.61 -> 1631.37 ms`.

## Scorecard Notes & Remaining Open Items

- **Applicable scorecard rows:** `A01` (bit-exact correctness vs scalar across all 7 ISAs + Cranelift + VM), `A14` (zero-allocation, lock-free atomic startup dispatch and `@no_alloc` `std/simd.slime`), `A33` (checked `i32` overflow parity in `k17_caxpy_i32` and all checked `@lanes` / vector ops, exact trap-before-write ascending-lane replay).
- **Open hardware check (`plan.json`):** `hardware: chips with AVX-512, SVE and RISC-V vectors for the final check. Emulators cover the rest` — **physical AVX-512F** was executed on AMD EPYC `znver5` (`20/20` bit-exact and `>= 80%` both default and `--strict-nan`); **physical SVE and physical RISC-V vector silicon remain open** (both were executed end-to-end under `qemu-aarch64-static 8.2.2` and `qemu-riscv64-static 8.2.2`).
- **Deferred / non-blocking disclosures:**
  - `crates/slime-hir/src/attrs.rs` (`is_lanes: bool` so raw `.slime` files using `@lanes` emit zero `E0209` warnings) was intentionally left untouched because `G11` holds an active claim on `attrs.rs` (Round 2 in progress).
  - Tracked follow-ups `crates/slime-lower/src/core/types.rs:1006`, `half_float.rs:581`, and `specialize.rs` `visit_intrinsic_func_ids_mut` were not needed by V03 and remain untouched.
  - `crates/slime-llvm/src/runtime/tables.rs` (1,780 lines) pre-exists as the sole failure in `h10_split_layout`.
  - Apple M5 Max `--strict-nan` scores `13/20 >= 80%` (`71.0%–106.4%`) against the non-canonicalizing NEON C baseline (`znver5` hits `20/20 >= 80%`).
  - Windows x86-64 and Linux ARM64 physical hosts were not run.
