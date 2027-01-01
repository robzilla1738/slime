# `tensor` — Shape- and Stride-Checked Scientific & Tensor Compute Package

Pure Slime (`edition = "2026"`, zero `unsafe`/`trusted` code, zero implicit capabilities) package providing:

- **Shape- and stride-checked views** (`src/layout.slime`): compile-time `StaticVec<const N: usize>`, `StaticMat<const R: usize, const C: usize>`, `static_matmul`, plus checked dynamic rank `1..=4` `TensorLayout`, `TensorF32`, and `TensorF64` with non-negative strides, transpose, slice, broadcast, overflow guards, and conservative storage-interval aliasing checks.
- **Optional SI units of measure** (`src/units.slime`): compile-time distinct types (`Meters`, `Seconds`, `Kilograms`, `MetersPerSec`, `MetersPerSecSq`, `Newtons`, `Joules`, `Radians`) plus runtime checked `Dim` and `UnitF64`.
- **Dense, batched, stencil, convolution, fused, and inference ops** (`src/ops.slime`): `gemm_f64`, `gemm_f32` (`F32Strict` / `F32Compensated`), `bmm_f32`, `stencil2d_3x3_f64` (`Zero`/`Clamp`/`Reflect`), `conv2d_nchw_f32` (stride/pad/dilation/bias), `fused_affine_silu_f64`, `layernorm_rows_f64`, and `inference_block_f64`.
- **Stable reductions & statistics** (`src/ops.slime`): `sum_strict_f32`, `sum_compensated_f32`, `sum_neumaier_f64`, `sum_pairwise_f64`, `stats_welford_f64`, overflow-safe `l2_norm_f64`, `logsumexp_f64`, `softmax_f64`, and `cosine_similarity_f64`.
- **Sparse CSR algebra** (`src/sparse.slime`): structurally validated `CsrF32`/`CsrF64` (monotonic `row_ptr`, sorted unique columns `< cols`), `spmv`, `spmm`, and `transpose`.
- **Transforms** (`src/transform.slime`): compensated `dft_1d_f64` (arbitrary odd/prime lengths) and iterative radix-2 Cooley-Tukey `fft_radix2_f64` / `fft_any_f64`.
- **Solvers** (`src/solver.slime`): `solve_tri_lower_f64`, `solve_tri_upper_f64`, `solve_lu_f64` (partial pivoting), `solve_cholesky_f64` (symmetry + SPD checks), and `solve_cg_csr_f64`.
- **Portable `@cpu_gpu` kernels** (`src/gpu.slime`, `src/gpu_simd.slime`): emit WGSL, MSL, HLSL, SPIR-V, Wasm32, and WebGPU compute modules (`slime build src/gpu.slime --lib --target web --emit-shaders --emit-compute`), plus two-storage-arg native SIMD kernels (`src/gpu_simd.slime` with `--target native --emit-compute --simd128`).
- **Explicit route planning & portable host interface** (`src/graph.slime`, `host.mjs`, `host.d.mts`): validates `slime.tensor.graph.v1` descriptors, separates `DataMovementReport` from `ErrorReport`, and enforces explicit vendor routes (`auto`, `scalar`, `simd`, `gpu_metal`, `vendor_accelerate`, `vendor_mps`) without silent substitution or fallback.
- **Direct native / Metal 4 GEMM bridge example** (`examples/native_metal_bridge/`, intentionally outside `src/` with no `slime.toml` so `packages/tensor` stays 100% pure Slime / `E0221`-free): compiles `bridge.slime --lib --target native --release` (`libbridge.a`) and links it with `metal_bridge.m` to populate inputs, dispatch live Metal 4 FP32 GEMM, and verify every output element against Slime's Neumaier-compensated FP64 reference.

## Running Checks & Hardware Benchmarks

```sh
slime check packages/tensor
slime test packages/tensor/tests/tensor_suite.slime --backend vm
slime test packages/tensor/tests/tensor_suite.slime --backend jit
slime build packages/tensor/src/gpu.slime --lib --target web --emit-shaders --emit-compute --out /tmp/tensor-web
bash packages/tensor/examples/native_metal_bridge/run_bridge.sh target/debug/slime
bash bench/v008/compute/tensor/run_bench.sh
```

See [G12 evidence](../../docs/v0.1.0/evidence/orders/G12/README.md) for Apple M5 Max measured timings, vendor comparisons (Accelerate / Metal 4 / MPS), numerical error tables, data movement tables, and open hardware checks.
