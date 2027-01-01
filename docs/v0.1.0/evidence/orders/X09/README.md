# X09 · Run on-device inference and science

**Status:** submitted for independent review on `v0.1.0/work/X09-run-on-device-inference-and-science` (base `v0.1.0/integration` `4f53d7fa`). [Brief](../../../work/X09.md) · [Scorecard](../../../SCORECARD.md)

## Summary

Implemented a pure Slime 2026 package (`packages/edge_science`, zero `unsafe`, zero implicit capabilities, reusing `packages/tensor` untouched) and a multi-backend hardware benchmark and independent verification suite (`bench/v010/x09/`) covering:

1. **Pinned open fixture (offline, CC0-1.0 synthetic):**
   - `bench/v010/x09/fixtures/image_batch32_rgb_32x32.bin` (`98,304 B`, SHA-256 `fb593a455ac3a0cb...`): 32 RGB 32×32 NHWC images across 4 geometric classes (`horizontal_stripes`, `vertical_stripes`, `radial_ring`, `checkerboard`).
   - `bench/v010/x09/fixtures/cnn_weights_f32.bin` (`5,840 B`, `1,460` FP32 weights, SHA-256 `ed781e2c469f10b1...`): transparent `Conv2d(3->8,3x3,p=1)->ReLU->MaxPool(2)->Conv2d(8->16,3x3,p=1)->ReLU->GlobalAvgPool->Linear(16->4)->Softmax` achieving **32/32** accuracy (minimum class margin `2.1423`).
   - `bench/v010/x09/fixtures/manifest.json` + deterministic `generate_fixtures.py --verify`.
   - Scientific stencil: batched 2D 9-point isotropic Mehrstellen heat diffusion (`256×256`, `r = 0.08`, `steps = 16`, Dirichlet zero borders) with closed-form discrete eigenmode oracle.
2. **`packages/edge_science/` (pure Slime 2026):**
   - `src/fixture.slime`: pure FIPS-180-4 SHA-256 (`"abc"` verified) and fail-closed `verify_fixture_sha256`.
   - `src/layout_conv.slime`: strided/contiguous `nhwc_u8_to_nchw_f32` preprocessing, `nchw_to_nhwc_f32`, `strided_to_contiguous_f32`, sentinel-padded `contiguous_to_strided_f32`, finiteness-checked `f32_to_f64_tensor` / `f64_to_f32_tensor`.
   - `src/metrics.slime`: sorted `ErrorDistribution` (`max_abs`, `mean_abs`, `rmse`, `p50`, `p95`, `p99`, `max_rel`, `l2_rel`, `max_ulp_f32`), `first_mismatch_f32`, pure software IEEE-754 LE serializer + SHA-256 digest, `MemoryLedger` reclamation verifier, and `compute_eigenmode_decay`.
   - `src/pipeline.slime`: unified declared interface (`ExecConfig`, `ExecReceipt`, `check_cpu_route`, `run_image_inference_f32`, `run_image_inference_ref_f64`, `run_stencil_batch_f32`, `run_stencil_batch_ref_f64`) enforcing explicit `TensorRoute` without silent fallback.
   - `src/gpu.slime`: portable `@cpu_gpu` kernels emitting WGSL, MSL, HLSL, SPIR-V, and Wasm32 (`18` artifacts).
3. **`bench/v010/x09/` (multi-backend native runner + independent Python oracle):**
   - Same declared C interface (`x09_api.h` / `x09_run_one`) dispatching `scalar_f64`, `scalar_f32` (`-fno-fast-math -ffp-contract=off`), `simd_neon` (ARM64 NEON + GCD batching), `vendor_accelerate` (`cblas_sgemm` im2col + `vDSP`), `gpu_metal` (Metal 4 `MTLMathModeSafe`), and `vendor_mps` (`MPSCNNConvolution` with `accumulatorPrecisionOption = Float` + `MPSCNNPoolingMax` + `MPSImageConvolution`).
   - Full `batch ∈ {1, 32}` × `{contiguous, strided}` (sentinel `-777.0` / `0xfe` padding) × `{cold, resident}` matrix (**84 runs**).
   - Live Apple M5 Max Metal 4 intermediate mismatch reproduction (`--emit-mismatch`), wrapped as canonical `SLMDEVR1` and verified by both `apps/dispatch/compute/device-replay-check.mjs` (6/6 tamper negative controls rejected) and `slime open --json`.

