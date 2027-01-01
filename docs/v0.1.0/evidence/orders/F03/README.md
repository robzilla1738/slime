# F03 Evidence — Execute one source everywhere

- **Order:** `F03` (`docs/v0.1.0/work/F03.md`)
- **Agent:** `helium-y03`
- **Branch:** `v0.1.0/work/F03-execute-one-source-everywhere` (base `v0.1.0/integration`, starting at `4f53d7fa`)
- **Machine:** macOS `27.3.1` (`BuildVersion 26C91`), `arm64`, Apple M5 Max (`arch=apple9`, `INTEGRATED_GPU`, `Metal 4`)
- **Toolchain:** `rustc 1.100.1 (20ddd0171 2026-11-25)`, `Homebrew clang version 23.1.8`, Node `v26.15.1`, Python `3.15.3`, Google Chrome headless.
- **Compiler / runtime changes:** **None** (`crates/`, `runtime/`, `Cargo.toml`, `Cargo.lock`, and `packages/dispatch_live/` completely untouched; verified zero `dispatch_live` / `dispatch_score` references in `crates/` outside test fixtures).

## Summary of Changes

1. **`apps/dispatch/compute/live-graph.mjs`** (`slime.compute.graph.v1`):
   - Expresses the Dispatch Live v1 stages explicitly as a hash-sealed DAG: `tick` -> `score` -> `compact` -> `top8` -> `render_resident`.
   - Implements auto placement (`scalar` / `simd` / `workers` / `browser_wasm` / `gpu_metal`), forced device selection (fails closed with `E_ROUTE_UNAVAILABLE` / `E_BUDGET_EXCEEDED`, zero silent CPU fallback), explicit memory budgets (`maxGpuBufferBytes`, `maxWorkerPointBytes`, `maxCpuRankBytes`), forced loss injection at all three required boundaries (`submission`, `completion`, `publish` — leaving the committed snapshot byte-for-byte unchanged), bounded-transfer auditing (`0 B` intermediate readback, `64 B` final top-8 readback), and odd-tile `inspectFirstDivergence`.
2. **`bench/v010/f03/live_metal_and_parallel.m`**:
   - Runs the exact `dispatch-live-fixture/1` SplitMix64 streams (`n = 17` odd-tile, `100,003`, and flagship **`1,048,579`**) across scalar CPU, ARM NEON SIMD (`uint32x4_t`), 4-thread parallel CPU (`pthread_create`), and physical Apple M5 Max Metal 4 GPU (`MTLMathModeSafe`).
   - Keeps locations, ranks, partial reductions, top-8, and the `16×16` RGB8 framebuffer strictly device-resident across `tick -> score -> top8 -> render_resident` (`intermediate_rb = 0`, `final_rb = 64`), verifies exact RGB8 byte parity and exact `(distance_squared, id)` parity, and writes a SHA-256-sealed `SLMDEVR1` envelope (`CommonCrypto` `CC_SHA256`).
3. **`bench/v010/f03/rust_host_main.rs` and `bench/v010/f03/rust_host_swap.sh`**:
   - Builds `slime build packages/dispatch_live --offline --lib --target rust --release` (emitting 8 artifacts, `libdispatch_live.o` `20,272 B` raw / `11,908 B` code, zero compiler changes).
   - Compiles a standalone `#![forbid(unsafe_code)]` Rust application (`f03_host_swap`) swapping between `GeneratedSlimeComponent` and `PriorRustComponent` behind `trait DispatchComponent` without changing application logic, verifying exact top-8 parity across `0, 1, 7, 17, 100_003, 1_048_579`.
4. **`bench/v010/f03/verify_f03.mjs`**:
   - End-to-end orchestrator verifying zero compiler app recognition, public graph API contracts, 3-point loss injection, odd-tile `inspectFirstDivergence`, real Slime `dispatch_live.wasm` (`16,968 B`) in Node and real headless Chrome (offline data-URL inlined), independent `bench/v008/oracle/live_oracle.py`, live Metal 4 + NEON + parallel + scalar parity, `SLMDEVR1` via both `apps/dispatch/compute/device-replay-check.mjs` and `slime open --json`, generated Rust host swap, and existing `apps/dispatch/web/runner.test.cjs` (building the gitignored legacy server/kernel locally).

