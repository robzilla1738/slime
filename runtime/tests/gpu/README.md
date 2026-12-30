# Slime M01 GPU Exactness Verification Kit (`runtime/tests/gpu/`)

Reproducible cross-vendor test and benchmark harness for verifying bit-for-bit IEEE-754 binary32 equality and measuring the exactness cost ratio (`exact / fast`) per operation and across 30 real Slime-compiled compute kernels.

## Required chip families

M01 requires physical execution on all **six** GPU chip families:

1. **Apple** (Metal 4 / Apple Silicon) — executed on Apple M5 Max during M01; see `docs/v0.1.0/evidence/orders/M01/README.md`.
2. **NVIDIA** (Vulkan / CUDA PTX) — **open external hardware**.
3. **AMD** (Vulkan / D3D12) — **open external hardware**.
4. **Intel** (Vulkan / D3D12) — **open external hardware**.
5. **Qualcomm** (Adreno / Vulkan) — **open external hardware**.
6. **ARM** (Mali / Immortalis / Vulkan) — **open external hardware**.

Software drivers (Mesa Lavapipe, SwiftShader, Microsoft WARP) are smoke checks only and never certify physical hardware rows.

## Files

- `exact_oracle.h` — Pure-integer IEEE-754 binary32 oracle (`add`, `sub`, `mul`, `div`, `sqrt`, `fma`, `lt`, `ulp_diff_f32`), zero host floating-point reliance, canonical quiet NaN `0x7fc00000`.
- `exhaustive_metal.m` — Apple Metal 4 runner:
  - Runs the startup self-test probe (proving normal-scope vs full-domain behavior).
  - Sweeps **all `2^32` (`4,294,967,296`) `f32` inputs** for `sqrt` (fast, safe, and startup-verified subnormal-guarded native).
  - Sweeps **`1,000,000,000` (`10^9`) pairs/triples** for binary/ternary ops (`add`, `sub`, `mul`, `div`, `fma`, `lt`).
  - Runs and dumps **1,048,576 stratified inputs** (subnormals, boundaries, near-integers, large Payne-Hanek arguments up to `FLT_MAX`) for the 14 transcendental exact kernels (`k19_inv_sqrt`..`k30_pow`, `ex_asin`, `ex_acos`) for bit-for-bit cross-check against `slime-math`.
  - Benchmarks **30 Slime-compiled kernels** across `within_ulps` (raw fast), `exact` (portable), and `exact` (startup-verified proof-gated chip-native guarded) modes with paired GPU timestamps (`GPUEndTime - GPUStartTime`).
- `exhaustive_vulkan.c` — Portable Vulkan 1.3 runner consuming Slime-emitted `.spv` binaries for NVIDIA, AMD, Intel, Qualcomm, ARM, and Lavapipe smoke checks.
- `exhaustive_webgpu.mjs` — Browser WebGPU runner consuming Slime-emitted `.wgsl` shaders via Chromium / WebKit.

## Running on macOS (Apple Silicon)

```sh
cargo run --locked --release -p slime-gpu --example emit_m01_suite -- target/m01-fixtures
xcrun clang -O2 -Wall -Wextra -Werror -fobjc-arc -ffp-contract=off -fno-fast-math \
  -framework Foundation -framework Metal \
  runtime/tests/gpu/exhaustive_metal.m -o target/m01_exhaustive_metal
./target/m01_exhaustive_metal target/m01-fixtures
```

## Running on Linux / Android (NVIDIA, AMD, Intel, Qualcomm, ARM, or Lavapipe)

```sh
cargo run --locked --release -p slime-gpu --example emit_m01_suite -- target/m01-fixtures
cc -std=c11 -O2 -Wall -Wextra -Werror -ffp-contract=off -fno-fast-math \
  -Iruntime/tests/gpu runtime/tests/gpu/exhaustive_vulkan.c -lvulkan -lm -o target/m01_exhaustive_vulkan
./target/m01_exhaustive_vulkan target/m01-fixtures
```

## Running WebGPU in a browser

```sh
cargo run --locked --release -p slime-gpu --example emit_m01_suite -- target/m01-fixtures
node runtime/tests/gpu/exhaustive_webgpu.mjs target/m01-fixtures
```

## Proof certificate discipline

Before enabling any `ChipNative` fast path (guarded or unguarded), capture:
1. Full device identity (`vendor`, `vendor_id`, `device_id`, `architecture`, `driver_version`, `backend`, `device_class`).
2. `math_mode` flag used when compiling the shader (e.g., `safe` / `precise`).
3. Tested input count (`2^32` for unary, `>= 10^9` for binary), `diff_count == 0`, and `max_ulp == 0` over the declared `ProofScope` (`normal_finite` or `full_ieee_binary32`).
4. Seal the fields into `slime_gpu::exact::ChipProofCertificate`. Any driver version change automatically invalidates the certificate and falls back to `PortableExact`.