Zero edits to `crates/`, `runtime/`, `Cargo.toml`, `Cargo.lock`, `packages/tensor`, `packages/ml`, or `packages/model_import`.

## Machine & Tool Versions

- Host: macOS `arm64`, Apple M5 Max (18 cores, 128 GiB RAM, `apple9` Metal 4 integrated GPU)
- Tools: `python3` `3.15.3`, `numpy` `2.5.5`, Apple `/usr/bin/clang`, `node` (`apps/dispatch/compute/device-replay-check.mjs`), `slime` release built from branch at `d35db5d4`
- Energy telemetry: `powermetrics` requires superuser privileges (`powermetrics must be invoked as the superuser`); energy is therefore honestly reported as unavailable on this unprivileged run.

## Failing-First Baseline (`d35db5d4`)

Committed pinned fixtures and `bench/v010/x09/test_baseline.py` before adding any implementation:

```sh
python3 -B bench/v010/x09/test_baseline.py
```

Observed before implementation:
- Passing control: `control PASS: fixtures verified, 9-pt stencil eigenmode max_abs=1.055e-15`
- Failing check: `AssertionError: X09 deliverables missing: ['packages/edge_science/slime.toml', 'bench/v010/x09/x09_bench.m']`

## Reproduction Commands

```sh
export PATH="/opt/homebrew/opt/rustup/bin:/opt/homebrew/opt/llvm/bin:/opt/homebrew/bin:$HOME/.cargo/bin:$PATH"
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2
export CARGO_TARGET_DIR=".slime-local/targets/X09"

cargo build --locked --offline --release -p slime-cli
python3 -B bench/v010/x09/verify_x09.py "$CARGO_TARGET_DIR/release/slime"
python3 -B docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
```

## Observed Results (Apple M5 Max, commit `d35db5d4` + implementation)

### Slime Package & Portable Web Artifacts

- `slime check packages/edge_science`: `ok: package edge_science (2 package(s) checked, 0 errors)`
- `slime test packages/edge_science/tests --backend vm`: **4 passed; 0 failed** (`237.49 ms`)
- `slime test packages/edge_science/tests --backend jit`: **4 passed; 0 failed** (`563.25 ms; compile 528.78 ms, run 7.40 ms`)
- `slime build packages/edge_science/src/gpu.slime --lib --target web --emit-shaders --emit-compute`: **18 artifacts**
  - `gpu.wasm`: **`782 B` raw (`446 B` gzip)** (`code 556 B`)
  - `gpu.wgsl`: `21,437 B` raw (`4,904 B` gzip)
  - `gpu.msl`: `22,258 B` raw (`5,135 B` gzip)
  - All 18 artifacts total: `262,291 B` raw (`71,038 B` gzip)

### Negative Controls (Zero Silent Fallback)

- 1-bit fixture tamper rejected (`sha256` mismatch).
- `x09_bench --force-route vendor_mps --disable-vendor`: non-zero exit (`2`, `X09_ERR_ROUTE_UNAVAILABLE`).
- `x09_bench --force-route vendor_accelerate --disable-vendor`: non-zero exit (`2`, `X09_ERR_ROUTE_UNAVAILABLE`).
- `x09_bench --force-route gpu_metal --precision f64`: non-zero exit (`3`, `X09_ERR_INVALID_PRECISION`).
- Pure Slime `check_cpu_route` rejects `Simd`, `GpuMetal`, `VendorAccelerate`, `VendorMps` with `RouteUnavailable`.
- `20/20` contiguous vs strided SHA-256 pairs matched identically across every backend and batch size.