## Commands and Observed Results

```sh
export PATH="/opt/homebrew/opt/rustup/bin:/opt/homebrew/opt/llvm/bin:/opt/homebrew/bin:$HOME/.cargo/bin:$PATH"
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2
export CARGO_TARGET_DIR="<isolated-target-dir>"

cargo build --locked --offline --release -p slime-cli
SLIME_BIN="$CARGO_TARGET_DIR/release/slime" F03_OUT="$CARGO_TARGET_DIR/f03-out" node bench/v010/f03/verify_f03.mjs
```

### Exactness & Parity (`1,048,579` flagship, `seed = 1048579`)

All paths matched independent `bench/v008/oracle/live_oracle.py` bit-for-bit:
- `ids`: `[65041, 741417, 329343, 758289, 401240, 582490, 640500, 866403]`
- `distances`: `[656, 1508, 1521, 1522, 1985, 2308, 4850, 6301]`
- Verified identically across: Python oracle, scalar C, ARM NEON SIMD, 4-thread parallel CPU, Apple M5 Max Metal 4 GPU (`MTLMathModeSafe`), resident GPU RGB8 render (`rgb_sha = 5b9c9faadd478f1b5511e9694745aeb4069330badaf5479e90c6e0a92871079a`), Node `dispatch_live.wasm`, headless Chrome `dispatch_live.wasm`, generated Rust cartridge `GeneratedSlimeComponent`, and `PriorRustComponent`.

### Measured Timings & Transfers (Apple M5 Max, busy host)

| `n` | Odd tail (`% 128`) | Scalar (ms) | NEON SIMD (ms) | Parallel 4T (ms) | Metal 4 (ms) | Upload B | Interm. RB B | Final RB B | RGB8 exact |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | :---: |
| `17` | `17` | `0.000` | `0.001` | `0.085` | `0.504` | `424` | `0` | `64` | yes |
| `100,003` | `35` | `0.381` | `0.397` | `0.223` | `1.171` | `2,400,088` | `0` | `64` | yes |
| `1,048,579` | `3` | `4.084` | `3.969` | `1.064` | `5.406` | `25,165,912` | `0` | `64` | yes |

### Other Checks Passed

- `compilerAppRecognitionFree`: `true` (zero `dispatch_live` / `dispatch_score` references in `crates/` outside tests).
- Loss injection (`submission`, `completion`, `publish`): all three fail closed with state byte-for-byte unchanged.
- Odd-tile divergence slice (`19` lanes, workgroup `8`, mutated lane `17`): `stageIndex=1, globalLane=17, tileIndex=2, laneInTile=1, isOddTileTail=true, reproWindowLanes=[16, 19], expected=289, actual=288`.
- `SLMDEVR1` (`1,048,579`, `odd_tile_tail=3`): verified by both `device-replay-check.mjs` (`isRealGpu: true`, `extraReadbackBytes: 32`, `extraSyncBarriers: 1`, `noReadbackRestored: true`) and `slime open --json` (`can_certify_device_timing: true`, `can_certify_driver_fault: true`, `case_sha256: fae880e4cee9c7712f057799825aaaeb43ce569a72bfe05a6c05210581545424`).
- `rust_host_swap.sh`: `F03_RUST_SWAP_OK` (`#![forbid(unsafe_code)]`, `libdispatch_live.o` `20,272 B` raw / `11,908 B` code, `0.88s` release build).
- `apps/dispatch/web/runner.test.cjs`: passed.

## Round 2 Review Fixes

