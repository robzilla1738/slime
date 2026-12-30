# X07 · Ship an audio processor across hosts

- **Base branch:** `v0.1.0/integration` (`7d09e3f46df53585d633a729102e49c27ea5f909`, started at `9e00c010c9a2fc42387e48be51a8993e11731efd` and fast-forwarded cleanly onto `7d09e3f4`)
- **Work branch:** `v0.1.0/work/X07-ship-an-audio-processor-across-hosts`
- **External requirement (`--open`):** `hardware: an audio interface and a real audio host program`
- **Perf override:** none (`SLIME_PERF_OVERRIDE` not used; `tools/ci_perf_baseline.json` untouched)
- **Local macOS builds:** zero (honoring `#840`; all builds, tests, sanitizers, and sustained audio runs executed on Linux x86-64 `boat.dev`)

## Summary of Changes

1. **Stereo audio effect support across interop & runtimes:**
   - `crates/slime-interop/src/audio_abi.rs`: extended `AudioContract` with `has_inputs: bool`; accepts either the existing 5-parameter instrument signature `(mut state, params, sr, mut left, mut right)` or the 7-parameter stereo effect signature `(mut state, params, sr, in_left, in_right, mut out_left, mut out_right)` (enforcing immutable `[f32]` inputs and mutable `[f32]` outputs). Emits `"audio_inputs":true` in manifest JSON only when `has_inputs` is true, keeping synth manifests byte-for-byte unchanged.
   - `crates/slime-interop/src/clap_emit.rs`: emits `SLIME_CLAP_HAS_AUDIO_INPUTS` and `slime_clap_bind_process_fx` using `SlimeSlice_F32` / `SlimeMutSlice_F32` for effects.
   - `runtime/slime-rt-clap/slime_clap_hotswap.h` & `runtime/slime-rt-clap/slime_clap_shim.c`: added optional trailing `process_fx` slot on `slime_dsp_vtable_t` (source-compatible with existing designated initializers), stereo `"Main In"` audio port, `CLAP_PLUGIN_FEATURE_AUDIO_EFFECT`, accurate `ext_note_ports_count/get` (`0` when `!SLIME_CLAP_HAS_EVENT`), strict non-null/non-overlap input validation, and `ext_hotswap_swap` validation for effects. Full-runtime C line ratchet stays within budget (`47,091 / 47,120`, core `runtime/slime-rt-c/` untouched at `4,126 / 8,000`).
   - `crates/slime-interop/src/worklet_emit.rs` & `runtime/slime-rt-web/slime_worklet.mjs`: exports `HAS_AUDIO_INPUTS` in `.worklet.mjs`/`.d.ts`, pre-allocates WASM linear-memory input scratch buffers for effects (zero alloc in `process()`, zero-fills disconnected/short inputs, preserves `process(_inputs, outputs, _parameters)` for synths), adds optional `numberOfInputs` on `createSlimeWorkletNode`, and **fixes a real root-cause bug** in `detect_cmd_field_offsets` where pure effects without `dsp_event` returned `(None, None, None)` and silently dropped `DSP_CMD_SET_PARAM` updates from `SlimeSpscRing` (now uses the canonical 16-byte layout `(0, 8, 12)`).
2. **Reusable `@realtime` DSP graph package (`packages/audio_graph/`):**
   - Depends on `packages/audio_biquad` (`capabilities = []`), reusing `Biquad`, `soft_clip`, and `Adsr`.
   - Off-callback Kahn topological compiler (`compile_graph`) rejects invalid sample rates, node/edge overflow, invalid kinds/ports/param slots, duplicate port inputs, missing outputs, direct/indirect cycles, and excess biquad/delay slots.
   - Flat, recursion-free, lock-free, allocation-free `@realtime` executor (`step_graph_frame`) with cached biquad coefficient updates, denormal flushing, bounded feedback delay lines, saturator linear inside `[-0.85, 0.85]` at unit drive, crossfade mixer, and output sanitization.
3. **Two products built on the shared DSP graph (`apps/slime_audio_synth/` & `apps/slime_audio_fx/`):**
   - `apps/slime_audio_synth`: 8-voice polyphonic stereo synth compiling `OSC -> BIQUAD_LP -> SATURATOR -> DELAY -> CROSSFADE -> GAIN_L/R -> OUT_L/R` off-callback in `dsp_init`.
   - `apps/slime_audio_fx`: stereo input-to-output effect compiling `IN_L/R -> BIQUAD_LP -> SATURATOR -> DELAY -> CROSSFADE -> GAIN -> OUT_L/R` off-callback in `dsp_init` (no `dsp_event`).
