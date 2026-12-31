# `edge_science` — On-Device Inference and Scientific Stencil Package

Pure Slime (`edition = "2026"`, zero `unsafe`/`trusted` code, zero implicit capabilities) package built on `packages/tensor` providing:

- **Pinned fixture verification** (`src/fixture.slime`): pure FIPS-180-4 SHA-256 verification rejecting empty, mismatched-length, and tampered fixture payloads.
- **Preprocessing & typed tensor layout conversions** (`src/layout_conv.slime`): strided/contiguous `nhwc_u8_to_nchw_f32` normalization, `nchw_to_nhwc_f32`, `strided_to_contiguous_f32`, sentinel-padded `contiguous_to_strided_f32`, and finiteness-checked `f32_to_f64_tensor` / `f64_to_f32_tensor`.
- **Error distributions, mismatch slicing, export & memory reclamation** (`src/metrics.slime`): sorted `p50`/`p95`/`p99` quantiles, `max_abs`, `mean_abs`, `rmse`, `max_rel`, `l2_rel`, IEEE-754 binary32 `max_ulp_f32`, `first_mismatch_f32`, deterministic little-endian IEEE-754 byte serialization + SHA-256 digest, `MemoryLedger` reclamation verification, and closed-form 9-point isotropic stencil eigenmode oracle.
- **Unified declared execution interface** (`src/pipeline.slime`): `run_image_inference_f32`, `run_image_inference_ref_f64`, `run_stencil_batch_f32`, `run_stencil_batch_ref_f64`, with explicit `TensorRoute` checking (no silent substitution of vendor or GPU routes).
- **Portable `@cpu_gpu` kernels** (`src/gpu.slime`): compiles to WGSL, MSL, HLSL, SPIR-V, and Wasm32 (`slime build src/gpu.slime --lib --target web --emit-shaders --emit-compute`).

See [X09 evidence](../../docs/v0.1.0/evidence/orders/X09/README.md) and `bench/v010/x09/` for multi-backend Apple M5 Max measurements (Slime, scalar FP32/FP64, NEON SIMD, Accelerate, Metal 4, MPS), batch=1 and batch=32 contiguous/strided timings, cold vs resident runs, and `SLMDEVR1` intermediate mismatch reproduction.