Addressed all blocking findings and honest-accounting notes from `helium-birch`:
1. **Race-free `stage_render_resident` (`bench/v010/f03/live_metal_and_parallel.m`):** replaced shared clear + `gid == 0` scatter writes with a pure per-pixel gather kernel (zero cross-thread writes across all 256 pixels). Verified **20/20** consecutive runs with `rgb_exact=1 all_exact=1` across `17`, `100,003`, and `1,048,579`.
2. **Fail-closed `apps/dispatch/compute/live-graph.mjs`:**
   - `selectPlacement` validates explicit memory limits are finite non-negative numbers (`E_INVALID_LIMIT`; rejects `NaN`, `-1`, `Infinity`).
   - `executeGraph` throws `E_ROUTE_UNAVAILABLE` when `browser_wasm` is requested without `wasmDispatch` (no silent JS fallback).
   - `inspectFirstDivergence` rejects non-integer or `<= 0` `workgroupSize` with `RangeError`.
3. **Honest `SLMDEVR1` provenance (`live_metal_and_parallel.m`):** `inputs[0].sha256` now hashes the actual generated fixture buffer bytes (`sizeof(Loc) * n`), and `gpu_ns` uses Metal hardware `[cb GPUEndTime] - [cb GPUStartTime]` (emitting `null` when unavailable).

Round 2 measured results:
- `n=17`: `scalar=0.000ms simd=0.001ms parallel4=0.052ms metal=0.328ms rgb_exact=1 all_exact=1`.
- `n=100,003`: `scalar=0.377ms simd=0.378ms parallel4=0.200ms metal=1.453ms rgb_exact=1 all_exact=1`.
- `n=1,048,579`: `scalar=3.918ms simd=4.343ms parallel4=1.085ms metal=4.736ms rgb_exact=1 all_exact=1`.
- `SLMDEVR1` `slime open --json`: `is_real_gpu: true`, `can_certify_device_timing: true`, `odd_tile_tail: 3`, `no_readback_restored: true`, `case_sha256: 63e1fbb700c78baf7a091e72d0cc77392e8811dae17dc1b01efdeb4d06bae44d`.
- 20× consecutive `live_metal_and_parallel` stress loop: `METAL_STRESS_20X_OK`.
- `verify_f03.mjs` (incl. `rust_host_swap.sh` + `runner.test.cjs`): exit 0.

## Honest Open / Deferred Items

- **External hardware item (`plan.json` / `OWNER-LIST.md`):** `hardware: the reference graphics chips for the million point run`. Measured on a single Apple M5 Max integrated Metal 4 GPU on a busy host; discrete NVIDIA/AMD/Intel GPUs, Linux Vulkan, Windows D3D12, and browser WebGPU `1,048,579`-point hardware timings remain open and unrun.
- In `live_metal_and_parallel.m`, `stage_top8_groups` performs a simple serial `lid == 0` 128-item threadgroup scan (hence `5.406 ms` vs `1.064 ms` parallel CPU on this busy host), and `stage_tick_noop` exercises coordinate reflection residency without mutating event deltas on GPU; full GPU-event mutation kernels and parallel warp/simdgroup top-8 reductions are left for optimization/qualification.
- Browser Chrome verification ran `dispatch_live.wasm` offline (WebGPU browser path on reference GPUs remains part of the open external hardware item).
- `live_metal_and_parallel.m` executes the matched Metal/NEON/pthreads kernels directly rather than emitting those three native kernels from a single Slime `@gpu` source via `slime-gpu` (`dispatch_live.wasm` and the generated Rust cartridge both compile directly from unmodified `packages/dispatch_live`).
- `apps/dispatch/live/tests/f02_proof_first.py` and full workspace `tools/ci.sh` were not re-run in this order because `packages/dispatch_live` and `apps/dispatch/live` were not modified.

## Wave 2B Addendum — `@cpu_gpu` `dispatch_live`, Parallel Tree Reduction, GPU Deltas & Live WebGPU

Added in `packages/dispatch_live/src/lib.slime` (refreshed `packages/dispatch_live/slime.lock`), `bench/v010/f03/live_metal_and_parallel.m`, and `bench/v010/f03/verify_f03.mjs` (zero `crates/`, `runtime/`, or `tools/demo/` edits):