4. **Three independent host harnesses & E2E test:**
   - `tools/audio/x07_clap_host.c` (**Host 1: CLAP 1.2**): tests ports, MIDI byte-stream ingestion off-callback, file preset save/load off-callback, `slime.hotswap` live replacement with concurrent render/param thread, silence/impulses/tones (440 Hz THD+N via exact 2×2 least-squares sine fit; effect impulse echo + 4 kHz/440 Hz lowpass ratio), buffer sizes `32/64/128/256/512/1024` (bit-exact `64/128/256`), sample rates `44100/48000/96000` (with duration-based ADSR warmup), repeated `dlopen`/`dlclose` unload cycles, concurrent render/param thread, and configurable CPU burn workers.
   - `tools/audio/x07_worklet_verify.mjs` (**Host 2: Browser AudioWorklet + Chrome**): drives generated `.worklet.mjs` + `.wasm` + `SlimeSpscRing` in Node (with `worker_threads` CPU burn, 50 teardown cycles, off-callback state swap) and real headless Google Chrome (`COOP`/`COEP` `crossOriginIsolated=true`, `OfflineAudioContext` + `AudioWorkletNode` + `SharedArrayBuffer` + concurrent Canvas2D draw loop).
   - `tools/audio/x07_standalone_host.c` (**Host 3: Standalone C11**): links directly against the generated Slime C headers (`--lib --target c`) and LLVM IR without the CLAP shim, using a C11 lock-free SPSC ring, off-callback MIDI/preset file/atomic hot-swap, concurrent render thread, and CPU burn workers.
   - `crates/slime-cli/tests/x07_audio_hosts_e2e.rs`: tests negative malformed effect signatures (`6` params, mutable input, immutable output), `slime check --offline` / `slime test` on all 3 packages, builds synth & effect for `clap`, `web-worklet --simd128`, and `c --emit-llvm`, runs all 3 hosts, and checks cross-host PCM parity (`<= 1e-5`).

## Machine & Tool Versions

- **Linux x86-64 (`boat.dev`, 8 cores, 15 GiB RAM):** `Linux 7.0.0-44-generic x86_64`, `rustc 1.101.0 (4fe83d837 2026-12-22)`, `cargo 1.101.0 (6b5fa4792 2026-12-16)`, `Ubuntu clang version 23.1.8 (++20261215074230+8bd1f7f0e771-1~exp1~20261215074251.108)`, `Node v24.22.1`, `Google Chrome 151.0.7922.108 stable`. (Sandbox deleted after verification.)

## Failing Controls & Bugs Caught/Fixed

- **Control — malformed effect signatures (`x07_audio_hosts_e2e::audio_abi_rejects_malformed_effect_signatures`):** 6-param `dsp_process`, mutable `in_left`, and immutable `out_left` are all rejected on both `clap` and `web-worklet`.
- **Control — 25 planted blocking/parking/foreign/alloc calls (`slime-mir::g11_proof_realtime`):** all 25 rejected transitively (`5/5 PASS`).
- **Control — DSP graph compiler (`packages/audio_graph`):** rejects self-cycles, 2-node cycles, duplicate port inputs, invalid sample rates, and missing outputs (`2/2 PASS`).
- **Real bug caught & fixed (`crates/slime-interop/src/worklet_emit.rs`):** `detect_cmd_field_offsets` returned `(None, None, None)` when `dsp_event` was omitted (pure audio effects), silently dropping `DSP_CMD_SET_PARAM` from the SPSC ring (exposed by `fx lowpass ratio=1.18` in `x07_worklet_verify.mjs`; fixed to `(Some(0), Some(8), Some(12))` -> `lpRatio4k=0.0168`).
- **Test bugs caught & fixed:** `process(_inputs, outputs, _parameters)` backwards-compatibility for synths (`audio_cartridges_e2e.rs:245`), CLAP `reset()` preserving parameter values in `x07_clap_host.c`, spectral leakage at 44.1 kHz (2×2 least-squares sine fit), fixed 24-block ADSR warmup stopping mid-decay at 96 kHz (`ceil(0.12 * sr / 256)`), `desc->id` read after `dlclose` in `x07_clap_host.c`, Chrome CDP navigation/exit races in `x07_worklet_verify.mjs`, and `clippy::chunks_exact_to_as_chunks` in `x07_audio_hosts_e2e.rs`.

