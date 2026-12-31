# X06 Evidence — Run Browser Games and Simulation Offline

- **Order:** `X06` (`v0.1.0/work/X06-run-browser-games-and-simulation-offline`)
- **Base integration:** `4f53d7fa` (`origin/v0.1.0/integration`)
- **Machine:** macOS `27.3.1` (`Darwin 27.3.0`, `arm64`, Apple M5 Max, Metal 3/4 integrated WebGPU adapter: `vendor="apple"`, `architecture="metal-3"`, `isFallbackAdapter=false`)
- **Tool versions:** `rustc 1.100.1 (20ddd0171 2026-11-25)`, `Homebrew clang version 23.1.8`, `Node v26.15.1`, `Python 3.15.3`, Google Chrome (headless CDP), Firefox Nightly `162.0.1`, Safari `27.3.1` (`safaridriver` installed; Remote Automation not enabled)
- **Runtime / compiler C edits:** None (`crates/`, `runtime/`, `Cargo.toml`, `Cargo.lock` untouched; zero `unsafe` code; zero personal paths; zero network calls at runtime)

## Before (Baseline on `4f53d7fa`)

On unmodified `origin/v0.1.0/integration` (`4f53d7fa`):

- **Orbit (`apps/orbit`) — FAIL:** `node apps/orbit/build.mjs target/x06-base-orbit` built (`55,121 B` raw / `18,600 B` gzip / `16,324 B` brotli), **but** both `verify_site.mjs --orbit` and `verify_telemetry.mjs` timed out waiting for `#cpu[aria-pressed]`. Capturing the browser console revealed a live startup regression introduced when `G04` re-minified `runtime/slime-rt-web/slime_compute.min.mjs`:
  ```text
  SyntaxError: Identifier '$' has already been declared
  ```
  `orbit.compute.mjs` declared top-level minified `const $=new Uint8Array(...)` in the same module scope as `apps/orbit/app.mjs` (`const $ = id => document.getElementById(id);`).
- **Orbit explicit profiles:** UI exposed only `CPU` and `GPU` (no explicit `WebGL2` profile switch or `logicalStep` counter).
- **Undertow (`apps/fluid`) — control PASS (`21,673 B` gzip):** `slime test apps/fluid/fluid.slime` (`1/1`), `node apps/fluid/build.mjs`, and `SLIME_REQUIRE_GPU=1 node apps/fluid/verify.mjs` all passed (`cpu driftPPM=-0.00392`, `gpu driftPPM=0.00009`, pixel parity `ink max=2 mean=0.000009`, `spin max=1`, `speed max=1`), **but** lacked a long-run stability soak across the 3,600-frame checkpoint boundary, explicit periodic-torus seam/corner stress checks against an independent float64 oracle, a non-finite negative control, and a live WebGPU `GPUDevice.destroy()` recovery test.
- **Raised bar `< 10 KB` compressed page:** no sub-10 KB interactive Slime offline page was built/verified alongside Orbit (`19.2 KB` gz) and Undertow (`21.7 KB` gz).

## Summary of Changes

Strictly inside claimed paths (`apps/orbit`, `apps/fluid`, `docs/v0.1.0/evidence/orders/X06`; `tools/bundle_web.mjs` tested unchanged):

1. **`apps/orbit/build.mjs`:**
   - Scoped `orbit.compute.mjs` inside an IIFE exposing only `{ loadCompute, probeWebCapabilities }` so minified runtime symbols (`$`, `Z`, `y`, etc.) can never collide with `app.mjs` or `resident.mjs`.
   - Added optional `--mini` output (`mini.html`), reusing the exact same compiled Slime `orbit.wasm` binary (`__slime_batch_0`, `739 B` raw / `431 B` gzip) and enforcing a strict `<= 10,000` gzip-byte budget.
2. **`apps/orbit/app.mjs` and `apps/orbit/index.html`:**
   - Added explicit `CPU`, `WebGL2`, and `GPU` profiles (`#webgl2` segmented button, `?profile=cpu|webgl2|webgpu`, `globalThis.orbitSetProfile`), failing closed on unknown profiles (`Unknown profile: <value>`).
   - Selecting `WebGL2` flushes pending GPU steps, destroys the active WebGPU device without triggering `recover()`, switches to Wasm CPU compute + `WebGL2RenderingContext`, disables `#compare`, and cleanly rejoins WebGPU when `#gpu` is clicked.
   - Added deterministic `logicalStep` counter (`simClockDt = 1/120`, reset on `#reset`, preserved across recovery/handoff) plus `profile`, `computeBackend`, `renderBackend`, and `assetBudgetGzip: 50000` in `globalThis.orbitTelemetry()` (keeping all existing fields intact).
3. **`apps/orbit/mini.mjs`:**
   - Minimal offline interactive Slime galaxy (`2,048` stars, pointer gravity, Pause/Play, Reset, fixed `1/120` s clock) powered by `orbit.wasm` in **`3,856 B` raw / `2,134 B` gzip / `1,819 B` brotli** (`4.7×` below the 10 KB compressed raised bar).
