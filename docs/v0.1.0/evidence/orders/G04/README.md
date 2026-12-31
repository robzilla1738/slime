# G04 Evidence — Give Wasm a Complete Execution Path

- **Order:** `G04` (`v0.1.0/work/G04-give-wasm-a-complete-execution-path`)
- **Base integration:** `03bd65e1` (`origin/v0.1.0/integration`, after S03 PR #86, G01 PR #89, D03 PR #88)
- **Proof-first commit:** `4bb81990` (`runtime/slime-rt-web/test_g04_proof.mjs` — 3 passed, 10 failed on unmodified base)
- **Round 1 PR:** `#91` (`45413929`, returned in `#472` with 11 defects + 2 minors — all fixed in Round 2 below)
- **Machine:** macOS ARM64 (Apple Silicon)
- **Tool versions:** `rustc 1.100.1`, `cargo 1.100.1`, `node v26.15.1`, `Google Chrome 159.0.8154.113`, `Firefox Nightly 162.0`, `Safari 27.3.1` (`safaridriver` present; automation blocked without user-enabled Remote Automation), `esbuild 0.25.12` (read-only existing `node_modules`)

## Summary of Changes

All changes stay strictly inside claimed paths (`runtime/slime-rt-web`, `docs/v0.1.0/evidence/orders/G04`):

1. **Stale view after guest `memory.grow()` + exact growth accounting (`runtime/slime-rt-web/slime_compute.mjs`)**
   - Refresh `bytes = new Uint8Array(memory.buffer)` whenever `bytes.buffer !== memory.buffer` after every `run(count, ...pointers)` step and before `output.set(...)`, eliminating detached-view errors after guest `memory.grow()`.
   - Track `lastBytes` as an integer instead of reading `.byteLength` from a detached `ArrayBuffer`, fixing `memoryGrownBytes` reporting (`327680` -> exact `131072` for two 64 KiB grows).
   - Enforce optional `maxMemoryBytes` and expose live `memoryStats()` via `loadStats`.
2. **Input/output detachment & multi-chunk atomicity (`slime_compute.mjs`, `slime_adaptive.mjs`, `slime_workers.mjs`, `slime_host.mjs`)**
   - Explicitly reject already-detached `ArrayBuffer` inputs/outputs even at `count === 0` (`TypeError: ... buffer is detached`).
   - Run all `cpuKernel` chunks synchronously (including tiled calls via `runStepsTiled`) before yielding once (`await Promise.resolve()`), keeping `busy` observable across the initial turn while eliminating mid-flight input detachment corruption and partial writes with `snapshotBytes === 0` under `objective: "memory"`.
   - Check detachment for **both** uniform and storage inputs before each GPU chunk and check output detachment before readback copy.
3. **Streaming Wasm compilation & download limits (`slime_compute.mjs`, `slime_workers.mjs`, `slime_adaptive.mjs`, `slime_host.mjs`, `slime_jspi.mjs`)**
   - Added `loadStreamingCompute(name, options)` and streaming `WebAssembly.compileStreaming` via a byte-counting `TransformStream` for eligible HTTP(S) `application/wasm` responses.
   - Preserve exact `SLIME_COMPUTE_BUDGET` errors when Chrome V8 wraps stream errors by storing `limitErr` outside the `TransformStream` and calling `ctrl.error(limitErr)`.
   - Clean buffered fallback for non-`application/wasm` MIME types, `file://`, and runtimes lacking `compileStreaming`; explicit refusal when `loadMode: "streaming"` is pinned on `Uint8Array`, `ArrayBuffer`, `WebAssembly.Module`, non-wasm MIME, or `file://`.
   - Note on `loadStats.downloadBytes`: counts the exact `.wasm` artifact bytes streamed/buffered/read by the loader (separate from companion `.mjs`/worker/`.wgsl` assets; full single-file bundle size is measured by `tools/bundle_web.mjs`).
4. **Cross-origin capability checks & shared typed views (`slime_compute.mjs`, `slime_workers.mjs`, `slime_worker.mjs`, `slime_host.mjs`)**
   - Added `probeWebCapabilities()` reporting `crossOriginIsolated`, `isSecureContext`, `fileOrigin`, `offlineSingleFile`, `sharedArrayBuffer`, `atomics`, `atomicsWaitAsync`, `sharedMemory`, `isolatedSharedViews`, `simd128`, `streaming`, `workers`, `webgpu`, and `jspi`.
   - Added opt-in `shared: true` worker mode backed by one `SharedArrayBuffer` (disjoint input/output partitions, `Atomics.store`/`Atomics.load` completion flags, `transferBytes: 0` over `postMessage`), gated by `crossOriginIsolated` in browsers so non-isolated and `file://` contexts refuse explicitly.
   - Preserved default unshared rejection semantics so existing `web_compute.mjs` and `web_workers.mjs` checks pass unchanged.
   - Extended `SlimeLinearMemory.columnView` to cover `i8`, `u16`, `i16`, `i64`, and `u64` with alignment checks, and extended `liveView` with `isDetached`, `byteOffset`, `subarray`, and `snapshot`.
5. **Worker protocol hardening & startup accounting (`slime_workers.mjs`, `slime_worker.mjs`)**
   - Added monotonic request `id` correlation rejecting **missing (`undefined`)**, mismatched, duplicate, and spurious replies plus non-object messages; clear `pending` synchronously before `current.resolve(message)` and reject `current.reject(failure)` directly on worker error payloads (no hang); preserve the first error (`if (!failure) failure = error`); expose `stats` and `lastRun` startup/download/transfer accounting; support `workerSource` Blob-URL startup with revocation on `destroy()`.
6. **Explicit route pinning & adaptive reliability (`slime_compute.mjs`, `slime_adaptive.mjs`, `slime_simd.mjs`)**
   - `loadCompute` accepts `backend: "auto" | "cpu" | "scalar" | "simd" | "workers" | "gpu"` and `loadMode: "auto" | "streaming" | "buffered"`.
   - `loadAdaptiveCompute` preserves `options.backend` rejection, adds `pin`, compiles any one-shot `options.response` once (shared across CPU, SIMD, worker, and GPU probes), forwards `workerSource`, `workerUrl`, `maxDownloadBytes`, and `loadMode` (`compiledHere ? "auto" : loadMode` after streaming into a `WebAssembly.Module`), and falls back to calibrated candidates or `eligible[0]` (`"cpu"`) when a cold GPU probe fails.
7. **Host bounds/trap safety (`slime_host.mjs`)**
   - `SlimeLinearMemory.checkRange` rejects `NaN`, `Infinity`, fractional, and negative offsets/lengths with `SLIME_TRAP.BOUNDS`.
   - `createSlimeImports` `readMsg(ptr, len)` rejects non-safe-integer or negative `len` with `SLIME_TRAP.BOUNDS` and converts `ptr >>> 0`.
   - `SlimeLinearMemory.alloc` checks `ptr === 0 && size > 0` (`SLIME_TRAP.OOM`) before `checkRange(ptr, size)`.
   - `mountWebGPU` invokes `stepExport` and `renderExport` via `invoke(...)` so `__slime_trap_code` decodes into `SlimeTrapError`.
8. **Browser suspension (JSPI) & bidirectional TS declarations (`slime_jspi.mjs`, `slime_jspi.d.mts`, `slime_host.d.mts`, updated `slime_*.d.mts`)**
   - Added zero-dependency `slime_jspi.mjs` (`supportsJspi`, `wrapSuspendingImport`, `wrapPromisingExport`, `loadSuspendingWasm`), validating `options.suspending` is an `Array` or `Set` (rejecting strings).
   - Added `slime_host.d.mts` and `slime_jspi.d.mts` and updated `slime_compute.d.mts` (including overloaded `loadCompute` and `WorkerComputeLike` matching `WorkerCompute`), `slime_simd.d.mts`, `slime_workers.d.mts`, and `slime_adaptive.d.mts`.
9. **Minified release runtime (`slime_compute.min.mjs`)**
   - Rebuilt via `tools/compute-runtime/build.mjs` (`esbuild 0.25.12`), passing inline + module linking check and the `< 60%` size gate (`14849 / 26239 = 0.5659`).

## Round 2 Fixes for `#472`

1. `slime_adaptive.mjs` `runTiled` mid-flight detach: routes tiled CPU runs synchronously through `cpu.runStepsTiled(plan.chunk, ...)` with `snapshotBytes === 0` (`G04-R2-1` PASS).
2. `slime_adaptive.mjs` one-shot `options.response` double-read: compiles `options.response` once into a shared `WebAssembly.Module` (`G04-R2-2` PASS).
3. `slime_workers.mjs` missing request `id` + synchronous clear + worker error hang: rejects `message.id !== pending.id` unconditionally, clears `pending` synchronously before `current.resolve`, and rejects `current.reject(failure)` directly on worker errors (`G04-R2-3` PASS, `G04-R2-10` PASS, `web_workers.mjs` 445 lines PASS in 5.58s).
4. Pinned `loadMode: "streaming"` rejects `Uint8Array`, `ArrayBuffer`, and `WebAssembly.Module` across all 5 loaders (`G04-R2-4` PASS).
5. `slime_compute.mjs` GPU multi-chunk checks uniform input detachment before `if (args[j].uniform)` (`G04-R2-8` PASS).
6. `slime_adaptive.mjs` forwards `workerSource`, `workerUrl`, `loadMode`, and `maxDownloadBytes` (`G04-R2-5` PASS).
7. `slime_host.mjs` `checkRange` / `readMsg` validation (`G04-R2-6` PASS).
8. `slime_host.mjs` `alloc` reports `SLIME_TRAP.OOM` before `checkRange(0, size)` (`G04-R2-6` PASS).
9. `slime_host.mjs` `mountWebGPU` invokes `stepExport`/`renderExport` via `invoke(...)` (`G04-R2-6` PASS).
10. `slime_jspi.mjs` requires `options.suspending` to be `Array` or `Set` (`G04-R2-7` PASS).
11. `slime_compute.d.mts` defines `WorkerComputeLike` and overloads `loadCompute` cleanly.
12. Minor: cold GPU probe fallback in `slime_adaptive.mjs` selects calibrated winner or `eligible[0]` (`"cpu"`) (`G04-R2-9` PASS); `loadStats.downloadBytes` scope documented above.

## Proof-First Verification (Before vs After)

### Base (`03bd65e1`, proof commit `4bb81990`)

```sh
node runtime/slime-rt-web/test_g04_proof.mjs
```

Result: **3 passed, 10 failed** (exit 1).

### After Round 2 Fixes

```sh
node runtime/slime-rt-web/test_g04_proof.mjs
node runtime/slime-rt-web/self_test.mjs
node runtime/slime-rt-web/test_app_bundle.mjs
```

- `test_g04_proof.mjs`: **23 passed, 0 failed**.
- `self_test.mjs`: **all passed** (`minimal embedded wasm 55 B raw / 74 B gzip`, `TrapSite formatting`, `clang wasm32 kernel 1185 B raw / 670 B gzip`).
- `test_app_bundle.mjs`: **all passed** (`--release 67791 B / 19454 B gz` vs `--dev 80644 B`, well under A15 `1,000,000 B` raw and A13 `50,000 B` gz).

## Real-Browser Matrix (`runtime/slime-rt-web/test_g04_browsers.mjs`)

```sh
node runtime/slime-rt-web/test_g04_browsers.mjs
```

| Context | Result | `crossOriginIsolated` | Shared Workers | JSPI | WebGPU | `memGrown` | `streamBytes` |
| --- | --- | --- | --- | --- | --- | --- | --- |
| Chrome 159 isolated (COOP/COEP) | PASS | `true` | PASS (`transferBytes=0`) | PASS (`41`) | available (`apple`) | `131072` | `276` |
| Chrome 159 non-isolated HTTP | PASS | `false` | refused (`crossOriginIsolated`) | PASS (`41`) | available (`apple`) | `131072` | `276` |
| Chrome 159 offline `file://` | PASS | `false` | refused (`crossOriginIsolated`) | n/a (inline probe) | available | exact | refused (`file://`) |
| Firefox Nightly 162 isolated | PASS | `true` | PASS (`transferBytes=0`) | PASS (`41`) | unavailable | `131072` | `276` |
| Firefox Nightly 162 non-isolated | PASS | `false` | refused (`crossOriginIsolated`) | PASS (`41`) | unavailable | `131072` | `276` |

## Real Compiler-Generated Slime E2E (Round 1, unchanged codegen)

```sh
slime build maps.slime --lib --target web --release --emit-compute --simd128 --out out
```

- `maps.wasm` = `1133 B`.
- Node v26 (6 routes, `n = 67`): `scalar`, `simd`, `workers` (`startupMs: 12.80 ms`), `sharedWorkers` (`startupMs: 6.96 ms`, `transferBytes: 0`), `streaming` (`downloadBytes: 1133`, `compileMs: 2.41 ms`), `adaptivePinnedSimd` — all bit-identical.
- Chrome 159 COOP/COEP + Apple Metal WebGPU (7 routes, `n = 1025`): `scalar`, `simd`, `streaming` (`1133 B`), `workers` (`startupMs: 30.63 ms`), `sharedWorkers` (`startupMs: 12.13 ms`, `transferBytes: 0`), `gpu` (`vendor: "apple"`), `adaptivePinnedGpu` (`reason: "pinned route"`, `gpuMs: 1.37 ms`) — all bit-identical.

## Artifact Size Delta (Base `03bd65e1` -> Round 2)

| File | Raw bytes | Gzip-9 bytes |
| --- | --- | --- |
| `slime_compute.mjs` | `15298 -> 26239` (`+10941`) | `4751 -> 7518` (`+2767`) |
| `slime_compute.min.mjs` | `8335 -> 14849` (`+6514`, ratio `0.5659 < 0.6000`) | `3677 -> 5860` (`+2183`) |
| `slime_compute.d.mts` | `1968 -> 4699` (`+2731`) | `801 -> 1428` (`+627`) |
| `slime_simd.mjs` | `1250 -> 1410` (`+160`) | `676 -> 747` (`+71`) |
| `slime_simd.d.mts` | `383 -> 474` (`+91`) | `266 -> 304` (`+38`) |
| `slime_worker.mjs` | `817 -> 1524` (`+707`) | `429 -> 648` (`+219`) |
| `slime_workers.mjs` | `7338 -> 16052` (`+8714`) | `2524 -> 4572` (`+2048`) |
| `slime_workers.d.mts` | `1055 -> 1814` (`+759`) | `470 -> 641` (`+171`) |
| `slime_adaptive.mjs` | `24792 -> 30476` (`+5684`) | `7492 -> 8759` (`+1267`) |
| `slime_adaptive.d.mts` | `5510 -> 6316` (`+806`) | `1795 -> 2024` (`+229`) |
| `slime_host.mjs` | `40720 -> 45970` (`+5250`) | `10807 -> 11937` (`+1130`) |
| `slime_host.d.mts` | NEW `6245` | `1695` |
| `slime_jspi.mjs` | NEW `6388` | `1966` |
| `slime_jspi.d.mts` | NEW `1189` | `465` |

Zero Rust files were modified, so compiler binary size (`compiler_bytes`), `hello`, `dispatch`, `order_service`, and `shop` are unchanged (`0.000%`).

## Rust & Workspace Gates

```sh
cargo test --locked -p slime-cli --test web_compute
cargo test --locked -p slime-cli --test web_semantics
cargo clippy --locked --workspace --all-targets -- -D warnings
bash tools/check_docs_codeblocks.sh
python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
git diff --check
```

- `web_compute` (Round 2): **3 passed, 1 pre-existing base failure** (`chrome_result_handles_launch_failures`, `reject_non_web_compute`, `explicit_simd_runs_vector_body_and_scalar_tail` PASS; all 445 lines of `web_workers.mjs` PASS in `5.58s`; `web_compute.mjs:200` failed on base `03bd65e1` because `Input` and `Output` both emitted as `%struct.S1` — **subsequently fixed by `80c6c390` `share_generic_bodies_for_hir` and verified `4/4 PASS` below**).
- `web_semantics` (Round 2): **9 passed, 0 failed** (re-run below).
- `cargo clippy --locked --workspace --all-targets -- -D warnings` (zero Rust files touched): **exit 0** (0 crate warnings).
- `bash tools/check_docs_codeblocks.sh`: **OK: verified 94 slime code blocks** (`check=11, run=46, compile_fail=37, ignore=0, legacy_spec_fragments=0`).
- `swarm.py verify --against origin/v0.1.0/integration`: **clean** (177 work orders, 45 gates, 28 inherited tickets).
- `git diff --check`: **clean**.

## Open / External Items & Disclosed Pre-Existing Issues

- **Open (`--open` on accept):**
  - `hardware: an iPhone or a Mac for Safari` (`safaridriver -p 44449` refused connections because Safari Remote Automation is disabled on this host and system settings must not be modified; Playwright WebKit IPC module and `tsc` are not installed here).
- **Disclosed pre-existing issues (outside G04 writes):**
  - `crates/slime-cli/tests/web_compute.rs` (`compute_loader_is_opt_in_and_preserves_library_exports`) — **CLOSED** (fixed by `80c6c390`, verified `4/4 PASS` on `dcf92ece` below).
  - Firefox Nightly 162 headless reports `navigator.gpu` present (`caps.webgpu: true`) but `requestAdapter()` returns `null` (`available: false`).
  - `runtime/slime-rt-web/test_mesh.mjs` and `test_gltf.mjs` depend on the optional external npm package `webgpu`.
  - Full TypeScript type-checking of `slime_*.d.mts` requires `tsc` (absent locally and on E2B; export parity & delimiter balance verified by `test_g04_dts_and_safari.mjs`).
  - Downstream scorecard gates referenced by `G04.md` (`A10`, `A11`, `A12`, `A13`, `A14`, `A15`, `A19`) belong to their respective downstream orders (`Y02`/`X06`/`G07`).

## Agent-Addressable Closure Follow-Up (off `dcf92ece`)

- **Branch:** `v0.1.0/fix/g04-closure` (zero Rust/C changes).
- **Changes:**
  1. `runtime/slime-rt-web/slime_host.d.mts`: added missing `TrapReport` interface and `formatTrapReport` declaration matching `slime_host.mjs:206-265` (was the sole export mismatch across all 7 `slime_*.d.mts` modules).
  2. `runtime/slime-rt-web/test_g04_browsers.mjs`: added opt-in W3C WebDriver Safari support (`--safari`, `--safaridriver <path>`, `--safaridriver-url <url>`, exported `runSafariWebDriverSession`) driving isolated + non-isolated HTTP runs with guaranteed `DELETE /session/:id` and driver teardown, plus an actionable error hint when Remote Automation is disabled. (Safari `file://` automation remains manual on physical Mac/iPhone hardware.)
  3. `runtime/slime-rt-web/test_g04_dts_and_safari.mjs`: zero-dependency check verifying balanced delimiters and 1:1 runtime export parity across all 7 `slime_*.d.mts` files plus 3 mock W3C WebDriver lifecycle tests (happy path, disabled Remote Automation error, session deletion on timeout).
- **Verified (zero Mac Cargo / `boat.dev`):**
  - **Local macOS (`node v26.15.1`):** `test_g04_dts_and_safari.mjs` **PASS** (`7/7` `.d.mts`, `3/3` WebDriver mock); `test_g04_proof.mjs` **23/23 PASS**; `self_test.mjs` **PASS**.
  - **E2B `slime-linux-x64-v2` (`ij8oz96n8nm7ief1hjazn`, `E2B_EXIT=0`, auto-killed):** `test_g04_dts_and_safari.mjs` **PASS**; `self_test.mjs` **PASS**; `test_app_bundle.mjs` **PASS** (`--release 72072 B / 20583 B gz` vs `--dev 84925 B`); `cargo test --locked -p slime-cli --test web_compute` **4/4 PASS** (confirming `80c6c390` resolved the `Input`/`Output` `%struct.S1` collision); `web_semantics` **9/9 PASS**. *(On E2B `node v22.24.0`, `test_g04_proof.mjs` ran `19/23` on `ig1rju0tbxc6ozc23qux0` with the 4 failures solely because Node 22 lacks WebAssembly JSPI, and `tsc` is absent on both macOS and E2B.)*
- **Still external / unrun:** physical Mac/iPhone Safari execution (`safaridriver` requires user-enabled Remote Automation), `tsc` type-checking, and optional `webgpu` npm tests (`test_mesh.mjs`, `test_gltf.mjs`).