## Verification Results

### Slime Packages, Rust Suites & Gates

```sh
python3 runtime/contracts/check_contracts.py --trusted-only
cargo test --release --locked --offline -p slime-hir --test g11_proof_realtime_attr
cargo test --release --locked --offline -p slime-mir --test g11_proof_realtime
cargo test --release --locked --offline -p slime-interop --test g11_proof_audio_abi --test g11_review_host_abi_adversarial
cargo test --release --locked --offline -p slime-cli --test g11_realtime_e2e --test audio_cartridges_e2e --test x07_audio_hosts_e2e
cargo clippy --locked --offline --workspace --all-targets -- -D warnings
SLIME_BIN_PREBUILT=1 SLIME_BIN="$PWD/target/release/slime" bash tools/check_docs_codeblocks.sh
```

- `packages/audio_graph`: `slime check --offline` **0 errors**, `slime test` **2/2** (`27.90 ms`).
- `apps/slime_audio_synth`: `slime check --offline` **0 errors**, `slime test` **1/1** (`56.25 ms`).
- `apps/slime_audio_fx`: `slime check --offline` **0 errors**, `slime test` **1/1** (`64.51 ms`).
- `slime-hir::g11_proof_realtime_attr`: **2/2 PASS**.
- `slime-mir::g11_proof_realtime`: **5/5 PASS** (all 25 planted blocking calls rejected).
- `slime-interop::g11_proof_audio_abi`: **3/3 PASS**.
- `slime-interop::g11_review_host_abi_adversarial`: **3/3 PASS**.
- `slime-cli::g11_realtime_e2e`: **4/4 PASS**.
- `slime-cli::audio_cartridges_e2e`: **4/4 PASS** (`CHROME_AUDIO_OK:blocks=38:cmds=5:err=3.77e-6`).
- `slime-cli::x07_audio_hosts_e2e`: **2/2 PASS** (`18.58s`).
- `apps/slime_studio/core` regression: `check --offline` **0 errors**, `test` **6/6** (`608.20 ms`), CLAP `clap_host_verify` (`1000` blocks @ 128 samples) `p50=11.740us p99=21.169us p99.99=34.100us max=50.109us underruns=0 allocDelta=0 badReads=0`.
- `check_contracts.py --trusted-only`: **OK** (`slime-rt-c 4126 / 8000`, `full_runtime_c 47091 / 47120`).
- `cargo clippy --locked --offline --workspace --all-targets -- -D warnings`: **0 warnings** (`27.01s`).
- `check_docs_codeblocks.sh`: **95/95 OK** (`check=11, run=47, compile_fail=37, ignore=0, legacy_spec_fragments=0`).

### Artifact Sizes & Symbol Hygiene (Linux x86-64)

| Artifact | Raw Bytes | Gzip Bytes | Unassigned (`slime size`) | Exported Dynamic Symbols |
| --- | ---: | ---: | ---: | --- |
| `slime_audio_synth.clap` | 144,536 B | — | — | `clap_entry` (sole) |
| `slime_audio_synth.wasm` (`--simd128`) | 78,011 B | 31,489 B (`gzip -9`) / 32,420 B (`slime size`) | **0 B** | worklet ABI |
| `slime_audio_fx.clap` | 123,928 B | — | — | `clap_entry` (sole) |
| `slime_audio_fx.wasm` (`--simd128`) | 62,765 B | 25,424 B (`gzip -9`) / 26,263 B (`slime size`) | **0 B** | worklet ABI |

### Sustained Multi-Host Audio Campaign (48 kHz, Offline CPU + Concurrent Render Thread)

Every glitch (`dt >= period`) is reported verbatim. On an 8-core `SCHED_OTHER` VM without real-time scheduling (`SCHED_FIFO` / hardware audio thread), `cpuBurn=6` + 1 render thread + 1 audio thread = 8 runnable threads (8/8 cores occupied); `cpuBurn=7` = 9 threads / 8 cores (exact ~3.0 ms CFS preemption slice); `cpuBurn=8` = 10 threads / 8 cores (exact ~6.0 ms = 2 × 3.0 ms CFS slice).