### Error Distribution vs Higher-Precision Oracle (`batch = 32`)

CNN (`32/32` accuracy on every backend) vs independent Python `numpy.float64`:
(C `scalar_f64` vs `numpy.float64` max abs diff: `7.903e-07`, due to FP32-stored weights widened to FP64).

| Route | Acc | `max_abs` | `mean_abs` | `p95_abs` | `p99_abs` | `rmse` | `l2_rel` | `max_ulp_f32` |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `scalar_f32` | 32/32 | `2.764e-06` | `6.237e-07` | `1.838e-06` | `2.334e-06` | `8.316e-07` | `1.749e-07` | `152` |
| `simd_neon` | 32/32 | `2.822e-06` | `6.578e-07` | `1.887e-06` | `2.652e-06` | `8.836e-07` | `1.859e-07` | `160` |
| `vendor_accelerate` | 32/32 | `1.394e-06` | `3.472e-07` | `9.139e-07` | `1.169e-06` | `4.544e-07` | `9.557e-08` | `114` |
| `gpu_metal` | 32/32 | `2.764e-06` | `6.228e-07` | `1.748e-06` | `2.513e-06` | `8.441e-07` | `1.775e-07` | `133` |
| `vendor_mps` | 32/32 | `1.036e-02` | `1.204e-03` | `5.111e-03` | `7.651e-03` | `2.157e-03` | `4.537e-04` | `114,840` |

*Note:* `MPSCNNConvolution` with `accumulatorPrecisionOption = Float` still runs Apple Silicon's lower-precision internal operand/weight path (`~2e-3` relative error), preserved honestly in the error table.

9-point isotropic stencil (`32 × 256 × 256`, `16` steps) vs closed-form discrete eigenmode FP64 oracle:
(C `scalar_f64` vs exact eigenmode max abs diff: `1.221e-15`).

| Route | `max_abs` | `mean_abs` | `p95_abs` | `p99_abs` | `rmse` | `l2_rel` | `max_ulp_f32` |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `scalar_f32` | `2.047e-07` | `1.583e-08` | `5.333e-08` | `7.880e-08` | `2.391e-08` | `9.089e-08` | `8` |
| `simd_neon` | `1.952e-07` | `1.579e-08` | `5.320e-08` | `7.839e-08` | `2.383e-08` | `9.057e-08` | `8` |
| `vendor_accelerate` | `2.442e-07` | `1.497e-08` | `4.894e-08` | `7.220e-08` | `2.241e-08` | `8.519e-08` | `6` |
| `gpu_metal` | `2.442e-07` | `1.499e-08` | `4.899e-08` | `7.195e-08` | `2.241e-08` | `8.517e-08` | `8` |
| `vendor_mps` | `3.193e-07` | `1.815e-08` | `6.157e-08` | `9.322e-08` | `2.771e-08` | `1.053e-07` | `11` |

### Selected Latency, Throughput & Device Memory (Contiguous, Full JSON in `bench/v010/x09/results_macos_arm64.json`)

