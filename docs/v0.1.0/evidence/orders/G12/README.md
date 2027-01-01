# G12 · Run scientific and tensor workloads

**Status:** submitted for independent review on `v0.1.0/work/G12-run-scientific-and-tensor-workloads` (base `v0.1.0/integration` `bfe09a4c`). [Brief](../../../work/G12.md) · [Scorecard](../../../SCORECARD.md) · [Owner list](../../../OWNER-LIST.md)

## Summary

Implemented a pure Slime (`edition = "2026"`, zero `unsafe`/`trusted` code, zero implicit capabilities) scientific and tensor compute package (`packages/tensor`), its portable host interface (`packages/tensor/host.mjs` + `host.d.mts`), a consumer test suite (`packages/tensor/tests/`), and a multi-backend hardware benchmark and independent verification suite (`bench/v008/compute/tensor/`) comparing strict scalar IEEE-754, ARM64 NEON multi-core SIMD, Apple `Accelerate.framework` (`cblas_sgemm` / `cblas_dgemm` / `vDSP_DFT_zopD`), custom portable Metal 4 compute kernels (`simdgroup_float8x8` in `MTLMathModeSafe`), and Apple `MetalPerformanceShaders.framework` (`MPSMatrixMultiplication`).

Scope is explicitly restricted to `packages/tensor`, `bench/v008/compute/tensor`, and `docs/v0.1.0/evidence/orders/G12` to avoid overlapping `Y09`/`T05` (`crates/slime-gpu` and `packages/slime_lints` untouched; zero `runtime/`, `Cargo.toml`, or `Cargo.lock` edits).

### Deliverables

| Path | Role |
| --- | --- |
| `packages/tensor/slime.toml`, `README.md`, `src/lib.slime` | Zero-capability pure Slime 2026 package manifest and exports. |
| `packages/tensor/src/error.slime` | `TensorErrorKind`, `TensorError`, `PrecisionPolicy` (`ExactBits`, `F32Strict`, `F32Compensated`, `F64Ref`, `WithinAbsRel`), `TensorRoute` (`Auto`, `Scalar`, `Simd`, `GpuMetal`, `VendorAccelerate`, `VendorMps`), `BoundaryMode`, separate `ErrorReport` and `DataMovementReport`, portable overflow-checked arithmetic. |
| `packages/tensor/src/units.slime` | Optional compile-time distinct SI unit types (`Meters`, `Seconds`, `Kilograms`, `MetersPerSec`, `MetersPerSecSq`, `Newtons`, `Joules`, `Radians`) plus runtime checked `Dim` and `UnitF64`. |
| `packages/tensor/src/layout.slime` | Compile-time shape-checked `StaticVec<const N: usize>`, `StaticMat<const R: usize, const C: usize>`, `static_matmul`, and checked dynamic rank `1..=4` `TensorLayout`, `TensorF32`, `TensorF64` with non-negative strides, transpose, slice, stride-0 broadcast, overflow guards, and conservative `may_alias` overlap checks. |
| `packages/tensor/src/ops.slime` | `sum_strict_f32`, `sum_compensated_f32`, `sum_neumaier_f64`, `sum_pairwise_f64`, `dot_f64`, `stats_welford_f64`, overflow-safe `l2_norm_f64`, `cosine_similarity_f64`, `logsumexp_f64`, `softmax_f64`, strided/transposed/sliced `gemm_f64`, `gemm_f32` (obeying `PrecisionPolicy`), `bmm_f32` (incl. broadcast batch stride), `stencil2d_3x3_f64` (`Zero`/`Clamp`/`Reflect`), `conv2d_nchw_f32` (stride/pad/dilation/bias), `fused_affine_silu_f64`, `layernorm_rows_f64`, and `inference_block_f64`. |
| `packages/tensor/src/sparse.slime` | Structurally validated `CsrF32` / `CsrF64` (monotonic `row_ptr`, sorted unique columns `< cols`), `spmv`, `spmm`, and `transpose`. |
| `packages/tensor/src/transform.slime` | `ComplexVec`, angle-reduced Neumaier-compensated `dft_1d_f64` (odd/prime lengths), iterative radix-2 Cooley-Tukey `fft_radix2_f64`, and `fft_any_f64`. |
| `packages/tensor/src/solver.slime` | `solve_tri_lower_f64`, `solve_tri_upper_f64`, `solve_lu_f64` (partial pivoting), `solve_cholesky_f64` (symmetry + SPD checks), and `solve_cg_csr_f64`. |
| `packages/tensor/src/gpu.slime`, `src/gpu_simd.slime` | `@cpu_gpu` pointwise kernels emitting 18 web/GPU artifacts (WGSL, MSL, HLSL, SPIR-V, `gpu.wasm` 8,063 B raw / 5,180 B gzip, `gpu.compute.auto.mjs`) plus a 2-storage-arg kernel emitting native SIMD (`libgpu_simd.o` 1,128 B / 504 B code). |
| `packages/tensor/src/graph.slime`, `host.mjs`, `host.d.mts` | Typed `slime.tensor.graph.v1` descriptor and explicit route policy enforcement (zero silent substitution or fallback; `ExactBits` stays `scalar`; `resident` reports 0 upload/readback bytes; fails closed on unavailable vendor routes or FP64 on Metal/MPS). |
| `packages/tensor/tests/slime.toml`, `tensor_suite.slime` | External consumer test suite (6/6 pass on both VM and JIT). |
| `bench/v008/compute/tensor/{scalar_ref.c,simd_neon.c,tensor_bench.m,verify_independent.py,run_bench.sh}` | Reproducible multi-backend hardware benchmark, `-Wall -Wextra -Werror`, strict `-fno-fast-math -ffp-contract=off` scalar TU, independent NumPy FP64 cross-check, `host.mjs` contract tests, negative controls, and Slime compile-fail probes. |