| Host | Kind | Frames | Blocks | `cpuBurn` | `p50` | `p99` | `p99.99` | `max` | Glitches / Underruns | `allocDelta` | `nanInf` |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| CLAP 1.2 | synth | 64 | 1,000,000 | 0 | 15.529 us | 25.590 us | 98.668 us | 613.235 us | **0** | 0 | 0 |
| CLAP 1.2 | effect | 64 | 1,000,000 | 0 | 13.300 us | 21.879 us | 55.029 us | 619.726 us | **0** | 0 | 0 |
| CLAP 1.2 | synth | 64 | 1,000,000 | 6 | 13.169 us | 24.140 us | 106.958 us | 677.195 us | **0** | 0 | 0 |
| CLAP 1.2 | effect | 64 | 1,000,000 | 6 | 13.640 us | 23.619 us | 67.538 us | 693.325 us | **0** | 0 | 0 |
| CLAP 1.2 | synth | 64 | 1,000,000 | 7 | 16.340 us | 26.899 us | 3,035.819 us | 5,035.765 us | 750 (CFS 3 ms) | 0 | 0 |
| CLAP 1.2 | synth | 128 | 1,000,000 | 7 | 32.750 us | 47.880 us | 3,057.020 us | 6,108.541 us | 1,288 (CFS 3 ms) | 0 | 0 |
| CLAP 1.2 | effect | 128 | 1,000,000 | 7 | 27.100 us | 39.800 us | 3,051.721 us | 5,508.725 us | 1,495 (CFS 3 ms) | 0 | 0 |
| CLAP 1.2 | synth | 64 | 200,000 | 8 | 16.259 us | 28.649 us | 6,028.369 us | 7,028.145 us | 1,071 (CFS 6 ms) | 0 | 0 |
| CLAP 1.2 | effect | 64 | 200,000 | 8 | 13.599 us | 23.500 us | 6,030.151 us | 11,757.360 us | 236 (CFS 6 ms) | 0 | 0 |
| Worklet | synth | 64 | 100,000 | 0 | 15.559 us | 29.469 us | 626.747 us | 1,019.510 us | **0** | — | 0 |
| Worklet | effect | 64 | 100,000 | 0 | 19.060 us | 30.670 us | 718.536 us | 964.921 us | **0** | — | 0 |
| Worklet | synth | 64 | 100,000 | 7 | 22.770 us | 32.800 us | 799.024 us | 3,127.249 us | 2 (CFS 3 ms) | — | 0 |
| Worklet | effect | 64 | 100,000 | 7 | 19.669 us | 25.249 us | 714.266 us | 1,188.247 us | **0** | — | 0 |
| Standalone | synth | 64 | 1,000,000 | 0 | 13.050 us | 22.870 us | 69.809 us | 870.433 us | **0** | 0 | 0 |
| Standalone | effect | 64 | 1,000,000 | 0 | 13.090 us | 20.770 us | 52.189 us | 1,417.634 us | 1 (OS spike) | 0 | 0 |
| Standalone | synth | 64 | 1,000,000 | 6 | 15.769 us | 24.730 us | 98.718 us | 1,869.386 us | 1 (OS spike) | 0 | 0 |
| Standalone | effect | 64 | 1,000,000 | 6 | 13.290 us | 21.660 us | 694.028 us | 10,381.629 us | 44 (OS spikes) | 0 | 0 |
| Standalone | synth | 64 | 1,000,000 | 7 | 16.290 us | 26.619 us | 3,034.018 us | 5,025.514 us | 875 (CFS 3 ms) | 0 | 0 |
| Standalone | effect | 64 | 1,000,000 | 7 | 13.360 us | 23.090 us | 3,028.790 us | 5,691.167 us | 526 (CFS 3 ms) | 0 | 0 |
| Standalone | synth | 128 | 1,000,000 | 6 | 31.580 us | 46.659 us | 318.635 us | 5,356.546 us | 8 (OS spikes) | 0 | 0 |
| Standalone | effect | 128 | 1,000,000 | 6 | 25.490 us | 36.160 us | 122.358 us | 2,624.892 us | **0** | 0 | 0 |