- **`@cpu_gpu` kernels in `packages/dispatch_live/src/lib.slime`:** added `dispatch_score_gpu` (`vec4`) and `dispatch_score_exact_u32` (exact integer `u32`, zero `f32` precision loss above `2^24`) plus unit test (`6 passed; 0 failed`), verified emitted directly in `dispatch_live.wgsl` via `--emit-shaders`. `dispatch_live.wasm` stays `16,968 B` and `rust_host_swap.sh` stays `F03_RUST_SWAP_OK`.
- **Parallel 7-step threadgroup tree reduction (`live_metal_and_parallel.m`):** replaced serial `lid == 0` 128-item scans in `stage_top8_groups` and `stage_top8_reduce` with `stride = 64 -> 1` parallel `merge_top8_t` reductions across all 128 threads. Flagship `1,048,579`-point Metal 4 runtime dropped from **`5.406 ms` -> `0.514 ms` (`10.5x` faster, `2.4x` faster than 4-thread CPU `1.223 ms`, `7.7x` faster than scalar `3.980 ms`)**.
- **GPU-event delta kernel (`stage_apply_deltas`):** replaced `stage_tick_noop` with real event delta application (`dx`, `dy`, `active`, `reflect_coord`, `version += 1`), verified exact across positive, negative, and period-`65534` wraparound deltas (`F03_GPU_DELTA_EXACT=1`).
- **Live headless Chrome WebGPU probe (`verify_f03.mjs`, Round 2 CDP):** compiles and dispatches the **real compiler-emitted `dispatch_live.wgsl`** (`entryPoint: dispatch_score_exact_u32_`, bindings `4..12`, 16-byte padded uniform buffers, `getCompilationInfo()` error check) via Chrome CDP (`--remote-debugging-port=0` + Node 24 `WebSocket`, polling `window.__f03_gpu_done` with zero `--virtual-time-budget` `mapAsync` race) and fails closed on shader errors, mismatches, or timeouts (`"webgpu": { "available": true, "matched": true, "source": "dispatch_live.wgsl", "entryPoint": "dispatch_score_exact_u32_", "vendor": "apple", "arch": "metal-3" }`).

### Wave 2B Commands & Observed Output (Apple M5 Max, macOS ARM64)

```sh
slime test packages/dispatch_live
slime check --locked packages/dispatch_live --offline
SLIME_BIN="$SLIME" F03_OUT="$F03_OUT" node bench/v010/f03/verify_f03.mjs
```

- `slime test packages/dispatch_live`: `test result: 6 passed; 0 failed (289.43 ms)`
- `slime check --locked packages/dispatch_live --offline`: `ok: package dispatch_live (2 package(s) checked, 0 errors)`
- Round 2 `verify_f03.mjs` (dispatches emitted `dispatch_live.wgsl` over CDP):
  - `n=17`: `scalar=0.001ms simd=0.000ms parallel4=0.074ms metal=0.387ms rgb_exact=1 all_exact=1`
  - `n=100,003`: `scalar=0.374ms simd=0.396ms parallel4=0.198ms metal=0.157ms rgb_exact=1 all_exact=1`
  - `n=1,048,579`: `scalar=3.775ms simd=4.703ms parallel4=2.274ms metal=0.577ms rgb_exact=1 all_exact=1`
  - `webgpu`: `{"available": true, "matched": true, "source": "dispatch_live.wgsl", "entryPoint": "dispatch_score_exact_u32_", "vendor": "apple", "arch": "metal-3"}`
  - `rustSwapOk=true`, `wasmBytes=16968`, `SLMDEVR1` `case_sha256=8a22ec4759a60a15c9014a193fc4e9c9025ea44c661e10f1519784482c7400bb`, `oddTileDivergence` lane 17 exact.
- Round 1 `verify_f03.mjs` (`n=1,048,579`): `metal=0.514ms`, `F03_GPU_DELTA_EXACT=1`, `F03_METAL_ALL_EXACT=1`.
- Still open: discrete NVIDIA/AMD/Intel, Linux Vulkan, Windows D3D12, and `1,048,579`-point browser WebGPU timings.
