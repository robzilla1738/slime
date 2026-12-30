# G04 Evidence — Give Wasm a Complete Execution Path

- **Order:** `G04` (`v0.1.0/work/G04-give-wasm-a-complete-execution-path`)
- **Base integration:** `03bd65e1` (`origin/v0.1.0/integration`, after S03 PR #86, G01 PR #89, D03 PR #88)
- **Proof-first commit:** `4bb81990` (`runtime/slime-rt-web/test_g04_proof.mjs` — 3 passed, 10 failed on unmodified base)
- **Machine:** macOS ARM64 (Apple Silicon)
- **Tool versions:** `rustc 1.100.1`, `cargo 1.100.1`, `node v26.15.1`, `Google Chrome 159.0.8154.113`, `Firefox Nightly 162.0`, `Safari 27.3.1` (`safaridriver` present; automation blocked without user-enabled Remote Automation), `esbuild 0.25.12` (read-only existing `node_modules`)

## Summary of Changes

All changes stay strictly inside claimed paths (`runtime/slime-rt-web`, `docs/v0.1.0/evidence/orders/G04`):

1. **Stale view after guest `memory.grow()` + exact growth accounting (`runtime/slime-rt-web/slime_compute.mjs`)**
   - Refresh `bytes = new Uint8Array(memory.buffer)` whenever `bytes.buffer !== memory.buffer` after every `run(count, ...pointers)` step and before `output.set(...)`, eliminating detached-view errors after guest `memory.grow()`.
   - Track `lastBytes` as an integer instead of reading `.byteLength` from a detached `ArrayBuffer`, fixing `memoryGrownBytes` reporting (`327680` -> exact `131072` for two 64 KiB grows).
   - Enforce optional `maxMemoryBytes` and expose live `memoryStats()` via `loadStats`.
2. **Input/output detachment & multi-chunk atomicity (`runtime/slime-rt-web/slime_compute.mjs`, `slime_adaptive.mjs`, `slime_workers.mjs`, `slime_host.mjs`)**
   - Explicitly reject already-detached `ArrayBuffer` inputs/outputs even at `count === 0` (`TypeError: ... buffer is detached`).
   - Run all `cpuKernel` chunks synchronously before yielding once (`await Promise.resolve()`), keeping `busy` observable across the initial turn while eliminating mid-flight input detachment corruption and partial writes on multi-chunk calls.
   - Check output/input detachment on async WebGPU multi-chunk and readback paths before copying.
3. **Streaming Wasm compilation & download limits (`slime_compute.mjs`, `slime_workers.mjs`, `slime_adaptive.mjs`, `slime_host.mjs`, `slime_jspi.mjs`)**
   - Added `loadStreamingCompute(name, options)` and streaming `WebAssembly.compileStreaming` via a byte-counting `TransformStream` for eligible HTTP(S) `application/wasm` responses.
   - Preserve exact `SLIME_COMPUTE_BUDGET` errors when Chrome V8 wraps stream errors by storing `limitErr` outside the `TransformStream` and calling `ctrl.error(limitErr)`.
   - Clean buffered fallback for non-`application/wasm` MIME types, `file://`, and runtimes lacking `compileStreaming`; explicit refusal when `loadMode: "streaming"` is pinned and streaming is illegal.
   - Report `{ downloadBytes, transferMode, streaming, compileMs, startupMs }` on `loadStats` / `stats`.
4. **Cross-origin capability checks & shared typed views (`slime_compute.mjs`, `slime_workers.mjs`, `slime_worker.mjs`, `slime_host.mjs`)**
   - Added `probeWebCapabilities()` reporting `crossOriginIsolated`, `isSecureContext`, `fileOrigin`, `offlineSingleFile`, `sharedArrayBuffer`, `atomics`, `atomicsWaitAsync`, `sharedMemory`, `isolatedSharedViews`, `simd128`, `streaming`, `workers`, `webgpu`, and `jspi`.
   - Added opt-in `shared: true` worker mode backed by one `SharedArrayBuffer` (disjoint input/output partitions, `Atomics.store`/`Atomics.load` completion flags, `transferBytes: 0` over `postMessage`), gated by `crossOriginIsolated` in browsers so non-isolated and `file://` contexts refuse explicitly.
   - Preserved default unshared rejection semantics so existing `web_compute.mjs` and `web_workers.mjs` checks pass unchanged.
   - Extended `SlimeLinearMemory.columnView` to cover `i8`, `u16`, `i16`, `i64`, and `u64` with alignment checks, and extended `liveView` with `isDetached`, `byteOffset`, `subarray`, and `snapshot`.
5. **Worker protocol hardening & startup accounting (`slime_workers.mjs`, `slime_worker.mjs`)**
   - Added monotonic request `id` correlation rejecting mismatched/duplicate/spurious replies and non-object messages, preserving the first error (`if (!failure) failure = error`), exposing `stats` (`workers`, `startupMs`, `workerSpawnMs`, `compileMs`, `downloadBytes`, `transferMode`, `streaming`, `shared`) and `lastRun` (`transferBytes`, `shared`, `startupMs`, `downloadBytes`, `transferMode`), and supporting `workerSource` Blob-URL startup with revocation on `destroy()`.
6. **Explicit route pinning (`slime_compute.mjs`, `slime_adaptive.mjs`, `slime_simd.mjs`)**
   - `loadCompute` now supports `backend: "auto" | "cpu" | "scalar" | "simd" | "workers" | "gpu"` and `loadMode: "auto" | "streaming" | "buffered"`.
   - `loadAdaptiveCompute` preserves `options.backend` rejection and adds `pin: "auto" | "cpu" | "scalar" | "simd" | "workers" | "gpu"` with explicit refusal (no silent fallback) when the pinned route is unavailable or over budget.
7. **Browser suspension (JSPI) & bidirectional TS declarations (`slime_jspi.mjs`, `slime_jspi.d.mts`, `slime_host.d.mts`, updated `slime_*.d.mts`)**
   - Added zero-dependency `slime_jspi.mjs` (`supportsJspi`, `wrapSuspendingImport`, `wrapPromisingExport`, `loadSuspendingWasm`).
   - Added `slime_host.d.mts` and `slime_jspi.d.mts` and updated `slime_compute.d.mts`, `slime_simd.d.mts`, `slime_workers.d.mts`, and `slime_adaptive.d.mts`.
8. **Minified release runtime (`slime_compute.min.mjs`)**
   - Rebuilt via `tools/compute-runtime/build.mjs` (`esbuild 0.25.12`), passing inline + module linking check and the `< 60%` size gate (`14539 / 25728 = 0.5651`).

## Proof-First Verification (Before vs After)

### Base (`03bd65e1`, proof commit `4bb81990`)

```sh
node runtime/slime-rt-web/test_g04_proof.mjs
```

Result: **3 passed, 10 failed** (exit 1):
- PASS: `control: cpuKernel copies values without guest memory.grow`
- FAIL: `G04-1` (`Cannot perform Construct on a detached ArrayBuffer` after guest `memory.grow()`)
- PASS: `G04-2a` (V8 threw detached `TypeError` on `new Uint8Array`)
- FAIL: `G04-2b` (`Cannot perform Construct on a detached ArrayBuffer` mid-flight multi-chunk detach)
- FAIL: `G04-2c` (`Unsupported columnView type: i8`)
- FAIL: `G04-3a` (`missing loadStreamingCompute export`)
- FAIL: `G04-3b` (`loadSlimeWasm(Response)` called `compileStreaming` 0 times instead of 1)
- FAIL: `G04-4a` (`missing probeWebCapabilities export`)
- FAIL: `G04-4b` (`pool.stats` undefined)
- FAIL: `G04-5` (duplicate worker reply silently accepted — missing expected rejection)
- PASS: `control: loadCompute backend=cpu works`
- FAIL: `G04-6` (`Expected cpu, gpu or auto`)
- FAIL: `G04-7` (`missing runtime/slime-rt-web/slime_jspi.mjs`)

### After Fixes

```sh
node runtime/slime-rt-web/test_g04_proof.mjs
node runtime/slime-rt-web/self_test.mjs
node runtime/slime-rt-web/test_app_bundle.mjs
```

Results:
- `test_g04_proof.mjs`: **13 passed, 0 failed** (including exact `memoryGrowthCount === 2`, `memoryGrownBytes === 131072`, mismatched `id` immediate reject, duplicate reply pool poison reject, JSPI `41`, streaming + non-wasm MIME fallback, shared workers `transferBytes === 0`, pinning `scalar`/`simd`/`workers`).
- `self_test.mjs`: **all passed** (`minimal embedded wasm 55 B raw / 74 B gzip`, `TrapSite formatting`, `clang wasm32 kernel 1185 B raw / 670 B gzip`).
- `test_app_bundle.mjs`: **all passed** (`--release 67065 B / 19370 B gz` vs `--dev 79918 B`, well under A15 `1,000,000 B` raw and A13 `50,000 B` gz).
- Note: `test_mesh.mjs` and `test_gltf.mjs` require the optional external npm package `webgpu` (not installed in this environment).

## Real-Browser Matrix (`runtime/slime-rt-web/test_g04_browsers.mjs`)

```sh
node runtime/slime-rt-web/test_g04_browsers.mjs
```

| Context | Result | `crossOriginIsolated` | Shared Workers | JSPI | WebGPU | `memGrown` | `streamBytes` | `workerStartupMs` |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| Chrome 159 isolated (COOP/COEP) | PASS | `true` | PASS (`transferBytes=0`) | PASS (`41`) | available (`apple`) | `131072` | `276` | `6.05 ms` |
| Chrome 159 non-isolated HTTP | PASS | `false` | refused (`crossOriginIsolated`) | PASS (`41`) | available (`apple`) | `131072` | `276` | `6.70 ms` |
| Chrome 159 offline `file://` | PASS | `false` | refused (`crossOriginIsolated`) | n/a (inline probe) | available | exact | refused (`file://`) | `0` (no worker) |
| Firefox Nightly 162 isolated | PASS | `true` | PASS (`transferBytes=0`) | PASS (`41`) | unavailable | `131072` | `276` | `28.58 ms` |
| Firefox Nightly 162 non-isolated | PASS | `false` | refused (`crossOriginIsolated`) | PASS (`41`) | unavailable | `131072` | `276` | `42.00 ms` |

`bundle_web.mjs --release` single-file HTML size check inside `chromeFileOpen`: `64664 B raw / 18045 B gz` (`63.148 KiB raw / 17.622 KiB gz`).

## Real Compiler-Generated Slime E2E (7 Routes + Chrome WebGPU)

Compiled a real Slime library (`Padded`, `adjust`, `drive`, `@export("mul") pub fn scale`) with:

```sh
slime build maps.slime --lib --target web --release --emit-compute --simd128 --out out
```

- Artifact sizes: `maps.wasm` = `1133 B`, `maps.compute.mjs` = `16758 B`, `maps.compute.auto.mjs` = `30638 B`, `maps.compute.workers.mjs` = `16568 B`, `maps.compute.worker.mjs` = `1574 B`, `slime_host.<sha>.mjs` = `45244 B`.
- **Node v26 (6 routes, `n = 67`):** `scalar`, `simd`, `workers`, `sharedWorkers` (`transferBytes: 0`), `streaming` (`downloadBytes: 1133`), `adaptivePinnedSimd` (`backend: "simd"`, `reason: "pinned route"`) — all bit-identical. `workerStartupMs: 12.80 ms`, `sharedStartupMs: 6.96 ms`, `streamCompileMs: 2.41 ms`.
- **Chrome 159 COOP/COEP + Apple Metal WebGPU (7 routes, `n = 1025`):** `scalar`, `simd`, `streaming` (`1133 B`), `workers` (`startupMs: 30.63 ms`), `sharedWorkers` (`startupMs: 12.13 ms`, `transferBytes: 0`), `gpu` (`vendor: "apple"`), `adaptivePinnedGpu` (`reason: "pinned route"`, `gpuMs: 1.37 ms`) — all bit-identical.

## Artifact Size Delta (Before -> After)

| File | Raw bytes | Gzip-9 bytes |
| --- | --- | --- |
| `slime_compute.mjs` | `15298 -> 25728` (`+10430`) | `4751 -> 7438` (`+2687`) |
| `slime_compute.min.mjs` | `8335 -> 14539` (`+6204`, ratio `0.5651 < 0.6000`) | `3677 -> 5762` (`+2085`) |
| `slime_compute.d.mts` | `1968 -> 3568` (`+1600`) | `801 -> 1230` (`+429`) |
| `slime_simd.mjs` | `1250 -> 1410` (`+160`) | `676 -> 747` (`+71`) |
| `slime_simd.d.mts` | `383 -> 474` (`+91`) | `266 -> 304` (`+38`) |
| `slime_worker.mjs` | `817 -> 1524` (`+707`) | `429 -> 648` (`+219`) |
| `slime_workers.mjs` | `7338 -> 15749` (`+8411`) | `2524 -> 4539` (`+2015`) |
| `slime_workers.d.mts` | `1055 -> 1814` (`+759`) | `470 -> 641` (`+171`) |
| `slime_adaptive.mjs` | `24792 -> 29772` (`+4980`) | `7492 -> 8614` (`+1122`) |
| `slime_adaptive.d.mts` | `5510 -> 6316` (`+806`) | `1795 -> 2024` (`+229`) |
| `slime_host.mjs` | `40720 -> 45244` (`+4524`) | `10807 -> 11845` (`+1038`) |
| `slime_host.d.mts` | NEW `6245` | `1695` |
| `slime_jspi.mjs` | NEW `5796` | `1870` |
| `slime_jspi.d.mts` | NEW `1167` | `456` |

Zero Rust source files were modified, so compiler binary size (`compiler_bytes`), `hello`, `dispatch`, `order_service`, and `shop` binaries are unaffected (`0.000%`).

## Rust & Workspace Gates

```sh
cargo test --locked -p slime-cli --test web_semantics
cargo test --locked -p slime-cli --test web_compute
cargo clippy --locked --workspace --all-targets -- -D warnings
bash tools/check_docs_codeblocks.sh
python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
git diff --check
```

- `web_semantics`: **9 passed, 0 failed**.
- `web_compute`: **3 passed, 1 pre-existing base failure** (`chrome_result_handles_launch_failures`, `reject_non_web_compute`, `explicit_simd_runs_vector_body_and_scalar_tail` PASS; `web_workers.mjs` inside `compute_loader_is_opt_in_and_preserves_library_exports` PASSES all 445 lines; failure is at `web_compute.mjs:200` `convert.canStep === true` because the unmodified Rust/LLVM pipeline on `origin/v0.1.0/integration` lowers both `struct Input { x: f32 }` and `struct Output { x: f32 }` to `%struct.S1` in `maps.ll:173` — unrelated to G04's JS runtime files).
- `cargo clippy --locked --workspace --all-targets -- -D warnings`: **exit 0** (0 crate warnings; pre-existing macOS `rust-objcopy` missing `libLLVM.dylib` build-script strip warning).
- `bash tools/check_docs_codeblocks.sh`: **OK: verified 94 slime code blocks** (`check=11, run=46, compile_fail=37, ignore=0, legacy_spec_fragments=0`).
- `swarm.py verify --against origin/v0.1.0/integration`: **clean** (177 work orders, 45 gates, 28 inherited tickets).
- `git diff --check`: **clean**.

## Open / External Items & Disclosed Pre-Existing Issues

- **Open (`--open` on accept):**
  - `hardware: an iPhone or a Mac for Safari` (physical iOS Safari + macOS Safari automation: `safaridriver -p 44449` refused connections because Safari Remote Automation is disabled on this host and system settings must not be modified; Playwright WebKit IPC module and `tsc` are not installed here).
- **Disclosed pre-existing issues (outside G04 writes):**
  - `crates/slime-cli/tests/web_compute.rs` (`compute_loader_is_opt_in_and_preserves_library_exports`) fails at `web_compute.mjs:200` because `struct Input { x: f32 }` and `struct Output { x: f32 }` both emit as `%struct.S1` on `origin/v0.1.0/integration` (`maps.ll:173`), making `convert.canStep` `true` in `crates/slime-cli/src/compute.rs:100`.
  - Firefox Nightly 162 headless reports `navigator.gpu` present (`caps.webgpu: true`) but `requestAdapter()` returns `null` (`available: false`).
  - `runtime/slime-rt-web/test_mesh.mjs` and `test_gltf.mjs` depend on the optional external npm package `webgpu`.
  - Downstream scorecard gates referenced by `G04.md` (`A10`, `A11`, `A12`, `A13`, `A14`, `A15`, `A19`) are partially verified here (A15/A13 bundle and Wasm size ceilings hold); full multi-app/Y02/X06 measurements belong to those downstream orders.