## Machine and toolchain

- Host: Apple M5 Max, 18 logical CPUs (6P + 12E), 128 GiB unified RAM, built-in 40-core Apple GPU (Metal 4, `recommendedMaxWorkingSetSize = 115,448,725,504 B`)
- OS: macOS 27.3.1 (Build 26C91, arm64)
- Toolchain: `rustc 1.100.1`, `cargo 1.100.1`, Apple Clang (system `/usr/bin/clang`), `node v26.15.1`, `Python 3.15.3`, `numpy 2.5.5`
- Shared machine note: concurrent swarm activity may affect absolute CPU/GPU timing variance; raw JSON output is saved in [`results-m5max.json`](results-m5max.json).

## Exact commands

```sh
cargo build --locked --offline -p slime-cli
SLIME_BIN="$PWD/target/debug/slime" OUT_DIR="/tmp/slime-g12-bench" \
  bash bench/v008/compute/tensor/run_bench.sh
```

```sh
python3 -B docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
```

## Results

### Correctness & compilation checks

- `slime check packages/tensor`: **`ok: package tensor (1 package(s) checked, 0 errors)`**
- `slime test packages/tensor/tests --backend vm`: **`6 passed; 0 failed` (`83.60–90.28 ms`)**
- `slime test packages/tensor/tests --backend jit`: **`6 passed; 0 failed` (`run 1.35–1.38 ms`, compile `~3.8 s`)**
- `slime build packages/tensor/src/gpu.slime --lib --target web --emit-shaders --emit-compute`: **18 artifacts**, `gpu.wasm` **`8,063 B` raw (`5,180 B` gzip)** (well under A15's 35,000 B raw limit)
- `slime build packages/tensor/src/gpu_simd.slime --lib --target native --emit-compute --simd128`: **5 artifacts**, `libgpu_simd.o` **`1,128 B` raw (`504 B` code)**
- Negative controls (`tensor_bench`): `--force-route vendor_mps --disable-mps` and `--force-route gpu_metal --precision f64` both exit non-zero with explicit `E_ROUTE_UNAVAILABLE` / `E_INVALID_PRECISION`
- `verify_independent.py`:
  - `numpy_holdout[odd_sliced_NN]`: `max_abs = 2.945e-07`, `l2_rel = 9.984e-08`
  - `host_mjs_contracts: ok`
  - `compile_fail_probe[shape_mismatch_static_matmul]`: rejected at compile time (`exit=1`)
  - `compile_fail_probe[unit_mismatch_meters_plus_seconds]`: rejected at compile time (`exit=1`)

### Before and after — custom Metal 4 `simdgroup_float8x8` optimization

Initial `gemm_f32_sg128x64` indexed `simdgroup_float8x8 acc[4][4]` in a loop, spilling all 16 accumulator matrices to thread-local memory (`0.78 TFLOPS`, `4.76%` of peak). Switching to named register-resident `acc00..acc33` tiles (`gemm_f32_sg64_reg`, zero threadgroup memory, `MTLMathModeSafe` preserved) eliminated the spill:

| Kernel (`4096×4096×4096`, FP32, `MTLMathModeSafe`) | GPU ms | TFLOPS | % of measured FMA peak |
| --- | ---: | ---: | ---: |
| Before: `acc[4][4]` array (`gemm_f32_sg128x64`) | `175.1638` | `0.7846` | `4.76%` (of `16.4953`) |
| After: register-resident `acc00..acc33` (`gemm_f32_sg64_reg`) | **`10.4642`** | **`13.1342`** | **`85.00%` (of `15.4521`)** |
| Vendor reference: `MPSMatrixMultiplication` | `11.1587` | `12.3167` | `79.71%` (of `15.4521`) |

*(Note on `peak_fma_f32`: un-warmed runs observed `8.9997–16.4953 TFLOPS` depending on GPU clock ramp; the calibrated warmed run with 3 warmups + min-of-5 at `iters=8192` recorded `15.4521 TFLOPS`.)*

### Dense FP32 GEMM scaling — timing (ms / TFLOPS) and data movement (separate)

| Shape (`M×N×K`) | FLOPs | Cold Upload / Readback | Warm Upload / Readback | Resident | Accelerate CPU | NEON SIMD | Custom Metal 4 GPU (`% peak`) | Vendor MPS GPU (`% peak`) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `512×512×512` | `268M` | `2.10 MB / 1.05 MB` | `0 / 0 B` | `3.15 MB` | `0.197 ms` (`1.36`) | `0.961 ms` (`0.28`) | `0.0468 ms` (`5.74`, `37.1%`) | `0.0398 ms` (`6.75`, `43.7%`) |
| `1024×1024×1024` | `2.15G` | `8.39 MB / 4.19 MB` | `0 / 0 B` | `12.58 MB` | `1.623 ms` (`1.32`) | `6.280 ms` (`0.34`) | `0.2449 ms` (`8.77`, `56.8%`) | `0.1918 ms` (`11.20`, `72.5%`) |
| `2048×2048×2048` | `17.18G` | `33.55 MB / 16.78 MB` | `0 / 0 B` | `50.33 MB` | `13.927 ms` (`1.23`) | — | `3.2354 ms` (`5.31`, `34.4%`) | `1.2422 ms` (`13.83`, `89.5%`) |
| `4096×4096×4096` | `137.44G` | `134.22 MB / 67.11 MB` | `0 / 0 B` | `201.33 MB` | `60.386 ms` (`2.28`) | — | **`10.4642 ms` (`13.13`, `85.0%`)** | `11.1587 ms` (`12.32`, `79.7%`) |
| `2047×2053×2039` (odd primes) | `17.14G` | `33.44 MB / 16.81 MB` | `0 / 0 B` | `50.25 MB` | `7.197 ms` (`2.38`) | — | `3.6614 ms` (`4.68`, `30.3%`) | `1.2158 ms` (`14.10`, `91.2%`) |

### Dense FP32 GEMM — numerical error vs FP64 `cblas_dgemm` (separate)

| Shape | `max_abs` | `l2_rel` | `rmse` | `non_finite` |
| --- | ---: | ---: | ---: | ---: |
| `512×512×512` (all 4 routes identical) | `8.514e-06` | `4.066e-07` | `7.666e-07` | `0` |
| `1024×1024×1024` (all 4 routes identical) | `1.710e-05` | `5.732e-07` | `1.531e-06` | `0` |
| `2048×2048×2048` (all 3 routes identical) | `4.072e-05` | `8.086e-07` | `3.050e-06` | `0` |
| `4096×4096×4096` (all 3 routes identical) | `9.009e-05` | `1.146e-06` | `6.113e-06` | `0` |
| `2047×2053×2039` (all 3 routes identical) | `4.205e-05` | `8.078e-07` | `3.039e-06` | `0` |

### Holdout transposed/sliced/odd GEMM & BMM, images, conv2d, fused, SpMV, reduction & DFT

| Workload | Shape / Layout | Scalar ms | NEON ms | Metal 4 ms | Upload / Readback | `l2_rel` / `max_abs` |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| `tiny_1x1x1` | `[1,1,1]` | — | — | — | — | `3.18e-08` / `6.17e-10` vs FP64 |
| `odd_sliced_NN` | `[17,31,29]`, `lda=32, ldb=36` | — | — | — | — | `9.97e-08` / `2.91e-07` vs FP64 |
| `odd_sliced_TN` | `[37,41,53]`, `TA`, `lda=41, ldb=43` | — | — | — | — | `1.30e-07` / `3.51e-07` vs FP64 |
| `odd_sliced_NT` | `[65,63,129]`, `TB`, `lda=134, ldb=136` | — | — | — | — | `2.15e-07` / `2.18e-06` vs FP64 |
| `odd_sliced_TT` | `[127,131,97]`, `TA+TB`, `lda=130, ldb=100` | — | — | — | — | `1.72e-07` / `5.75e-07` vs FP64 |
| `bmm_odd_NT_b3` | `B=3`, `[19,23,17]`, `TB`, `lda=19, ldb=21` | — | — | — | — | `7.79e-08` / `1.67e-07` vs FP64 |
| Stencil 3×3 (`Clamp`) | `512×512`, `stride_y=515` | `0.732` | `0.115` | `0.0104` | `1.05 MB / 1.05 MB` | **`0.0` / `0.0` (bit-exact)** |
| Stencil 3×3 (`Clamp`) | `768×432`, `stride_y=435` | `0.899` | `0.094` | `0.0125` | `1.34 MB / 1.33 MB` | **`0.0` / `0.0` (bit-exact)** |
| Stencil 3×3 (`Clamp`) | `1023×767`, `stride_y=770` | `1.925` | `0.113` | `0.0261` | `3.15 MB / 3.14 MB` | **`0.0` / `0.0` (bit-exact)** |
| Stencil 3×3 (`Clamp`) | `1024×1024`, `stride_y=1027` | `2.598` | `0.132` | `0.0316` | `4.21 MB / 4.19 MB` | **`0.0` / `0.0` (bit-exact)** |
| Conv2D NCHW (`dilation=2`) | `[1,8,63,65]`, `cout=16` | `2.551` | — | `0.0300` | — | `1.53e-07` / `1.19e-06` vs scalar |
| Fused affine+SiLU | `4,194,307` (odd prime) | `19.566` | `1.652` | `0.0436` | — | `6.54e-08` / `7.15e-07` vs scalar |
| Sparse CSR SpMV | `10,007` rows, `30,019` nnz | — | — | `0.0051` | — | `2.73e-08` / `2.38e-07` vs scalar |
| Tree reduction | `1,000,003` elems (`1,954` groups) | — | — | — | `7,816 B` readback | `abs_err = 6.78e-07` |
| DFT 1024 vs `vDSP_DFT_zopD` | `1,024` complex `f64` | — | — | — | — | `max_abs = 1.81e-14` |

## Honest open items & limitations

1. **External hardware (`OWNER-LIST.md`):** Non-Apple GPUs and their tuned vendor libraries (**NVIDIA CUDA/cuBLAS**, **AMD ROCm/rocBLAS**, **Intel oneMKL/oneDNN**, **D3D12**, **Linux Vulkan**) remain open until run on that hardware. This run covers **Apple M5 Max** (Metal 4, MPS, Accelerate, ARM64 NEON).
2. **`2048×2048×2048` and odd `2047×2053×2039` custom Metal gap vs `MPS`:** Custom `gpu_metal` reached `85.00%` of measured FMA peak at `4096³` (beating `MPS`), while `2048³` (`34.4%`) and odd `2047×2053×2039` (`30.3%`) trailed `MPS` (`89.5%` / `91.2%`) due to fewer `64×64` threadgroup waves and threadgroup staging overhead on odd shapes.
3. **Pure Slime host-callable bridge & `slime-gpu` integration:** `packages/tensor` stays pure Slime (zero `crates/slime-gpu` edits while `T05` holds it) and compiles `@cpu_gpu` pointwise kernels cleanly through `slime build`. Calling `gemm_f32_sg64_reg` / `MPSMatrixMultiplication` directly from inside a compiled Slime binary via a typed `slime-gpu` tensor op provider remains follow-up integration work after `T05` merges.
4. **Full Slime-level `f32`/`f64` matrix/FFT benchmarks & downstream gates:** `tensor_bench.m` exercises C/NEON/Accelerate/Metal/MPS kernels matching `packages/tensor` semantics; `packages/tensor/tests/` proves Slime VM/JIT execution, algebraic laws, stable reductions, CSR, DFT/FFT, solvers, and units. Full downstream scorecard gates (`A01`, `A03`, `A10–A15`, `A19`) and quiet-host 30-block paired trials belong to `Q03`/`M03` and cross-OS CI.
5. **No `vDSP_imgfir` / `MPSImageConvolution` timing row in this run:** Vendor library comparison covers `cblas_sgemm`, `cblas_dgemm`, `vDSP_DFT_zopD`, and `MPSMatrixMultiplication`; adding `MPSImageConvolution` and `Accelerate` `BNNS` / `vDSP_imgfir` rows is left open.

## Wave 1E Addendum — Additional Apple Vendor Rows & Live Compiled Slime Wasm Dispatch

- **Added live Apple vendor comparison rows in `bench/v008/compute/tensor/tensor_bench.m` (Apple M5 Max, `-Wall -Wextra -Werror`):**
  - `vdsp_imgfir_512`: `0.2450 ms`, `interior_max_abs_err = 1.78813934e-07`
  - `mps_image_conv_512`: `0.0274 ms` GPU, `interior_max_abs_err = 0`
  - `bnns_conv_64x4x8`: `0.0310 ms`, `max_abs_err = 1.1920929e-07`
- **Added live compiled Slime `@cpu_gpu` Wasm dispatch probe in `bench/v008/compute/tensor/run_bench.sh` (step 6):**
  - Instantiates compiled `gpu.wasm` (`8,475 B` raw / `5,324 B` gzip) and confirms all 10 exported functions (`tensor_affine_silu`, `tensor_affine_gelu`, `tensor_bias_scale_res_clamp`, `tensor_leaky_relu_affine`, `tensor_swiglu_gate`, `__slime_batch_0..4`).
- **Verification:** `packages/tensor` **6/6 VM & 6/6 JIT**, `negative_controls: ok`, `verify_independent: ALL CHECKS PASSED` (`numpy_holdout[odd_sliced_NN] max_abs=2.945e-07 l2_rel=9.984e-08`, `host_mjs_contracts: ok`, compile-fail shape & unit probes rejected cleanly).

## Wave 2F Addendum — Direct Compiled Slime Native / Metal 4 GEMM Bridge

- **Bridge example (`packages/tensor/examples/native_metal_bridge/`):**
  - Kept strictly outside `packages/tensor/src/` with no `slime.toml` so `packages/tensor` remains 100% pure Slime (`E0221`-free) and `ecosystem_audit.py` does not treat the example as a package.
  - `bridge.slime` compiled via `slime build --lib --target native --release` emits `bridge.h`, `libbridge.o` (`1,488 B` raw / `684 B` code), `libbridge.a`, and `bridge.slime-native.json`.
  - `@export` C ABI symbols: `slime_tensor_gemm_init_a`, `slime_tensor_gemm_init_b`, `slime_tensor_gemm_ref_f64` (Neumaier-compensated FP64 reference), and `slime_tensor_gemm_verify_f32`.
  - `metal_bridge.m` (`-fobjc-arc -O3 -Wall -Wextra -Werror`) links `libbridge.a`, fills `MTLResourceStorageModeShared` buffers via Slime, dispatches a live Metal 4 FP32 GEMM kernel (`#pragma clang fp contract(off)`, `MTLMathModeSafe`, `MTLMathFloatingPointFunctionsPrecise`, 5 warmup + 20 timed runs), and verifies every output element back through compiled Slime (`tol = 1e-5`).
- **Exact command:**
```sh
bash packages/tensor/examples/native_metal_bridge/run_bridge.sh "$SLIME" /tmp/slime-w2f-metal
```
- **Measured output (Apple M5 Max):**
```json
{"device":"Apple M5 Max","shapes":[{"m":128,"n":128,"k":128,"median_ms":0.14600,"max_abs_err":0,"l2_rel":0,"slime_verify_failures":0},{"m":37,"n":41,"k":53,"median_ms":0.11500,"max_abs_err":0,"l2_rel":0,"slime_verify_failures":0}]}
```
- **Honest notes:** The inputs are exact dyadic rationals (`* 0.0625f32`), so exact `0` error vs FP64 is expected for this correctness bridge. This proves bidirectional compiled-Slime <-> Metal 4 native ABI dispatch without altering `crates/slime-gpu`. High-throughput SG64/MPS GEMM dispatch from inside a typed `slime-gpu` runtime provider and non-Apple GPU hardware (CUDA/ROCm/D3D12/Linux Vulkan) remain open as noted above.
- **Package verification:** `packages/tensor` inline self-test **1/1 passed** (`60.31 ms`), `packages/tensor/tests` **6/6 VM (`116.21 ms`) & 6/6 JIT (`run 1.98 ms`)**.
