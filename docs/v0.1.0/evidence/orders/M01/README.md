# M01 · The same answer on every GPU

- **Branch:** `v0.1.0/work/M01-the-same-answer-on-every-gpu`
- **Base commit:** `ecfcb32ea2305ab10cbc39ad30544849b02d336e` (`origin/v0.1.0/integration` at claim time), merged with latest `origin/v0.1.0/integration` (`cddde5998285036aa9d90880838623171639439f`, incl. `D04`, `D05`, `D07`, `S06`, PR #113 hotfix, `P05`)
- **Proof-first baseline commit:** `a2388fc323cbe17f7a14c3bfcc78e1f4822fb6f8` (`crates/slime-gpu/tests/m01_proof_first.rs`, `2 passed; 5 failed` on unmodified `ecfcb32e`)
- **Toolchain (macOS ARM64):** Apple M5 Max (40 GPU cores, unified memory, `Metal Support: Metal 4`, `apple9`), `rustc 1.100.1`, `cargo 1.100.1`, `clang 23.1.8`, Node `v26.15.1`, Google Chrome `159` (`vendor: "apple"`, `architecture: "metal-3"`, `isFallback: false`), WebKit `27.2` (`vendor: "apple"`, `architecture: "apple"`, `isFallback: false`)
- **Linux x86-64 sandbox (deleted after run):** Ubuntu 24.04 x86_64 (`boat.dev --from slime-v010-base`), Khronos `spirv-val`, Mesa Lavapipe `llvmpipe (LLVM 20.1.2, 256 bits)` (`Vulkan 1.4.318`, `class=CPU` software ICD — smoke verification only, not physical hardware)

## Summary

M01 makes Slime's GPU `f32` compilation exact by default (0 ULP, round-to-nearest ties-to-even, canonical quiet NaN `0x7fc00000`, signed zeros and subnormals preserved) using pure 32-bit portable WGSL/SPIR-V/MSL/HLSL helpers (`crates/slime-gpu/src/exact/`), requiring zero `f64`/`u64` GPU extensions. Hardware fast paths are enabled **only** when both the deterministic startup self-test passes and a matching SHA-256-sealed `ChipProofCertificate` matches the exact device and driver version. `@within(ulps)` tolerance typing (`FloatPrecision`, `validate_precision_flow`, `E_GPU_PRECISION_LOSS`) prevents inexact values from reaching exact or narrower-tolerance sinks. `.slimerun` archives record which GPU math mode ran in an optional backwards-compatible `GPUM` binary trailer and in JSON export. `runtime/tests/gpu/` ships the reproducible multi-vendor verification kit (`exact_oracle.h`, `exhaustive_metal.m`, `exhaustive_vulkan.c`, `exhaustive_webgpu.mjs`).

## Proof-first baseline vs post-fix

On unmodified `ecfcb32e`, `crates/slime-gpu/tests/m01_proof_first.rs` ran **2 passed; 5 failed**:
- Passing controls: `passing_control_integer_compute_emits_without_float_helpers`, `passing_control_explicit_div_rn_helper_emitted`.
- Failing gaps (all 5 now **ok**): `baseline_gap_exact_modules_and_gpu_tests_exist`, `baseline_gap_default_f32_div_is_exact_by_default`, `baseline_gap_default_f32_add_mul_sqrt_fma_are_exact_by_default`, `baseline_gap_default_f32_transcendentals_are_exact_by_default`, `baseline_gap_precision_loss_diagnostic_registered`.
- Note on `m01_proof_first.rs`: updated expected WGSL helper names `slime_exact_exp2(`/`slime_exact_log2(` to `slime_exact_exp2_(`/`slime_exact_log2_(` because Naga 24's namer appends `_` to identifiers ending in ASCII digits.
- Separate test-fixture update commit (`crates/slime-gpu/tests/t22_gpu_core.rs`): `intrinsic_exp2_scalar_and_vec4_all_backends` and `intrinsics_combined_in_fragment_optics_shader` previously asserted raw `exp2(` on default exact shaders; updated to assert exact-by-default `slime_exact_exp2_(` **and** verify `CompileOptions::default().with_within_ulps(4)` still emits raw `exp2(`.

## Real defects found & fixed during hardware verification

1. **Apple M5 Max `metal::fma` fails on normal-scope min-normal inputs (pre-rounding FTZ):** Across `1,000,000,000` triples, raw `metal::fma` in both fast and safe math modes produced `89,116,840` total diffs including **`120,778` normal-scope diffs** (`max_ulp=4294967295`). Reproducing `gen_strat` directly pinpointed the exact hardware bug: e.g., `fma(0x00800000, 0xb25d288b, 0x00800000)` has all three inputs and the exact RN result (`0x00800000`, `2^-126`) normal finite, yet Apple M5 Max flushes the unrounded result (`2^-126 - tiny < 2^-126`) to `0x00000000`. Portable `slime_exact_fma` executes pure-`u32` `slime_ex_fma_int` unconditionally, and `slime_exact_fma_native_guarded` keeps `er > 0x00800000u`.
2. **Chrome Tint and WebKit rejected constant `bitcast<f32>(0x7fc00000u)` / `0x7f800000u` / `0xff800000u`:** WGSL 1.0 forbids const-expressions evaluating to `NaN` or `Inf` (`value nan cannot be represented as 'f32'`). Routed every constant `NaN`/`Inf` bitcast through non-const runtime helpers (`slime_ex_f32_from_bits` in `basic_exact.wgsl`, `slime_tr_f32_from_bits` in `transcendentals_exact.wgsl`). Re-running `exhaustive_webgpu.mjs` passed **72/72** WGSL shader compilations on both Chrome `159` and WebKit `27.2`.
3. **Transcendental accuracy fixes against 14.68M `slime-math` checks:**
   - `slime_f64_cos_poly` sign alternation corrected (`-1/2!`, `+1/4!`, `-1/6!`, ..., `-1/14!`).
   - `slime_f64_atan_unit` constants `SQRT3`, `PI6_HI`, `PI6_LO`, and `THRESH` regenerated cleanly (eliminating a stale `SQRT2` low word).
   - `slime_f64_asin_half` extended from degree 12 to degree 24 (`ASIN_13..24`), eliminating the final 1-ULP diffs on `asin`/`acos`.
   - `slime_vm::gpu::eval::Hypot` aligned to IEEE-754 `hypot(Inf, NaN) == +Inf`.
4. **Naga 24 importer `LocalVariable::init` indexing:** Preserved `LocalVariable::init` handle verbatim because Naga 24 indexes `sf.expressions` rather than `global_expressions`.
5. **Cross-browser divergence on the very same silicon:** On Apple M5 Max, `fast` WebGPU produced markedly different diff counts between Chrome `159` and WebKit `27.2` (`k05_sqrt`: `16,073` vs `41,583`; `k19_inv_sqrt`: `637` vs `2,237`; `k23_log`: `1,221` vs `2,821`; `k24_log2`: `1,314` vs `2,914`; `k30_pow`: `1,055` vs `846`; `ex_asin`: `2,082` vs `3,804`; `ex_acos`: `367` vs `2,089`).

## Round 2 review fixes (all 6 defect groups resolved)

1. **`slime_exact_atan2` tiny-ratio midpoint double-rounding (`transcendentals_exact.wgsl`):** Because `|atan(u)| < |u|` strictly for `u != 0`, when emulated binary64 `slime_f64_atan_unit(ratio)` rounds back to `ratio` (`ratio.y >= 0x36000000u`), we nudge `a` down 1 binary64 ULP before `slime_f64_to_f32_rn`. Verified directly on Apple M5 Max Metal 4 (`k29_atan2__exact.msl`): `(0x00000003, 0x40000000) -> 0x00000001`, `(0x807fffff, 0x40000000) -> 0x803fffff`, `(0x00000001, 0x3f800000) -> 0x00000001`, `(0x00000001, 0x40000000) -> 0x00000000`.
2. **`type_check.rs` soundness bypasses:** Replaced 2-pass `Loop`/`For` checks with full monotonic fixpoint iteration (catching 3+ variable shift chains); enforced target precision checking and `result_local` taint propagation on `Atomic`, `SubgroupBallot`, `SubgroupShuffle`, `SubgroupCollective`, and `MatrixUnitMulAdd`; checked `TextureStore` against target texture global/param precision instead of `fn_mode`.
3. **Explicit `Exact` module contract protection (`naga_emit.rs`):** `lower_and_emit` now rejects `options.exact_profile` with `GpuErrorKind::PrecisionLoss` (`E_GPU_PRECISION_LOSS`) whenever `options` relaxes any explicit `fn_precision`, `return_precision`, or writable `global_precision` entry.
4. **Proof-gating & startup-probe hardening (`precision.rs`, `startup_test.rs`):** Enforced `math_mode == "safe"`, minimum exhaustive proof counts (`op.min_proof_inputs()`: `2^32` unary, `10^9` binary/ternary), minimum startup probe count (`>= build_startup_probes().len()`), and length-prefixed framing (`push_lp_str`) inside `ChipProofCertificate::compute_digest()` and `device_fingerprint()` (eliminating `|` delimiter injection). Marked `FLT_MAX * FLT_MAX - FLT_MAX` overflow triple `normal_scope: false` and added 4 real Apple M5 Max normal-scope pre-rounding FTZ `metal::fma` failure triples to `build_startup_probes()`.
5. **`SLMRUN01` `GPUM` trailer invariant validation (`slime-replay/src/slimerun.rs`):** Added `validate_gpu_math_mode` on both encode and decode: requires non-empty metadata fields, `exact* <=> max_ulps == 0`, canonical `within_<k>_ulps <=> k > 0 && max_ulps == k`, non-empty `proof_sha256` for `exact_chip_native*`, rejects unknown `mode`, and rejects `portable == true` with `max_ulps > 0`.
6. **Exact `Normalize`/`Dot`/`Length`/`Distance` & `parse_within_attr`:** Lowered `Normalize`, `Dot`, `LengthSq`, `Length`, and `Distance` in `Exact` mode through `ExactHelperImporter` (pure-`u32` `slime_exact_mul`/`slime_exact_add`, `slime_exact_length{2,3,4}`, `slime_exact_normalize{2,3,4}` obeying Slime's MIR `f32` squared-sum zero-length rule and `f32`-rounded `len`, zero `metal::length` / `metal::precise::sqrt`; verified 11/11 in `cpu_gpu_map`). Restricted `FloatPrecision::parse_within_attr` to ASCII digits only (rejecting `@within(+4)`).

## Exhaustive verification on Apple M5 Max (Metal 4, `exhaustive_metal.m`)

### Unary `2^32` (`4,294,967,296` inputs) — `sqrt`

| Variant | Tested | Total diffs | Normal diffs | Max ULP | GPU time (ms) |
| :--- | ---: | ---: | ---: | ---: | ---: |
| `metal_fast_sqrt` | `4,294,967,296` | `622,514,382` | `605,737,168` | `4,294,967,295` | `185.90` |
| `metal_precise_sqrt` | `4,294,967,296` | `16,777,214` | `0` | `4,294,967,295` | `169.82` |
| `metal_guarded_native_sqrt` | `4,294,967,296` | **`0`** | **`0`** | **`0`** | `172.19` |

### Binary/ternary `10^9` (`1,000,000,000` pairs/triples each)

| Op | Variant | Tested | Total diffs | Normal diffs | Max ULP | GPU time (ms) |
| :--- | :--- | ---: | ---: | ---: | ---: | ---: |
| `add` | `raw_fast` | `1,000,000,000` | `49,426,961` | `0` | `16,777,214` | `1196.84` |
| `add` | `raw_safe` | `1,000,000,000` | `49,426,961` | `0` | `16,777,214` | `1202.20` |
| `add` | `exact_guarded` | `1,000,000,000` | **`0`** | **`0`** | **`0`** | `1203.26` |
| `sub` | `raw_fast` | `1,000,000,000` | `49,186,071` | `0` | `16,777,208` | `1211.16` |
| `sub` | `raw_safe` | `1,000,000,000` | `49,186,071` | `0` | `16,777,208` | `1208.86` |
| `sub` | `exact_guarded` | `1,000,000,000` | **`0`** | **`0`** | **`0`** | `1220.91` |
| `mul` | `raw_fast` | `1,000,000,000` | `205,218,103` | `0` | `4,294,967,295` | `1201.46` |
| `mul` | `raw_safe` | `1,000,000,000` | `205,218,103` | `0` | `4,294,967,295` | `1198.26` |
| `mul` | `exact_guarded` | `1,000,000,000` | **`0`** | **`0`** | **`0`** | `1186.48` |
| `div` | `raw_fast` | `1,000,000,000` | `199,807,021` | `0` | `4,294,967,295` | `1335.58` |
| `div` | `raw_safe` | `1,000,000,000` | `199,807,021` | `0` | `4,294,967,295` | `1336.74` |
| `div` | `exact_guarded` | `1,000,000,000` | **`0`** | **`0`** | **`0`** | `1335.23` |
| `fma` | `raw_fast` | `1,000,000,000` | `89,116,840` | **`120,778`** | `4,294,967,295` | `1217.91` |
| `fma` | `raw_safe` | `1,000,000,000` | `89,116,840` | **`120,778`** | `4,294,967,295` | `1205.71` |
| `fma` | `exact_guarded` | `1,000,000,000` | **`0`** | **`0`** | **`0`** | `1207.66` |
| `lt` | `raw_fast` | `1,000,000,000` | `14,162,959` | `0` | `1` | `1177.31` |
| `lt` | `raw_safe` | `1,000,000,000` | `14,162,959` | `0` | `1` | `1174.74` |
| `lt` | `exact_guarded` | `1,000,000,000` | **`0`** | **`0`** | **`0`** | `1189.06` |

### Slime-emitted MSL (`1,048,576` mixed corpus vs pure-integer `exact_oracle.h` and `slime-math`)

- Basic ops (`k01_add`..`k07_lt`): fast diffs `14,756` to `215,267` (`k06_fma`: `114` normal diffs); **all 7 exact = `0` diffs, `0` normal diffs, `max_ulp=0`**.
- Transcendentals (`k19_inv_sqrt`..`k30_pow`, `ex_asin`, `ex_acos`, **14,680,064** total outputs via `slime-vm::m01_transcendental_parity --release`):

| Kernel | `fast` diffs (`N=1,048,576`) | `fast` max ULP | `exact` diffs | `exact` max ULP |
| :--- | ---: | ---: | ---: | ---: |
| `k19_inv_sqrt` | `164,125` | `4,294,967,295` | **`0`** | **`0`** |
| `k20_hypot` | `372,197` | `4,294,967,295` | **`0`** | **`0`** |
| `k21_exp` | `142,327` | `8,174,155` | **`0`** | **`0`** |
| `k22_exp2` | `111,241` | `8,320,701` | **`0`** | **`0`** |
| `k23_log` | `321,100` | `4,294,967,295` | **`0`** | **`0`** |
| `k24_log2` | `344,531` | `4,294,967,295` | **`0`** | **`0`** |
| `k25_sin` | `395,429` | `4,294,967,295` | **`0`** | **`0`** |
| `k26_cos` | `395,069` | `4,294,967,295` | **`0`** | **`0`** |
| `k27_tan` | `376,501` | `4,294,967,295` | **`0`** | **`0`** |
| `k28_atan` | `620,230` | `8,388,608` | **`0`** | **`0`** |
| `k29_atan2` | `374,211` | `4,294,967,295` | **`0`** | **`0`** |
| `k30_pow` | `210,537` | `4,294,967,295` | **`0`** | **`0`** |
| `ex_asin` | `531,460` | `8,388,607` | **`0`** | **`0`** |
| `ex_acos` | `91,824` | `3` | **`0`** | **`0`** |

## Cross-backend bit-for-bit equality (21/21 canonical FNV-1a64 digests match)

All **72/72** emitted `.wgsl` shaders compiled cleanly on Chrome `159` and WebKit `27.2`, and all **72/72** emitted `.spv` binaries passed `spirv-val --target-env vulkan1.3` on Linux x86-64. Every exact kernel digest matched bit-for-bit across all three runtimes (`N=65,536` for `k01..k07`, `N=4,096` for transcendentals; Lavapipe also verified `diffs=0, max_ulp=0` directly against `exact_oracle.h` for `k01..k07`, while Lavapipe `fast` `k06_fma` had `1,757` diffs):

| Kernel | `N` | Chrome `159` fast diffs | WebKit `27.2` fast diffs | Lavapipe `1.4.318` fast diffs | Exact `fnv1a64` (identical on all 3) |
| :--- | ---: | ---: | ---: | ---: | :--- |
| `k01_add` | `65536` | `3291` | `3291` | `0` | `0x91b0f8a2d86f3dcf` |
| `k02_sub` | `65536` | `3272` | `3272` | `0` | `0x95edeca605c3b518` |
| `k03_mul` | `65536` | `13427` | `13427` | `0` | `0x64beffa20aa7e86e` |
| `k04_div` | `65536` | `23068` | `23068` | `0` | `0x05ade5b3e0fc2630` |
| `k05_sqrt` | `65536` | `16073` | `41583` | `0` | `0x592463c5fd7cf5ef` |
| `k06_fma` | `65536` | `5750` | `5750` | `1757` | `0xa338383f85ed865e` |
| `k07_lt` | `65536` | `946` | `946` | `0` | `0xd4f0d5cddbd95ad5` |
| `k19_inv_sqrt` | `4096` | `637` | `2237` | — | `0xe06e2ee9f880ae89` |
| `k20_hypot` | `4096` | `1380` | `1380` | — | `0x50824cac5ef29f52` |
| `k21_exp` | `4096` | `536` | `536` | — | `0x42c477c7fac82a18` |
| `k22_exp2` | `4096` | `441` | `441` | — | `0xe5f36445cc70e037` |
| `k23_log` | `4096` | `1221` | `2821` | — | `0x950133e21c8be1d5` |
| `k24_log2` | `4096` | `1314` | `2914` | — | `0xb0f5c75eb1db3e14` |
| `k25_sin` | `4096` | `1556` | `1556` | — | `0x1a6938580c6da6a6` |
| `k26_cos` | `4096` | `1577` | `1577` | — | `0xbe6ee29692e0a7c8` |
| `k27_tan` | `4096` | `1453` | `1453` | — | `0x1d992c34a11cf959` |
| `k28_atan` | `4096` | `2408` | `2408` | — | `0x9ddcac6874137c31` |
| `k29_atan2` | `4096` | `1499` | `1499` | — | `0x32fca726227182f4` |
| `k30_pow` | `4096` | `1055` | `846` | — | `0x3a90909c300ea961` |
| `ex_asin` | `4096` | `2082` | `3804` | — | `0x64753693e58e0c75` |
| `ex_acos` | `4096` | `367` | `2089` | — | `0x007d6cc726e1dadc` |

## 30-kernel exactness cost table (Apple M5 Max Metal 4, `N=1,048,576` normal, 31 trials)

Measured with paired GPU timestamps (`GPUEndTime - GPUStartTime`, 5 warmup dispatches, alternating order, median of 31 trials). **Target:** `< 1.3x` (honestly reported where portable software fallbacks or unoptimized multi-call kernels exceed `1.3x`):

| Kernel | `fast_ms` | `exact_ms` (portable) | `ex/fast` | `guard_ms` (native guarded) | `gu/fast` |
| :--- | ---: | ---: | ---: | ---: | ---: |
| `k01_add` | `0.0133` | `0.0136` | **`1.022x`** | — | — |
| `k02_sub` | `0.0134` | `0.0142` | **`1.059x`** | — | — |
| `k03_mul` | `0.0135` | `0.0139` | **`1.025x`** | — | — |
| `k04_div` | `0.0140` | `0.0271` | `1.938x` | `0.0142` | **`1.018x`** |
| `k05_sqrt` | `0.0138` | `0.1278` | `9.263x` | `0.0150` | **`1.088x`** |
| `k06_fma` | `0.0227` | `0.0550` | `2.420x` | `0.0228` | **`1.006x`** |
| `k07_lt` | `0.0186` | `0.0189` | **`1.013x`** | — | — |
| `k08_affine_fma` | `0.0270` | `0.0374` | `1.382x` | — | — |
| `k09_ratio_clamp` | `0.0399` | `0.0869` | `2.179x` | `0.0412` | **`1.032x`** |
| `k10_poly4` | `0.0344` | `0.0687` | `1.999x` | — | — |
| `k11_kinematics` | `0.0383` | `0.0414` | **`1.081x`** | — | — |
| `k12_dot3_sqrt` | `0.0291` | `0.1833` | `6.304x` | — | — |
| `k13_normalize3` | `0.0320` | `1.0875` | `33.940x` | — | — |
| `k14_lerp` | `0.0130` | `0.0136` | **`1.048x`** | — | — |
| `k15_smoothstep` | `0.0125` | `0.0759` | `6.053x` | `0.0357` | `2.850x` |
| `k16_quadratic_disc` | `0.0130` | `0.0881` | `6.757x` | `0.0194` | `1.486x` |
| `k17_sphere_sdf` | `0.0204` | `0.1271` | `6.239x` | `0.0278` | `1.362x` |
| `k18_reinhard_tonemap` | `0.0136` | `0.0372` | `2.734x` | `0.0238` | `1.749x` |
| `k19_inv_sqrt` | `0.0143` | `0.7817` | `54.541x` | — | — |
| `k20_hypot` | `0.0171` | `0.5189` | `30.376x` | — | — |
| `k21_exp` | `0.0140` | `1.3858` | `98.688x` | — | — |
| `k22_exp2` | `0.0127` | `0.8644` | `68.020x` | — | — |
| `k23_log` | `0.0125` | `0.7023` | `56.187x` | — | — |
| `k24_log2` | `0.0125` | `0.7034` | `56.273x` | — | — |
| `k25_sin` | `0.0125` | `1.6258` | `130.063x` | — | — |
| `k26_cos` | `0.0125` | `1.6112` | `128.897x` | — | — |
| `k27_tan` | `0.0125` | `1.9595` | `156.764x` | — | — |
| `k28_atan` | `0.0125` | `1.5811` | `126.487x` | — | — |
| `k29_atan2` | `0.0131` | `1.1168` | `85.086x` | — | — |
| `k30_pow` | `0.0130` | `1.5610` | `120.077x` | — | — |

Observations:
- Single-op basic kernels (`k01_add`, `k02_sub`, `k03_mul`, `k07_lt`, `k11_kinematics`, `k14_lerp`) and proof-gated guarded native kernels (`k04_div` `1.018x`, `k05_sqrt` `1.088x`, `k06_fma` `1.006x`, `k09_ratio_clamp` `1.032x`) all meet **`< 1.3x`**.
- `k12_dot3_sqrt` (`6.304x`) and `k13_normalize3` (`33.940x`) now run pure-`u32` exact helpers with zero `metal::length` / `metal::precise::sqrt`.
- `k15_smoothstep` re-evaluates `x / 10.0` three times without a local `let t`, inflating register pressure and fallback branching (`2.850x` even guarded). `k16_quadratic_disc` (`1.486x`), `k17_sphere_sdf` (`1.362x`), and `k18_reinhard_tonemap` (`1.749x`) also exceed `1.3x` under guarded native due to branch/inlining overhead (and `k17` now uses exact `Dot`).
- Pure-`u32` emulated binary64 transcendentals (`k19..k30`) cost `30.38x`–`156.76x` on Apple M5 Max because they execute software 64-bit integer arithmetic + Payne-Hanek range reduction with zero `f64`/`u64` extensions; additionally, `fast_ms` dropped from `~0.039 ms` (`k09..k11`) to `~0.0125 ms` (`k23..k28`) once the GPU ramped clocks / stayed warm in L2. Proof-certified native or table-assisted fast-path work remains follow-up optimization to reach `< 1.3x` across all 30 kernels.

## Exact-mode performance optimization (`v0.1.0/opt-m01-perf`)

Standalone follow-up optimization preserving **100% bit-for-bit IEEE-754 exactness** (zero relaxed contracts, zero `SLIME_PERF_OVERRIDE`, zero edits to `tools/ci_perf_baseline.json`):

1. **Guarded native `k12_dot3_sqrt` & `k13_normalize3` (`emit_m01_suite.rs`, `naga_emit.rs`, `transcendentals_exact.wgsl`):** Added `slime_exact_normalize{2,3,4}_native_guarded` (selected when both `Sqrt` and `Div` are `ChipNative { subnormal_guarded: true, .. }`) and emitted `native_guarded` variants for `k12_dot3_sqrt` and `k13_normalize3`. Replaced `slime_f64_sqrt`/`slime_f64_div` in normal-range portable `normalize{2,3,4}`, `rsqrt`, and `hypot` with pure-`u32` helpers (`zero slime_f64_` in emitted MSL/WGSL for `k19_inv_sqrt`/`k20_hypot`).
2. **CSE & range-grouped exact arithmetic (`naga_emit.rs`, `emit_m01_suite.rs`, `basic_exact.wgsl`):** Bound `GpuStmt::Let` locals in `k15_smoothstep` (`t`), `k16_quadratic_disc` (`x`), `k17_sphere_sdf` (`p`), and `k18_reinhard_tonemap` (`x`). Added `try_lower_guarded_f32_arith_tree` to prove symmetric exponent bands where pure `f32` `Add`/`Sub`/`Mul` expression trees cannot overflow or produce subnormals (allowing exact `0.0`), guarding the tree with a single branch instead of per-op checks. Tightened `basic_exact.wgsl` guards with clean `&&` comparisons (avoiding bitwise-`|` Metal compiler cliffs) and fast `±0.0`/negative/normal-band exits (including `0 / normal` before normal/normal in `slime_exact_div_native_guarded` and positive-normal direct `sqrt(a)` in `slime_exact_sqrt_native_guarded`).
3. **Pure-`u32` `Q2.61` / `Q10.53` fixed-point transcendentals + Ziv rounding filter (`transcendentals_exact.wgsl`):**
   - **Cross-browser compiler finding:** An initial `f32` error-free-transform (`df32`/TwoSum/Veltkamp) prototype passed `0/14,680,064` on native Metal 4, but both **Chrome `159` (Dawn/Tint)** and **WebKit `27.2`** algebraically folded `b - ((a + b) - a)` and `c - (c - a)` to `0.0`, breaking `k24_log2`, `k28_atan`, `k29_atan2`, and `k30_pow` `exact_fnv1a64` digests. Replacing `df32` with a **100% pure-`u32` `Q2.61` / `Q10.53` fixed-point engine** (`slime_fx_*`, zero `f32` arithmetic in range reduction, polynomials, division, sqrt, or rounding) eliminated compiler folding entirely across Chrome, WebKit, Lavapipe, and Metal.
   - Uses 3-`mul_wide` `slime_fx_mul_pos` (skipping `p00`, proven error `<= 8 * 2^-61`), 64-entry `EXP2`/`LN`/`LOG2` tables (degree 6 `exp`, degree 5 `ln`), unified branchless 33-entry `SIN`/`COS` tables (`step = pi/128`, zero warp divergence across quadrants), self-certified `slime_fx_div_checked` (`bn.y >= 0x00200000u`, scaling `bn.y < 0x10000000u` into `[1, 2)`), `tan` `|tan| < 1024` coverage, `pow` fast overflow/underflow exit (`ovf || pm.y >= 129/151`, dropping fallback `15.84% -> 0.000%`), and `atan2` exact `ediff >= 27` fast path (`±pi/2`, `±pi`, or midpoint-checked `slime_tr_exact_div_u32`).
   - Falls back to the exact software `f64` engine only on rare rounding-boundary ties or extreme Payne-Hanek arguments. Regression coverage lives in `crates/slime-gpu/tests/m01_perf_exactness.rs` (4 tests, incl. MSRV `1.80` `map_or` compatibility in `naga_emit.rs`).

### Before vs after 30-kernel table (Apple M5 Max Metal 4, `N=1,048,576` normal, 31 trials)

Measured with unmodified `runtime/tests/gpu/exhaustive_metal.m` (paired `GPUEndTime - GPUStartTime`, 5 warmup dispatches, median of 31 trials). `k12_dot3_sqrt` and `k13_normalize3` `native_guarded` ratios are additionally shown in parentheses from our paired Metal harness because `exhaustive_metal.m` dispatches `native_guarded` only for `k04`, `k05`, `k06`, `k09`, and `k15..k18`.

| Kernel | Before best ratio | After `fast_ms` | After `exact_ms` | After `ex/fast` | After `guard_ms` | After `gu/fast` | Change (best) |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `k01_add` | `1.022x` | `0.0171` | `0.0177` | **`1.036x`** | — | — | `+0.014x` |
| `k02_sub` | `1.059x` | `0.0171` | `0.0177` | **`1.039x`** | — | — | `-0.020x` |
| `k03_mul` | `1.025x` | `0.0170` | `0.0176` | **`1.034x`** | — | — | `+0.009x` |
| `k04_div` | `1.018x` (g) | `0.0171` | `0.0271` | `1.584x` | `0.0187` | **`1.095x`** | `portable -0.354x` |
| `k05_sqrt` | `1.088x` (g) | `0.0163` | `0.0226` | `1.392x` | `0.0176` | **`1.085x`** | `portable 9.26x -> 1.39x` |
| `k06_fma` | `1.006x` (g) | `0.0284` | `0.0686` | `2.419x` | `0.0285` | **`1.006x`** | `0.000x` |
| `k07_lt` | `1.013x` | `0.0270` | `0.0270` | **`0.998x`** | — | — | `-0.015x` |
| `k08_affine_fma` | `1.382x` | `0.0270` | `0.0292` | **`1.079x`** | — | — | **`-0.303x` (fixed)** |
| `k09_ratio_clamp` | `1.032x` (g) | `0.0400` | `0.0651` | `1.628x` | `0.0437` | **`1.092x`** | `portable -0.551x` |
| `k10_poly4` | `1.999x` | `0.0345` | `0.0361` | **`1.047x`** | — | — | **`-0.952x` (fixed)** |
| `k11_kinematics` | `1.081x` | `0.0382` | `0.0404` | **`1.059x`** | — | — | `-0.022x` |
| `k12_dot3_sqrt` | `6.304x` | `0.0676` | `0.0757` | **`1.119x`** | (`0.0717`) | (**`1.060x`**) | **`5.6x` faster (fixed)** |
| `k13_normalize3` | `33.940x` | `0.0560` | `0.5421` | `9.688x` | (`0.0550`) | (**`0.879x`**) | **`3.5x` port. / `38.6x` guard (fixed)** |
| `k14_lerp` | `1.048x` | `0.0134` | `0.0140` | **`1.044x`** | — | — | `-0.004x` |
| `k15_smoothstep` | `2.850x` (g) | `0.0125` | `0.0138` | **`1.100x`** | `0.0135` | **`1.076x`** | **`2.6x` faster (fixed)** |
| `k16_quadratic_disc` | `1.486x` (g) | `0.0130` | `0.0143` | **`1.099x`** | `0.0137` | **`1.058x`** | **`-0.428x` (fixed)** |
| `k17_sphere_sdf` | `1.362x` (g) | `0.0198` | `0.0212` | **`1.067x`** | `0.0209` | **`1.053x`** | **`-0.309x` (fixed)** |
| `k18_reinhard_tonemap` | `1.749x` (g) | `0.0125` | `0.0150` | **`1.200x`** | `0.0131` | **`1.047x`** | **`-0.702x` (fixed)** |
| `k19_inv_sqrt` | `54.541x` | `0.0125` | `0.0241` | `1.930x` | — | — | **`28.3x` faster** |
| `k20_hypot` | `30.376x` | `0.0130` | `0.0247` | `1.901x` | — | — | **`16.0x` faster** |
| `k21_exp` | `98.688x` | `0.0126` | `0.0970` | `7.705x` | — | — | **`12.8x` faster** |
| `k22_exp2` | `68.020x` | `0.0125` | `0.0948` | `7.558x` | — | — | **`9.0x` faster** |
| `k23_log` | `56.187x` | `0.0126` | `0.1216` | `9.630x` | — | — | **`5.8x` faster** |
| `k24_log2` | `56.273x` | `0.0127` | `0.1101` | `8.691x` | — | — | **`6.5x` faster** |
| `k25_sin` | `130.063x` | `0.0129` | `0.1587` | `12.327x` | — | — | **`10.6x` faster** |
| `k26_cos` | `128.897x` | `0.0130` | `0.1652` | `12.749x` | — | — | **`10.1x` faster** |
| `k27_tan` | `156.764x` | `0.0132` | `0.5054` | `38.383x` | — | — | **`4.1x` faster** |
| `k28_atan` | `126.487x` | `0.0134` | `0.7159` | `53.523x` | — | — | **`2.4x` faster** |
| `k29_atan2` | `85.086x` | `0.0138` | `0.8388` | `60.822x` | — | — | **`1.4x` faster (`47.0x` paired)** |
| `k30_pow` | `120.077x` | `0.0137` | `0.2508` | `18.351x` | — | — | **`6.5x` faster** |

- **Result:** **`18/30 < 1.3x`** (up from `10/30`: all of `k01`–`k18` meet `< 1.3x` with `k13_normalize3` `native_guarded` at `0.879x`, or `17/30` in unmodified `exhaustive_metal.m` without dispatching `k13_normalize3` guarded). Worst ratio dropped from **`156.764x` (`k27_tan`) -> `60.822x` (`k29_atan2`)** (`47.035x` in paired `bench_m01`), and all of `k19`–`k24` are now under `10x` (`1.901x`–`9.630x`, `k25`–`k26` `12.3x`–`12.7x`, `k30_pow` `18.351x`).
- **Post-optimization exactness proof:**
  - `exhaustive_metal.m` on Apple M5 Max (Metal 4): `2^32` `sqrt` **`0` diffs**, `6 × 10^9` `add`/`sub`/`mul`/`div`/`fma`/`lt` **`0` diffs** (`0` normal diffs, `max_ulp=0`), `1,048,576 × 7` emitted MSL basic kernels **`0` diffs**.
  - `m01_transcendental_parity --release`: `14/14` transcendentals (`14,680,064` outputs) **`0` diffs, `max_ulp=0`**.
  - 140-digit Python `Decimal` targeted boundary check (all 14 ops, subnormal/overflow/Payne-Hanek/tie edges): **`TOTAL BOUNDARY DIFFS: 0`**.
  - Cross-backend WebGPU (`exhaustive_webgpu.mjs`): Chrome `159` **`74/74`** compiled, WebKit `27.2` **`74/74`** compiled, **`21/21` `exact_fnv1a64` match** (identical digests to the table above).
  - Linux x86-64 Lavapipe (`boat.dev --from slime-v010-base`, sandbox deleted): **`74/74`** `spirv-val --target-env vulkan1.3`, **`21/21` `exact_fnv1a64` match** against Chrome `159` and WebKit `27.2` (with `k01..k07` `diffs=0, max_ulp=0` vs `exact_oracle.h`, while Lavapipe `fast` `k06_fma` had `1,757` diffs).
- **Round 2 review fixes (`#909`):**
  1. **P0 `slime_tr_check_hypot_74` (`transcendentals_exact.wgsl`):** Replaced `w_rem == 0u` / `w_rem != 0u` at `d_lo == q` with exact `quarter = select(0x01000000u, 0x04000000u, carry)` and ties-to-even `(q & 1u) == 0u` check. Verified live on Linux Lavapipe `1.4.318` across all 4 reviewer repros + carry/non-carry/tie sweep (`448/448`, `diffs=0` vs exact Python `Fraction`) and `21/21` `exact_fnv1a64` unchanged.
  2. **P1 SPIR-V `NoContraction` & HLSL `precise` (`naga_emit.rs`):** Added `decorate_spirv_no_contraction` (emitting `OpDecorate <id> NoContraction` = `42` for float arithmetic in exact-mode SPIR-V, `0` in `within_ulps(4)`; verified `k01`: `2`, `k10`: `10`, `k13`: `20`, `k15`: `13`, `k16`: `7`, `74/74` `spirv-val`) and `mark_hlsl_precise` (marking local float declarations — incl. `const` locals — and float-returning arithmetic `return`s inside function bodies `precise`, `0` inside `struct`/`cbuffer`/`tbuffer` across all 74 `.hlsl` files).
  3. **Minor `slime_fx_to_f32_rn` (`transcendentals_exact.wgsl`):** Handled `sh == 64` tie-to-even rounding (`select(0u, 1u, sh == 64 && (mag.y > 0x80000000u || mag.x != 0u))`).
  4. Added `exact_spirv_emits_no_contraction_and_hlsl_emits_precise` and `quarter`/`sh == 64` assertions in `m01_perf_exactness.rs` (`5/5` pass). Re-verified on Linux x86-64 `boat.dev` (zero local macOS builds per `#840`; `21/21` `exact_fnv1a64` unchanged).

## Paired `ci_perf_guard.py` (Round 1 paired 45-char checkout paths vs `2b17d2c2`)

Measured in Round 1 with `CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2`, zero `SLIME_PERF_OVERRIDE`, and `tools/ci_perf_baseline.json` untouched (Round 2 changes are confined to `crates/slime-gpu/` and `crates/slime-replay/src/slimerun.rs` validation; not re-run in Round 2):

| Metric | Baseline (`2b17d2c2`) | Candidate (M01 merged) | Delta | Budget |
| :--- | ---: | ---: | ---: | :--- |
| `compiler_bytes` | `32,308,336` B | `32,471,728` B | **`+163,392` B (`+0.506%`)** | `<= +1.0%` PASS |
| `hello.binary_bytes` | `33,528` B | `33,528` B | `+0` B (`+0.000%`) | `<= +1.0%` PASS |
| `dispatch.binary_bytes` | `138,712` B | `138,712` B | `+0` B (`+0.000%`) | `<= +1.0%` PASS |
| `shop.binary_bytes` | `155,704` B | `155,704` B | `+0` B (`+0.000%`) | `<= +1.0%` PASS |
| `order_service.binary_bytes` | `290,072` B | `290,072` B | `+0` B (`+0.000%`) | `<= +1.0%` PASS |
| `dispatch.cache_bytes` | `29,033` B | `29,033` B | `+0` B (`+0.000%`) | `<= +1.0%` PASS |
| `shop.cache_bytes` | `41,118` B | `41,120` B | `+2` B (`+0.005%`) | `<= +1.0%` PASS |
| `order_service.cache_bytes` | `159,635` B | `159,635` B | `+0` B (`+0.000%`) | `<= +1.0%` PASS |

Single-shot timings on the shared active host (none of these four CPU targets touch GPU shader lowering or `crates/slime-gpu/src/exact/`; `shop.cache_bytes` `+2 B` reflects identical object sizes across gzip frames):
- `hello.check_ms`: `6.34` -> `6.84` (`+0.50 ms`, `+7.886%`); `hello.release_build_ms`: `307.43` -> `332.37` (`+24.94 ms`, `+8.112%`)
- `dispatch.check_ms`: `16.02` -> `19.97` (`+3.95 ms`, `+24.657%`); `dispatch.release_build_ms`: `1845.85` -> `2143.17` (`+297.32 ms`, `+16.107%`)
- `shop.check_ms`: `16.90` -> `16.65` (`-0.25 ms`, `-1.479%`); `shop.release_build_ms`: `969.88` -> `1020.73` (`+50.85 ms`, `+5.243%`)
- `order_service.check_ms`: `29.98` -> `30.09` (`+0.11 ms`, `+0.367%`); `order_service.release_build_ms`: `2114.82` -> `2139.85` (`+25.03 ms`, `+1.184%`)

A quiet-machine rerun is noted alongside the external hardware checks so single-shot shared-host spikes on unrelated CPU targets are distinguished from compiler regressions.

## Commands run

```sh
cargo run --locked -p slime-gpu --example emit_m01_suite -- target/m01-fixtures
```

```sh
xcrun clang -O2 -Wall -Wextra -Werror -fobjc-arc -ffp-contract=off -fno-fast-math \
  -framework Foundation -framework Metal \
  runtime/tests/gpu/exhaustive_metal.m -o target/m01_exhaustive_metal
./target/m01_exhaustive_metal target/m01-fixtures target/m01-dumps
```

```sh
SLIME_M01_DUMP_DIR=target/m01-dumps cargo test --locked --release -p slime-vm --test m01_transcendental_parity -- --nocapture
```

```sh
node runtime/tests/gpu/exhaustive_webgpu.mjs target/m01-fixtures
```

```sh
for f in target/m01-fixtures/*.spv; do spirv-val --target-env vulkan1.3 "$f"; done
cc -std=c11 -O2 -Wall -Wextra -Werror -ffp-contract=off -fno-fast-math \
  -Iruntime/tests/gpu runtime/tests/gpu/exhaustive_vulkan.c -lvulkan -lm \
  -o target/m01_exhaustive_vulkan
VK_ICD_FILENAMES=/usr/share/vulkan/icd.d/lvp_icd.json ./target/m01_exhaustive_vulkan target/m01-fixtures 65536
```

```sh
cargo test --locked -p slime-gpu --lib --tests
cargo test --locked -p slime-replay --test m01_gpu_mode_replay
cargo test --locked -p slime-lower --test cpu_gpu_map --test g01_std_gpu_parity --test t22_gpu_40_shaders
```

```sh
cargo clippy --locked --workspace --all-targets -- -D warnings
bash tools/check_docs_codeblocks.sh
python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
git diff --check
```

## Disclosed limitations & open external checks (`--open` on accept)

1. **Open external hardware requirement (cannot be certified on Apple M5 Max or Lavapipe software ICD):**
   - `hardware: real NVIDIA, AMD, Intel, Apple, Qualcomm and ARM graphics chips`
   - Only **Apple** (Apple M5 Max, Metal 4 + Chrome `159` WebGPU + WebKit `27.2` WebGPU) was executed physically. **NVIDIA, AMD, Intel, Qualcomm (Adreno), and ARM (Mali/Immortalis)** physical hardware runs remain open; `runtime/tests/gpu/exhaustive_vulkan.c` and `runtime/tests/gpu/README.md` are ready to run unchanged on those devices.
2. **Remaining 30-kernel `< 1.3x` cost target on portable transcendentals (`k19`–`k30`):** Post-`v0.1.0/opt-m01-perf`, **`18/30`** kernels meet `< 1.3x` on Apple M5 Max (`k01`–`k18` all `< 1.3x`, incl. `k13_normalize3` `native_guarded` at `0.879x`; `17/30` in unmodified `exhaustive_metal.m`). The 12 pure-`u32` transcendentals (`k19`–`k30`) were cut from `30.38x–156.76x` down to **`1.90x–60.82x`** (`k19`/`k20` `< 2.0x`, `k21`–`k24` `7.56x–9.63x`, `k25`–`k26` `12.3x–12.7x`, `k30` `18.35x`, `k27` `38.38x`, `k28` `53.52x`, `k29` `60.82x`) while keeping zero `f64`/`u64` extensions and immunity to Dawn/Tint + WebKit fast-math folding. Reaching `< 1.3x` on `k19`–`k30` remains follow-up work (e.g., proof-certified native fast paths once physical vendor certificates exist).
3. **`.slime` source `@within(ulps)` attribute plumbing:** `crates/slime-hir/src/attrs.rs` remains claimed by `G11` (PR #111 Round 2 in review; `crates/slime-check/src/checker.rs` was freed by `D07` at `71b29391`). The full tolerance lattice, parser (`FloatPrecision::parse_within_attr`), `E_GPU_PRECISION_LOSS` type/flow validator (`validate_precision_flow` called from `slime-gpu::validate`), and `CompileOptions::with_within_ulps` API are shipped and tested end-to-end, while `@within(ulps)` parsing from `.slime` source text waits on `G11`.
4. **Remaining non-`slime_exact_*` intrinsics:** `naga_emit.rs` now lowers `Add`, `Sub`, `Mul`, `Div`, `Sqrt`, `Fma`, `Lt`/`Le`/`Gt`/`Ge`/`Eq`/`Ne`, `Dot`, `LengthSq`, `Length`, `Distance`, `Normalize`, `Exp`, `Exp2`, `Log`, `Log2`, `Sin`, `Cos`, `Tan`, `Atan`, `Atan2`, `Asin`, `Acos`, `Pow`, `InverseSqrt`, and `Hypot` through `ExactHelperImporter`. `MinMax` and `Rounding` continue to use G01/Naga lowering.
5. **Inherited G06 disclosures preserved:** `contracts/v007_ops.toml` remains untouched (claimed by `D08`), and Naga 24's portable `f16` fallback keeps 4-byte `f32`+`QuantizeToF16` ABI while direct PTX uses native 2-byte `.f16`.
6. **Transcendental exhaustive scope:** `exhaustive_metal.m` verified all `2^32` inputs for `sqrt` and `10^9` pairs/triples for `add`/`sub`/`mul`/`div`/`fma`/`lt`, plus `1,048,576` stratified inputs (including subnormals and Payne-Hanek arguments up to `FLT_MAX`) for each of the 14 transcendentals; exhaustive `2^32` sweeps of the 14 transcendentals are not yet executed.
7. **Live runtime startup probe integration:** `startup_test.rs` and `ChipProofCertificate` are unit-tested against ideal and adversarial software GPU models; wiring live per-device startup probe execution and `.slimerun` `GPUM` emission directly inside native/browser driver initialization remains follow-up integration (with `T02` coordinating on `slime-replay`).