| Workload | Batch / Mode | Route | Median ms | p95 ms | GPU ms | Throughput | Device alloc B |
| --- | --- | --- | ---: | ---: | ---: | ---: | ---: |
| CNN | 1 cold | `vendor_accelerate` | `0.0160` | `0.0170` | — | `62,500 img/s` | `0` |
| CNN | 1 res | `vendor_accelerate` | `0.0150` | `0.0150` | — | `66,667 img/s` | `0` |
| CNN | 1 res | `vendor_mps` | `0.1970` | `0.2510` | `0.0252` | `5,076 img/s` | `16,384` |
| CNN | 32 cold | `scalar_f32` | `3.8750` | `4.2000` | — | `8,258 img/s` | `0` |
| CNN | 32 cold | `simd_neon` | `0.2310` | `0.5440` | — | `138,528 img/s` | `0` |
| CNN | 32 cold | `vendor_accelerate` | `0.4700` | `0.5190` | — | `68,085 img/s` | `0` |
| CNN | 32 cold | `gpu_metal` | `1.2710` | `1.5550` | `1.0109` | `25,177 img/s` | `2,326,528` |
| CNN | 32 cold | `vendor_mps` | `0.5540` | `0.6020` | `0.0822` | `57,762 img/s` | `1,015,808` |
| CNN | 32 res | `simd_neon` | `0.1730` | `0.5730` | — | `184,971 img/s` | `0` |
| CNN | 32 res | `vendor_mps` | `0.2410` | `0.3160` | `0.0365` | `132,780 img/s` | `1,015,808` |
| Stencil | 1 cold | `simd_neon` | `0.2770` | `0.2980` | — | `3,785 Mpts/s` | `0` |
| Stencil | 1 res | `gpu_metal` | `0.3440` | `0.5480` | `0.1741` | `3,048 Mpts/s` | `786,432` |
| Stencil | 32 cold | `scalar_f32` | `34.5820` | `35.8090` | — | `970 Mpts/s` | `0` |
| Stencil | 32 cold | `simd_neon` | `1.2340` | `1.2850` | — | `27,192 Mpts/s` | `0` |
| Stencil | 32 cold | `vendor_accelerate` | `13.1380` | `13.4510` | — | `2,554 Mpts/s` | `0` |
| Stencil | 32 cold | `gpu_metal` | `4.3940` | `4.7110` | `2.6232` | `7,636 Mpts/s` | `25,165,824` |
| Stencil | 32 res | `gpu_metal` | `1.3390` | `2.5270` | `0.9625` | `25,059 Mpts/s` | `25,165,824` |
| Stencil | 32 res | `vendor_mps` | `2.5000` | `2.6250` | `1.6218` | `13,422 Mpts/s` | `17,825,792` |

All 84 runs (including strided `batch=1` and `batch=32` cold/resident) are recorded in `bench/v010/x09/results_macos_arm64.json`.

### Intermediate Mismatch Reproduction (`SLMDEVR1`)

`x09_bench --emit-mismatch` runs CNN stage 1 (`Conv1+ReLU`, `8,192` lanes, workgroup `[64, 1, 1]`) on Apple M5 Max Metal 4 with an induced preprocessing row-pitch mismatch and captures the first divergent lane:
- `first_divergent_lane = 64`, `expected_bits = 0x00000000`, `observed_bits = 0x3dd26dce`, `abs_err = 0.10275`
- `node apps/dispatch/compute/device-replay-check.mjs`: passed (`isRealGpu: true`, `noReadbackRestored: true`, `negativeControlsRejected: 6`)
- `slime open <case>.slimecase --json`: passed (`format: SLMDEVR1`, `is_real_gpu: true`, `can_certify_device_timing: true`, `can_certify_driver_fault: true`, `extra_readback_bytes: 256`, `extra_sync_barriers: 1`, `no_readback_restored: true`)

### Memory Reclamation

- 50-cycle alloc/upload/execute/readback/release loops:
  - `metal_delta_bytes = 0`
  - `mps_delta_bytes = 0`
  - Initial shader-cache warm delta across the full 84-run matrix: `dev_total_delta_bytes = 262,144`
  - Process RSS: `12,222,464 B` -> `121,389,056 B` (holds host benchmark arrays and Metal/MPS runtime caches across all 84 runs)
  - Pure Slime `MemoryLedger`: `live_bytes = 0`, `outstanding_handles = 0`, `alloc_count == free_count`, negative leak test rejected.

## Applicable Scorecard Rows