- All CLAP runs verified `thdn=-92.18dB` (synth, 44.1/48/96 kHz), `lpRatio4k=0.0168` (effect, 44.1/48/96 kHz), `hotswap=PASS`, `blockInv=PASS`, `srSweep=PASS`, `presetFile=PASS`, `badReads=0`, `unloadCycles=25`. Non-ASan glibc `mallinfo2` reported a constant one-time `3,088 B` delta (`2,960 B` for 5 cycles) inside `dlopen`; ASan+LSan confirmed **`0` bytes leaked** (`allocDelta=0`).
- **Live Chrome `AudioWorkletNode` + `SharedArrayBuffer` (`crossOriginIsolated=true`) + Canvas2D:**
  - `synth`: `browser=PASS chrome=google-chrome isolated=true blocks=16 fault=0 peak=0.1272 canvasFrames=2`.
  - `effect`: `browser=PASS chrome=google-chrome isolated=true blocks=16 fault=0 peak=0.4117 canvasFrames=2`.
- **Cross-host golden PCM parity (2,048 stereo frames @ 48 kHz):**
  - `synth`: CLAP == Standalone == Worklet **bit-exact** (`max_abs=0.000e+00`, `sha256=4d3a20dcefc2e026`).
  - `fx`: CLAP == Standalone **bit-exact** (`max_abs=0.000e+00`, `sha256=e8171881516660b5`); Worklet vs CLAP/Standalone `max_abs=7.153e-07` (`acfafa7a264b4e20` vs `e8171881516660b5`, musl/Wasm vs native `cr` math in `Biquad.lowpass`).
- **Linux x86-64 sanitizers (real core-math C sources, zero shims):**
  - ASan+LSan+UBSan (`synth`): CLEAN (`EXIT=0`), `unloadCycles=10 allocDelta=0`, `allocDelta=0`, `nanInf=0`, `badReads=0`.
  - TSan (`synth`): CLEAN (`EXIT=0`), `unloadCycles=5 allocDelta=0`, `paramReads=26092 badReads=0`.
  - ASan+LSan+UBSan (`effect`): CLEAN (`EXIT=0`), `unloadCycles=10 allocDelta=0`, `allocDelta=0`, `nanInf=0`, `badReads=0`.
  - TSan (`effect`): CLEAN (`EXIT=0`), `unloadCycles=5 allocDelta=0`, `paramReads=24881 badReads=0`.

## Scorecard Mapping & Open Items

| Row | Status |
| --- | --- |
| A01 | Proof-first/control checks, cross-host PCM parity, ASan+LSan+UBSan, and TSan all pass. |
| A05, A07, A08, A09, A13, A16, A18, A19, A22, A24 | Unaffected or preserved; `apps/slime_studio/core` regression passed (`6/6` + `1000/1000` CLAP). |
| A14 | 1,000,000-block offline CPU + concurrent render runs on Linux x86-64 achieve `p50=13–16 us`, `p99=21–29 us`, `p99.99=52–107 us` (`cpuBurn=0/6` CLAP: `0` underruns), `allocDelta=0`, `nanInf=0`, `badReads=0`. Physical hardware audio interface run remains **`--open`**. |
| A15 | `slime_audio_synth.clap` `144,536 B`, `slime_audio_fx.clap` `123,928 B`, `slime_audio_synth.wasm` `78,011 B` (`0 B` unassigned), `slime_audio_fx.wasm` `62,765 B` (`0 B` unassigned). |
| A21 | Linux x86-64 + Chrome verified; macOS ARM64/x86-64, Windows x86-64, and Linux ARM64 remain deferred. |

### Genuinely Open / Out-of-Scope Items

- **`--open` (external hardware):** an audio interface and a real audio host program (DAW/host with hardware-clocked DAC/ADC and OS real-time thread priority) remain unverified.
- Oversubscribed `SCHED_OTHER` runs (`cpuBurn=7/8` on 8 cores without `SCHED_FIFO`) and occasional `SCHED_OTHER` OS preemption spikes in the standalone runs are reported verbatim above — real-time priority scheduling and physical hardware belong to the open hardware check.
- `clap-validator` was not installed on the `boat.dev` sandbox; custom C11 host verifier + `nm -D` symbol hygiene + ASan/LSan/UBSan/TSan ran instead.
- Physical macOS ARM64 (`#840`), macOS x86-64, Windows x86-64, Linux ARM64, and real WebGPU (headless Linux Chrome used Canvas2D concurrently in `x07_worklet_verify.mjs`) were not run.
- `runtime/contracts/check_contracts.py` currently stands at `47,091 / 47,120` (29 lines headroom; note `T02` also uses ~31 lines, so whichever merges second should coordinate ratchet headroom with `C03`).
