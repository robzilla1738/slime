# Slime Studio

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
