# Slime Studio

**[Play it at slimelang.org](https://slimelang.org/demos/studio.html)**

Flagship v0.4 Engine Cartridge proof (`docs/v0.4-roadmap.md`, Ticket 14): one shared `.slime` core (`apps/slime_studio/core/`) powering three shipping targets from a single locked package revision (`slime_studio_core`, SHA-256 `b4aa26da9ae377731402dfce8484c9836751507c969dbef0b2ed86ca8cb32ddd`).

## Architecture

- **`core/src/main.slime`** — 100% of core logic:
  - Polyphonic 8-voice 48 kHz `@no_alloc` synthesizer (4 waveforms, ADSR envelopes, resonant 2-pole SVF low-pass filter, tempo-synced LFO, soft saturator linear at unit drive, denormal flush).
  - SDF/vector scene state (`table<SdfNode>` + `columns<StudioParticle>` with disjoint `project(...)` updates & `retain_mut` tested in `slime test`, plus flat `@no_alloc` arenas for real-time exports).
  - Deterministic command-log undo/redo/time-scrubbing tape (`studio_undo`, `studio_redo`, `studio_scrub`).
  - Canonical little-endian fixed-point binary preset codec (`STUD` magic, version 1, FNV-1a checksum, `360 B`).
  - `@gpu(vertex|fragment|compute)` shaders compiled through Naga 24 to WGSL, MSL, HLSL, and SPIR-V (`InstanceQuad.pad` pruned automatically, reducing active row stride from `48 B` to `44 B`).
- **`web/`** — Single-file offline WebGPU + `AudioWorklet` app (`dist/slime_studio.html`, Canvas2D fallback when WebGPU unavailable, `SharedArrayBuffer` SPSC ring when cross-origin-isolated with offline `ScriptProcessorNode` fallback).
- **`macos/`** — Native ARM64 Swift + Metal 3 + AppKit host embedding `SlimeStudioCore.xcframework` and Naga-compiled MSL shaders with zero raw pointer arithmetic (`--verify --duration 60` or `--duration 1800`).
- **`clap/`** — Real-time CLAP 1.2 audio plugin (`slime_studio_core.clap`) verified by `clap-validator 0.4.1` and a strict C11 host harness (`clap_host_verify.c`).

## One-Command Build & Verify

```bash
# Default: 60s macOS 120 Hz / 48 kHz zero-alloc soak, cleans temp build outputs
bash apps/slime_studio/verify_all.sh

# Full 30-minute soak (keeping artifacts for inspection)
KEEP_ARTIFACTS=1 DURATION=1800 bash apps/slime_studio/verify_all.sh
```

## Local-file audio in v0.0.6 development

Run `node tools/build_showcase.mjs` from the repository root and open `target/showcase/Studio.html`. The 57,748-byte gzip build includes the WebAssembly core and both worklet paths. The current gzip budget is 100,000 bytes. The hosted modes keep blob URLs. For a downloaded file, the page embeds the processor as a data URL, with the entry script authorized by a build-time SHA-256 digest.

`node bench/v06/showcase/offline.mjs` blocks network access in Chrome and exercises both the racer and the synth. The [browser trace summary](../../bench/v06/showcase/apple-m5-max-offline.json) covers all four waveforms, a gain change on each, WebGPU rendering and the MessagePort worklet. The browser reported zero underruns over 6.9875 seconds of playback statistics. Among 2,992 worklet calls, the longest took 338 µs against a 2,667 µs render quantum. This short headless measurement excludes physical device latency. The existing native soak and bit-exact checks remain separate.

## Live edits in browser development builds

From the repository root, build a baseline with the local release compiler.
Use the first command for shader edits and the second to include live DSP.

```fish
bash apps/slime_studio/web/build_web.sh
env STUDIO_LIVE_DSP=1 bash apps/slime_studio/web/build_web.sh
```

Serve `apps/slime_studio/web/dist/` from a local server and open
`/slime_studio.html?dev=1` in Chrome. For DSP, use a loopback origin with
`Cross-Origin-Opener-Policy: same-origin` and
`Cross-Origin-Embedder-Policy: require-corp`. Start audio and check that
the status reads **48 kHz · Live DSP** before applying a candidate.

Edit a copy of the Studio core package and compile it offline. The edited
copy needs a refreshed package lock.

```fish
target/release/slime build /path/to/edited-core --lib --target web-worklet --release --offline --simd128 --emit-shaders --out /path/to/candidate
```

Use `window.slimeStudioDev` in DevTools or local developer tooling. Pass
the contents of local files, for example using `File.text()` and
`File.arrayBuffer()` on files selected in a browser picker. Studio's
content security policy blocks fetching the artifacts from the page.

| Operation | Browser API |
|---|---|
| Apply a shader or restore the bundled shader | `await slimeStudioDev.applyShader(wgslText)` with the contents of `slime_studio_core.wgsl`, or `await slimeStudioDev.restoreShader()` |
| Apply DSP or restore the bundled DSP code | `await slimeStudioDev.applyDsp(wasmBytes, manifest)` with the bytes of `slime_studio_core.wasm` and the parsed `slime_studio_core.worklet.manifest.json` from the same build, or `await slimeStudioDev.restoreDsp()` |
| Apply a coordinated shader and DSP edit | `await slimeStudioDev.applyStudio({wgsl, wasmBytes, manifest})` with all three artifacts from the same build |
| Roll back or restore both artifacts | `await slimeStudioDev.rollbackStudio()` returns to the pair active before the last coordinated edit. `await slimeStudioDev.restoreStudio()` restores the bundled pair. Both retain live state. |
| Inspect DSP playback | `slimeStudioDev.dspStats()` reports consumed blocks, buffering, generation, underruns, dropped commands and faults |
| Retry WebGPU recovery | `await slimeStudioDev.retryWebGpu()` retries a failed graphics recovery and reports whether WebGPU is ready |

Shader edits require WebGPU and the existing Studio entry points and
pipeline layout. The replacement is staged and submitted at a draw
boundary. A compile or pipeline error keeps the active shader.

DSP accepts trusted compiler output with a matching worklet ABI manifest
and matching WebAssembly import and export names and kinds. The worker
copies the live state and parameters into the candidate at a 128-frame
block boundary. A candidate that traps in its first block returns
`accepted: false` and the current DSP renders
that block. An incompatible build rejects with a restart requirement.
Restoring the bundled code retains the current state. A fault in
already-active DSP requires stopping and restarting audio. The dev mode
uses a six-block PCM buffer, equivalent to 16 ms at 48 kHz. Native hosts,
the offline file and nonisolated audio use their existing paths.

A coordinated edit needs WebGPU and a running Live DSP session. Studio
validates the pipeline before trying the candidate DSP block. A rejected
shader, incompatible DSP ABI or trapping candidate leaves the running
pair in place. For a successful edit, the first frame submitted after
the worklet takes the new DSP generation uses the new shader. This orders
the browser submissions across the audio and draw boundaries. Physical
audio and display presentation have their own latencies. Only one live
edit can be in progress, including standalone shader and DSP edits.

After WebGPU device loss, Studio pauses drawing while it requests a new
device and rebuilds the last active shader and its buffers. The scene,
audio session and rollback pair stay live. New shader edits require a
ready device. If automatic recovery fails, graphics stay unavailable
until a device becomes available on retry.

Run the browser checks with a stable compiler binary.

```fish
node bench/v06/studio-live.mjs target/release/slime
node bench/v06/studio-dsp-live.mjs target/release/slime
node bench/v06/studio-dsp-live.mjs target/release/slime --coordinated
node bench/v06/studio-dsp-live.mjs target/release/slime --device-loss
node bench/v06/studio-dsp-live.mjs target/release/slime --soak 500
```

The soak holds a voice in one browser session, alternates 500 valid
paired edits with 500 trapping candidates and destroys the GPU device
every 25 pairs. It compares playback probes against direct Wasm renders
and checks the canvas after each attempt. The capture under `target/`
includes audio callback continuity, ring underruns, silent rendered
blocks, command drops, queue depth and live buffer counts. Page and DSP
Worker heaps are sampled during playback and after forced GC outside
the continuity window, with the same active and rollback artifacts at
both endpoints. Browser RSS sums the process tree and may count
shared pages more than once. These measurements describe browser playback
and app-tracked buffers. They exclude physical audio output, driver
memory accounting and simultaneous audio/display presentation.
The [archived macOS ARM64 runs](../../bench/v06/conformance/mac-studio-soak.json.gz)
include the matching-artifact capture and two earlier measurements.

## Verified Results (Apple M5 Max, `6483059` + `forall` preset test)

| Target | Artifact | Raw Bytes | Gzip Bytes | Budget | Unassigned |
| :--- | :--- | ---: | ---: | :--- | ---: |
| Web (`--target web --simd128`) | `slime_studio_core.wasm` | 31,034 B | 15,072 B | `< 240 KiB` | 0 B |
| Web Worklet (`--target web-worklet --simd128`) | `slime_studio_core.wasm` | 34,932 B | 16,462 B | `< 240 KiB` | 0 B |
| Face 1 (single-file HTML) | `dist/slime_studio.html` | 126,224 B | 41,373 B | `< 500,000 B` raw / `< 180,000 B` gz | — |
| Face 2 (`--target swift`) | `libslime_studio_core.o` | 20,688 B | — | `< 250,000 B` | 0 B |
| Face 3 (`--target clap`) | `Contents/MacOS/slime_studio_core` | 52,848 B | — | `< 250,000 B` | 0 B |

- **`slime test apps/slime_studio/core`**: 6 passed, 0 failed (`440.29 ms`, incl. `forall` preset round-trip & clamping invariants; release `.wasm` stays bit-for-bit identical at `31,034 B`, SHA-256 `8ce2b3857eb6bce0...`).
- **`clap-validator 0.4.1`**: `44 tests run, 35 passed, 0 failed, 0 warnings, 9 skipped`.
- **CLAP C11 host**: `params=8`, `stateBytes=640`, state save/load bit-exact, `mallocBlocksDelta=0`.
- **Audio THD+N (440 Hz pure sine @ 48 kHz)**: `-98.06 dB` (`fund=0.18328`), block-size `64/128/256` bit-exact.
- **Cross-face Golden PCM (2,048 stereo frames @ 48 kHz)**:
  - Swift vs CLAP: **bit-exact** (`0` ULP, `sha256=970fd08184a977b3`).
  - Web vs Swift / CLAP: `max_abs=5.960e-08` (`10` ULP max, bundled musl vs Darwin libm `sinf`/`powf`).
- **Cross-face Pixels (WebGPU vs Metal 3, `640x360` RGBA8Unorm)**: **bit-exact** (`MAE=0.0000/255`, `max_diff=0`, `100.000%` within 2 LSB).
- **macOS 60s real-time soak (`7,200` ticks @ 120 Hz / 48 kHz)**: `missed=0`, `mallocBlocksDelta=-1`, `p50=11.1 us`, `p95=22.7 us`, `p99=52.2 us`, `max=1094.1 us` (budget `8333.3 us`). Post-fix clean pre-Metal 3s soak (`verify_all.sh` default `DURATION=3`): `missed=0`, `mallocBlocksDelta=0`, `mallocBytesDelta=0`, `p50=6.6 us`, `p95=20.1 us`, `p99=24.7 us`, `max=32.2 us` (`0.39%` of `8333.3 us`).
- **Chrome headless verification**: WebGPU active, `crossOriginIsolated=true`, `AudioWorklet` + `SharedArrayBuffer` ring active (`peak=0.3772`, `blocks=16`, `cmds=9`), 0 console/page errors, responsive layout clean at `1280x800`, `390x844`, and `320x640`.

## Compiler/Interop Dogfood Findings

All three compiler/interop findings surfaced while building Slime Studio were resolved at `72290e4`:

1. **Resolved (`72290e4`) — `crates/slime-pkg/src/lockfile.rs` (`E0221`):** Multi-target lockfiles (`targets = ["native", "web"]`) let one committed `core/slime.lock` pass `--locked` across `web`, `web-worklet`, `swift`, and `clap`.
2. **Resolved (`72290e4`) — `crates/slime-interop/src/swift_emit.rs`:** `makeRenderPipelineDescriptor` reserves Metal buffer slots used by vertex-stage uniforms/storage (and Naga's slot `30`) so vertex attributes never collide with `[[buffer(0)]]`; `SlimeStudioHost.swift` uses the generated descriptor directly.
3. **Resolved (`72290e4`) — `crates/slime-interop/src/swift_emit.rs`:** Inline C-backed Swift structs wrap the C value struct directly with zero heap allocations on `inout` real-time calls.
4. **Minor DX note:** `f32.to_bits` is available; `f32.from_bits` is not exposed, so preset serialization uses canonical biased fixed-point `1e-4` encoding (NaN/Inf-free across all hosts).