- **A01 (Correctness):** 32/32 CNN accuracy across all 5 backends; 20/20 contiguous/strided SHA-256 parity; stencil matches exact discrete eigenmode (`1.221e-15` FP64, `≤3.193e-07` FP32); all negative controls fail closed.
- **A09 (Recording and replay):** real Metal 4 stage-1 intermediate mismatch captured as `SLMDEVR1` and verified by both `device-replay-check.mjs` and `slime open --json` with `no_readback_restored: true` and 6 tamper mutations rejected.
- **A15 (Small artifacts):** `gpu.wasm` `782 B` raw (`446 B` gzip), well under the 35,000 B raw / 50,000 B gzip limits.
- **A16 (Installation and growth):** zero changes to compiler/runtime binaries (`0%` growth).
- **A18 (Edit through result):** `packages/edge_science` check + VM (237 ms) + JIT (563 ms) turnaround well under 2 s.
- **A19 (Tuned peer comparison):** published full latency/throughput comparison against NEON SIMD, Apple Accelerate, Metal 4, and MPS; pure Slime compiled native timing parity against C++20/NEON remains open for follow-on work (`Q09`/`M03`).
- **A21 (Portability):** same declared route interface across scalar FP64/FP32, NEON, Accelerate, Metal 4, MPS, and Wasm32/WGSL/MSL/HLSL/SPIR-V shaders; physical non-Apple GPUs (NVIDIA/AMD/Intel, Linux Vulkan, Windows D3D12) not present on this host.
- **A22 (Recovery / reclamation):** `metal_delta_bytes = 0` and `mps_delta_bytes = 0` over 50 full cycles; Slime `MemoryLedger` enforces zero outstanding bytes/handles.
- **A24 (Application breadth):** independent consumer package (`packages/edge_science`) depends only on the public `packages/tensor` surface and `apps/dispatch/compute/device-replay-check.mjs` / `slime open --json`.
- **N/A for X09:** `A05`, `A07`, `A08`, `A13`, `A14` (task/HTTP/storage/editor/audio rows).

## Remaining Risks & Honest Open Notes

- **Energy telemetry:** unavailable without root (`powermetrics` requires superuser).
- **MPS internal FP16 precision:** `vendor_mps` CNN hits `max_abs = 1.036e-02` (`32/32` accuracy) even with `accumulatorPrecisionOption = Float`; callers requiring `< 1e-5` logit parity should select `gpu_metal`, `vendor_accelerate`, `simd_neon`, or `scalar_f32`.
- **Single hardware host:** measured on Apple M5 Max (macOS arm64). Linux/Windows/discrete GPU runs remain for cross-platform release checks (`Q09`).
- **Compiled Slime native benchmark:** `packages/edge_science` was verified on VM, JIT, and Web/Wasm32+WGSL; full `batch=32` native Slime vs C++20/NEON timing parity is not yet measured in this script.
- **Zero compiler/runtime changes:** no guarded binary changed size or speed.

## Wave 1E Addendum — Compiled Native Slime `batch=32` Stencil Run

- **Added compiled native Slime `batch=32` `256×256×16` 9-point isotropic heat stencil probe in `bench/v010/x09/verify_x09.py` (step 6):**
  - Builds a standalone native release Mach-O binary (`50,232 B` raw, `27,056 B` code) executing the exact `python_stencil_oracle` parameters (`batch=32`, `my/mx/amp`, `r`, `steps`) and asserting `abs_err_center < 1.0e-4` against the closed-form discrete eigenmode sum at `(64, 64)`.
  - **Observed (`Apple M5 Max`, `results_macos_arm64.json`):** `slime_b32_ms = 470.64 ms`, `slime_b32_err = 9.317e-08` (single-threaded scalar Slime release build with bounds checks; honestly compared alongside C/NEON/Metal 4 in `results_macos_arm64.json`).
  - Full `verify_x09.py` green: `84` runs, `20` strided/contig SHA-256 pairs, `edge_science` **4/4 VM & 4/4 JIT**, `gpu.wasm` `782 B` raw / `446 B` gzip, `f64_cnn=7.903e-07`, `f64_stencil=1.221e-15`, `mismatch_lane=64`, `reclaim_metal=0B`, `reclaim_mps=0B`.