4. **`apps/orbit/verify_x06.mjs`:**
   - End-to-end offline Chrome verifier proving fail-closed `?profile=bogus`, explicit `?profile=webgl2`, WebGPU -> WebGL2 -> WebGPU rejoin with monotonic `logicalStep`, `mini.html` (`<= 10,000 B` gzip, real Wasm movement, Pause/Reset, zero network requests), and `tools/bundle_web.mjs` negative control (rejects `1,000 B` gzip cap with exit `1`, accepts `50,000 B` cap).
5. **`apps/fluid/verify_soak.mjs`:**
   - Independent float64 torus boundary-seam & corner verifier (`(0,0)`, `(255,0)`, `(0,159)`, `(255,159)`), **3,620-frame / 14,480-tick** long-run stability and mass-drift soak crossing Undertow's 3,600-frame checkpoint rollover, `NaN` non-finite fail-closed negative control, and live Chrome offline WebGPU `GPUDevice.destroy()` recovery test (zero lost logical frames).

## Exact Commands and Observed Results

```sh
cargo build --locked --offline --release -p slime-cli
SLIME_BIN="$PWD/target/release/slime" target/release/slime test apps/orbit/orbit.slime
SLIME_BIN="$PWD/target/release/slime" target/release/slime test apps/fluid/fluid.slime
SLIME_BIN="$PWD/target/release/slime" node apps/orbit/build.mjs target/x06-orbit --mini
SLIME_BIN="$PWD/target/release/slime" node apps/fluid/build.mjs target/x06-base-fluid
node runtime/slime-rt-web/test_app_bundle.mjs
env SLIME_REQUIRE_GPU=1 node crates/slime-wasm/tests/verify_site.mjs target/x06-orbit target/x06-orbit-shots --orbit
node apps/orbit/verify_telemetry.mjs target/x06-orbit
node apps/orbit/verify_x06.mjs target/x06-orbit
env SLIME_REQUIRE_GPU=1 node apps/fluid/verify.mjs target/x06-base-fluid
env SLIME_REQUIRE_GPU=1 node apps/fluid/verify_soak.mjs target/x06-base-fluid
env SLIME_REQUIRE_GPU=1 SLIME_ORBIT_SOAK=1 node crates/slime-wasm/tests/verify_site.mjs target/x06-orbit target/x06-orbit-shots --orbit
```

### Artifact Sizes and Budgets (after)

| Artifact | Raw | Gzip-9 | Brotli | Budget | Status |
| --- | ---: | ---: | ---: | ---: | --- |
| `orbit/orbit.wasm` | `739 B` | `431 B` | — | — | PASS |
| `orbit/index.html` (single-file offline) | `57,717 B` | `19,174 B` | `16,848 B` | `<= 50,000 B` gzip | PASS |
| `orbit/mini.html` (single-file offline) | `3,856 B` | `2,134 B` | `1,819 B` | `<= 10,000 B` gzip | PASS |
| `fluid/fluid.wasm` | `2,808 B` | `1,204 B` | — | — | PASS |
| `fluid/index.html` (single-file offline) | `73,647 B` | `21,673 B` | `18,210 B` | `<= 30,000 B` gzip | PASS |
| `tools/bundle_web.mjs` `--release` control | `71,996 B` | `20,365 B` | — | `<= 50,000 B` gzip | PASS (over-budget `1,000 B` cap rejected `exit 1`) |

### Key Verified Measurements (Chrome + Apple M5 Max Metal 3/4 WebGPU)

- **Orbit `slime test`:** `1 passed; 0 failed (11.43 ms)`.
- **Orbit `verify_site.mjs --orbit` (default):** PASS — offline `file://`, `1100×720` / `390×844` / `320×844` zero horizontal overflow, real `GPUDevice.destroy()` mid-play / paused / interrupted `mapAsync` / replacement setup / mid-129-step replay, CPU replay `max delta 0`, exact GPU rejoin, `Match · 100,003 stars · max Δ 0.00e+0`.
- **Orbit `verify_telemetry.mjs`:** PASS — `activeParticles: 100003`, `workgroupSize: 64`, `lastWorkgroupLanes: 35` (partial tail verified advancing), `allocations: 7` (steady delta `0`), `bytesReadBack: 0`, `extraCopies: 0`, steady **`frameMs p50=2.10 ms, p95=3.40 ms` (`<= 4 ms` raised bar), `p99=5.00 ms`**. Bidirectional GPU -> CPU (4 steps) -> GPU (4 steps) -> Compare `max Δ 0.00e+0` (`finalStats.frameMs p95=4.20 ms` incl. readbacks/switches).
- **Orbit `verify_x06.mjs`:** PASS — `?profile=bogus` rejected fail-closed; `?profile=webgl2` (`computeBackend: "cpu"`, `renderBackend: "webgl2"`, `hasGpu: false`, `p95=3.70 ms`, exact single-file request list); WebGPU -> WebGL2 -> WebGPU rejoin (`logicalStep: 7 -> 8`); `mini.html` (`2,134 B` gzip, `2048` stars, `dt=1/120`, real Wasm step `-0.007740 -> -0.003297`, Pause/Reset, zero network requests); `tools/bundle_web.mjs` negative control (`rejectedOverBudget: true`, `acceptedOkGzip: 19064`).
- **Orbit full 64 KiB soak (`SLIME_ORBIT_SOAK=1`, 8,192 steps):** PASS — `0` readbacks in first `4,096` steps, `1` checkpoint across `8,192` steps, same-adapter replay `400,012/400,012` exact binary32 lanes (`replayMs: 82.5 ms`, `mapMs: 0.60 ms`), **`energyDrift: 0.002045` (`0.205% <= 5%`)**, **`angularMomentumDrift: 0.00000962` (`0.00096% <= 0.1%`)**; CPU 4,096-step replay `elapsedMs: 1318 ms`, `delta: 0`, `400,012/400,012` exact lanes vs independent binary32 oracle; exact CPU-to-GPU upload + resumed GPU step.
- **Undertow `slime test`:** `1 passed; 0 failed (6.18 ms)`.
- **Undertow `verify.mjs`:** PASS — `cpu` (`workMs p50=4.60 ms p95=4.80 ms`, `popErr=4.34e-7`, `dyeErr=4.47e-6`, `driftPPM=-0.00392`), `gpu` (`workMs p50=1.40 ms p95=1.60 ms`, `fieldDownloadBytes=0`, `gpuToHost=12`, `popErr=4.59e-7`, `dyeErr=1.96e-6`, `driftPPM=0.000092`), compositor pixel parity (`ink max=2 mean=0.000009`, `spin max=1`, `speed max=1`), pointer drag + byte-exact replay, offline no-WebGPU fallback, request list exact (`[index.html, index.html]`).
- **Undertow `verify_soak.mjs`:** PASS —
  - Periodic torus seams & corners (`40` frames / `160` ticks vs float64 oracle): `peakDriftPPM: 0.00266`, `maxPopErr: 4.30e-7`, `maxDyeErr: 1.25e-6`.
  - Long-run soak (`3,620` frames / `14,480` ticks crossing the 3,600-frame checkpoint boundary, `17,186.5 ms`): **`peakDriftPPM: 0.0172` (`<< 50 ppm`)**, `minPop: 0.01632`, `minRho: 0.9359`, `maxRho: 1.1156`, `maxDye: 0.8731`, zero non-finite floats across all `409,600` components (checkpoints: `960: -0.001878`, `3840: -0.000176`, `7200: -0.011192`, `14400: 0.001378`, `14480: 0.000309` ppm).
  - Negative control: `nanDetected: true`.
  - Real Chrome WebGPU `GPUDevice.destroy()` recovery: `frameBefore: 13 -> frameAfter: 14` (zero lost frames), `driftPPM: -0.000089`, `"Replayed on CPU after WebGPU failed..."`, `#gpu.disabled === true`.

### Visual Quality Checks

- Chrome `orbit-1100.png` (`1100×720`): crisp spiral galaxy of `100,003` stars, `2.18 ms`, `61 fps`, clean `CPU | WebGL2 | GPU` segmented control group, `WebGPU · Slime kernel`.
- Chrome `orbit-320.png` (`320×844`): clean wrapped layout, zero overflow, `CPU · WebGPU adapter unavailable`, `0.76 ms`, `64 fps`.
- Firefox Nightly `162.0.1` offline `--headless --screenshot`:
  - `mini.html` rendered `2048 stars · step 1` cleanly (`94 KB` PNG).
  - `fluid/index.html` rendered `Undertow` frame 1 (`Ticks 4`, `0.000 ppm`, `8.00 ms work`, `21.677 kB gzip · complete file`, `GPU` enabled) cleanly (`637 KB` PNG).
  - `orbit/index.html` loaded the `CPU | WebGL2 | GPU` shell cleanly (`30 KB` PNG) at `Preparing simulation…` before Firefox's synchronous `--screenshot` capture exited prior to async WebGPU init.

## Open / External Items (Honest Status)

- **External (`plan.json`):** `hardware: a machine with a real GPU and three browsers` — full automated offline/WebGPU verification passed on **Google Chrome** (Apple M5 Max Metal 3/4). **Firefox Nightly `162.0.1`** rendered `mini.html` and `fluid/index.html` cleanly via `--headless --screenshot`, while full interactive Firefox assertion/WebGPU pass for Orbit, **Safari `27.3.1`** (`safaridriver` Remote Automation disabled; Playwright WebKit cache present on host without `playwright` runner), **discrete GPU / Windows / Linux**, and **slow physical phones/links** remain open.
- **Raised-bar note (A13/X06):** `Orbit` steady-state GPU p95 measured `3.40 ms` (`<= 4 ms`); `Orbit Mini` measured `2,134 B` gzip (`<= 10,000 B`). Full three-browser x three-site interactive verification (incl. Safari/WebKit and slow phones/links) remains tied to the external check above.
- **Non-scope:** `A05`/`A07`/`A08`/`A09`/`A14`/`A16`/`A18`/`A19`/`A21`/`A22`/`A24` fleet-wide qualification gates belong to their owning orders and release milestone runs.
