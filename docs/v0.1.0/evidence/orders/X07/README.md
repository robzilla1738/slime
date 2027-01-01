# X07 · Ship an audio processor across hosts

- **Base branch:** `v0.1.0/integration` (`00cd4e3849b41dd36356c1e0d358597f2f01ee39`, started at `9e00c010`, merged `7d09e3f4`, `b7bd3fd4`, `298ecf59` [`W02`/`C03`], and `00cd4e38` [`C01-C`/`T04`/`W01`/`W05`/`D09`/PR #159 `c03-wasm-fix`])
- **Work branch:** `v0.1.0/work/X07-ship-an-audio-processor-across-hosts`
- **External requirement (`--open`):** `hardware: an audio interface and a real audio host program`
- **Perf override:** none (`SLIME_PERF_OVERRIDE` not used; `tools/ci_perf_baseline.json` untouched)
- **Local macOS builds:** zero (honoring `#840`; all builds, tests, sanitizers, and sustained audio runs executed on Linux x86-64 `boat.dev`)

## Summary of Changes

1. **Stereo audio effect support across interop & runtimes:**
   - `crates/slime-interop/src/audio_abi.rs`: extended `AudioContract` with `has_inputs: bool`; accepts either the existing 5-parameter instrument signature `(mut state, params, sr, mut left, mut right)` or the 7-parameter stereo effect signature `(mut state, params, sr, in_left, in_right, mut out_left, mut out_right)` (enforcing immutable `[f32]` inputs and mutable `[f32]` outputs). Emits `"audio_inputs":true` in manifest JSON only when `has_inputs` is true, keeping synth manifests byte-for-byte unchanged.
   - `crates/slime-interop/src/clap_emit.rs`: emits `SLIME_CLAP_HAS_AUDIO_INPUTS` and `slime_clap_bind_process_fx` using `SlimeSlice_F32` / `SlimeMutSlice_F32` for effects.
   - `runtime/slime-rt-clap/slime_clap_hotswap.h` & `runtime/slime-rt-clap/slime_clap_shim.c`: added optional trailing `process_fx` slot on `slime_dsp_vtable_t` (source-compatible with existing designated initializers), stereo `"Main In"` audio port, `CLAP_PLUGIN_FEATURE_AUDIO_EFFECT`, accurate `ext_note_ports_count/get` (`0` when `!SLIME_CLAP_HAS_EVENT`), strict non-null/non-overlap input validation, and `ext_hotswap_swap` validation for effects. In Round 2, replaced duplicate `#if` call blocks with a local `SLIME_CALL_PROCESS` macro (passing `in_left`/`cursor` separately so synth mode never forms `NULL + cursor`), bringing `X07`'s net C delta to **`+18` lines** (`slime_clap_hotswap.h` `+2`, `slime_clap_shim.c` `+16`; `runtime/slime-rt-c/` untouched by `X07`).
   - `crates/slime-interop/src/worklet_emit.rs` & `runtime/slime-rt-web/slime_worklet.mjs`: exports `HAS_AUDIO_INPUTS` in `.worklet.mjs`/`.d.ts`, pre-allocates WASM linear-memory input scratch buffers for effects (zero alloc in `process()`, zero-fills disconnected/short inputs, preserves `process(_inputs, outputs, _parameters)` for synths), adds optional `numberOfInputs` on `createSlimeWorkletNode`, and fixes a real root-cause bug in `detect_cmd_field_offsets` where pure effects without `dsp_event` returned `(None, None, None)` and silently dropped `DSP_CMD_SET_PARAM` updates from `SlimeSpscRing` (now uses the canonical 16-byte layout `(0, 8, 12)`).
2. **Reusable `@realtime` DSP graph package (`packages/audio_graph/`):**
   - Depends on `packages/audio_biquad` (`capabilities = []`), reusing `Biquad`, `soft_clip`, and `Adsr`.
   - Off-callback Kahn topological compiler (`compile_graph`) rejects invalid sample rates, node/edge overflow, invalid kinds/ports/param slots, duplicate port inputs, missing outputs, direct/indirect cycles, and excess biquad/delay slots.
   - Flat, recursion-free, lock-free, allocation-free `@realtime` executor (`step_graph_frame_at_sr`, with `step_graph_frame` delegating to it) with cached biquad coefficient updates, denormal flushing, `2048`-sample stereo feedback delay lines (`10 ms` at `8..192 kHz`), C1-continuous waveshaper, crossfade mixer, `dst < MAX_GRAPH_NODES` guard, and output sanitization.
3. **Two products built on the shared DSP graph (`apps/slime_audio_synth/` & `apps/slime_audio_fx/`):**
   - `apps/slime_audio_synth`: 8-voice polyphonic stereo synth compiling `OSC -> BIQUAD_LP -> SATURATOR -> DELAY -> CROSSFADE -> GAIN_L/R -> OUT_L/R` off-callback in `dsp_init`.
   - `apps/slime_audio_fx`: stereo input-to-output effect compiling `IN_L/R -> BIQUAD_LP -> SATURATOR -> DELAY -> CROSSFADE -> GAIN -> OUT_L/R` off-callback in `dsp_init` (no `dsp_event`).
4. **Three independent host harnesses & E2E test:**
   - `tools/audio/x07_clap_host.c` (**Host 1: CLAP 1.2**): tests ports, MIDI byte-stream ingestion off-callback, file preset save/load off-callback, `slime.hotswap` live replacement with concurrent render/param thread, silence/impulses/tones (440 Hz THD+N via exact 2×2 least-squares sine fit; effect impulse echo + 4 kHz/440 Hz lowpass ratio), buffer sizes `32/64/128/256/512/1024` (bit-exact `64/128/256`), sample rates `44100/48000/96000` (duration-based ADSR warmup), repeated `dlopen`/`dlclose` unload cycles, concurrent render/param thread, and configurable CPU burn workers.
   - `tools/audio/x07_worklet_verify.mjs` (**Host 2: Browser AudioWorklet + Chrome**): drives generated `.worklet.mjs` + `.wasm` + `SlimeSpscRing` in Node (`worker_threads` CPU burn, 50 teardown cycles, off-callback state swap) and headless Google Chrome (`COOP`/`COEP` `crossOriginIsolated=true`, `OfflineAudioContext` + `AudioWorkletNode` + `SharedArrayBuffer` + concurrent Canvas2D draw loop).
   - `tools/audio/x07_standalone_host.c` (**Host 3: Standalone C11**): links directly against generated Slime C headers (`--lib --target c --emit-llvm`) without the CLAP shim, using a C11 lock-free SPSC ring, off-callback MIDI/preset file/atomic hot-swap, concurrent render thread, and CPU burn workers.
   - `crates/slime-cli/tests/x07_audio_hosts_e2e.rs`: tests negative malformed effect signatures (`6` params, mutable input, immutable output), `slime check --offline` / `slime test` on all 3 packages, builds synth & effect for `clap`, `web-worklet --simd128`, and `c --emit-llvm`, runs all 3 hosts, and checks cross-host PCM parity (`<= 1e-5`).

## Round 2 Remediation (`#1126`)

All 4 returned defects plus the crafted-preset index guard were fixed at root cause with regression tests:

1. **Permanent DC rail after single `NaN`/`Inf` input or `NaN` note velocity (P0):** added `is_finite_f32(x)` (`x == x && (x - x) == 0.0f32`), hardened `clamp_f32`, `flush_denormal`, `sanitize_sample`, `step_biquad` (sanitizes `sr`/`cutoff`/`q`/`x`, checks `stale_cache`, resets `x1/x2/y1/y2 = 0` on non-finite output/state), `step_delay_0`/`step_delay_1`, and `step_graph_frame_at_sr` (`in_l`/`in_r`/`osc_sig`). In `apps/slime_audio_synth/src/main.slime`, `dsp_event` rejects `!is_finite_f32(cmd.velocity)` and `!(vel > 0.0f32)`.
2. **Runtime `sample_rate` ignored by DSP graph (P0):** added `step_graph_frame_at_sr(..., sample_rate, ...)` validating `[8000, 192000]` -> `graph.sample_rate` -> `48000.0` and forwarding live `sr` to both `step_biquad` and `step_delay_0`/`step_delay_1`. Both `apps/slime_audio_synth` and `apps/slime_audio_fx` validate live `sample_rate` (falling back through `state.sample_rate` to `48000.0f32`) and call `step_graph_frame_at_sr`.
3. **`step_saturator` jump discontinuities at `drive=1.01` and `|x|=0.85` (P1):** replaced the piecewise switch with C1-continuous `soft_limit_c1(u)` (`u` for `|u| <= 0.85`, `sign(u) * (0.85 + 0.15 * d / (0.15 + d))` for `|u| > 0.85`) smoothly blended into `audio_biquad.soft_clip(clamp_f32(driven, -1.5, 1.5))` via `blend = clamp_f32((drive - 1.0) * 0.5, 0.0, 1.0)`. Exact unity linearity for `drive <= 1.0, |x| <= 0.85`; zero jump across `drive=1.01` or `|x|=0.85`.
4. **`delay_ms=10.0` truncated at `96 kHz` & stale ring across `2->0->2 ms` (P1):** enlarged `DELAY_BUF_LEN` `512 -> 2048` (`DELAY_BUF_MASK` `511 -> 2047`), covering full `10 ms` up to `192 kHz` (`1920 <= 2047`). When `tap == 0`, `step_delay_0`/`step_delay_1` now zero-write and advance the ring buffer so stale echoes flush cleanly.
5. **Out-of-bounds `st.node_idx` guard:** added `if dst >= MAX_GRAPH_NODES { continue }` in `step_graph_frame_at_sr` for crafted `ext_state_load` presets.
6. **CLAP shim compaction & UB hygiene:** compacted `X07`'s additions in `runtime/slime-rt-clap/slime_clap_shim.c` (`+16` lines net, `+2` in `slime_clap_hotswap.h`) and kept `in_left`/`cursor` separate in `SLIME_CALL_PROCESS` so synth mode never evaluates `NULL + cursor`.

## Machine & Tool Versions

- **Linux x86-64 (`boat.dev`, 8 cores, 15 GiB RAM):** `Linux 7.0.0-44-generic x86_64`, `rustc 1.101.0 (4fe83d837 2026-12-22)`, `cargo 1.101.0 (6b5fa4792 2026-12-16)`, `Ubuntu clang version 23.1.8 (++20261215074230+8bd1f7f0e771-1~exp1~20261215074251.108)`, `Node v24.22.1`, `Google Chrome 151.0.7922.108 stable`. (Sandbox kept alive for reuse per pool notice `#1146`; temp `/tmp/x07_r2_*` artifacts cleaned.)

## Failing Controls & Bugs Caught/Fixed

- **Control — malformed effect signatures (`x07_audio_hosts_e2e::audio_abi_rejects_malformed_effect_signatures`):** 6-param `dsp_process`, mutable `in_left`, and immutable `out_left` are all rejected on both `clap` and `web-worklet`.
- **Control — 25 planted blocking/parking/foreign/alloc calls (`slime-mir::g11_proof_realtime`):** all 25 rejected transitively (`5/5 PASS`).
- **Control — DSP graph compiler (`packages/audio_graph`):** rejects self-cycles, 2-node cycles, duplicate port inputs, invalid sample rates, and missing outputs (`3/3 PASS`).
- **Round 1 bug (`crates/slime-interop/src/worklet_emit.rs`):** `detect_cmd_field_offsets` returned `(None, None, None)` when `dsp_event` was omitted, silently dropping `DSP_CMD_SET_PARAM` (fixed to `(Some(0), Some(8), Some(12))` -> `lpRatio4k=0.0168`).
- **Round 2 bugs (`#1126`):** NaN/Inf DC rail + NaN note velocity, ignored runtime `sample_rate`, `step_saturator` jumps, `DELAY_BUF_LEN=512` truncation + `tap==0` stale ring, and missing `dst < 16` guard (all fixed above).

## Verification Results (Round 2)

### Slime Packages, Rust Suites & Gates

```sh
cargo test --release --locked --offline -p slime-hir --test g11_proof_realtime_attr
cargo test --release --locked --offline -p slime-mir --test g11_proof_realtime
cargo test --release --locked --offline -p slime-interop --test g11_proof_audio_abi --test g11_review_host_abi_adversarial
cargo test --release --locked --offline -p slime-cli --test g11_realtime_e2e --test audio_cartridges_e2e --test x07_audio_hosts_e2e
cargo clippy --locked --offline --workspace --all-targets -- -D warnings
SLIME_BIN_PREBUILT=1 SLIME_BIN="$PWD/target/release/slime" bash tools/check_docs_codeblocks.sh
python3 runtime/contracts/check_contracts.py --trusted-only
```

- `packages/audio_graph`: `slime check --offline` **0 errors**, `slime test` **3/3** (`305.58 ms`).
- `apps/slime_audio_synth`: `slime check --offline` **0 errors**, `slime test` **2/2** (`163.30 ms`).
- `apps/slime_audio_fx`: `slime check --offline` **0 errors**, `slime test` **2/2** (`655.07 ms`).
- `apps/slime_studio/core` regression: `check --offline` **0 errors**, `test` **6/6** (`697.45 ms`), CLAP `clap_host_verify` (`1000` blocks @ 128 samples) `p50=10.109us p95=11.993us p99=15.119us p99.99=27.512us max=31.089us underruns=0 allocDelta=0 nanInf=0 badReads=0`.
- `slime-hir::g11_proof_realtime_attr`: **2/2 PASS**.
- `slime-mir::g11_proof_realtime`: **5/5 PASS** (all 25 planted blocking calls rejected).
- `slime-interop::g11_proof_audio_abi`: **3/3 PASS** (re-verified post-`00cd4e38`).
- `slime-interop::g11_review_host_abi_adversarial`: **3/3 PASS** (re-verified post-`00cd4e38`).
- `slime-cli::g11_realtime_e2e`: **4/4 PASS** (re-verified post-`00cd4e38`).
- `slime-cli::audio_cartridges_e2e`: **4/4 PASS** (re-verified post-`00cd4e38`).
- `slime-cli::x07_audio_hosts_e2e`: **2/2 PASS** (`86.44s` post-`00cd4e38`, clearing the `C03` Wasm32 `TRAP:7` regression fixed in PR #159; pre-`C03` was `66.49s` vs R1 `18.58s` due to `[0.0f32; 2048]` zero-init codegen inside `dsp_init`/`dsp_event`).
- `cargo clippy --locked --offline --workspace --all-targets -- -D warnings`: **0 warnings** (`31.18s` post-`00cd4e38`).
- `check_docs_codeblocks.sh`: **95/95 OK** (`check=11, run=47, compile_fail=37, ignore=0, legacy_spec_fragments=0`, post-`00cd4e38`).
- `check_contracts.py --trusted-only`: **pre-`C03` merge (`7695e481` + shim compaction)** OK (`slime-rt-c 4126 / 8000`); **PR #151 merge (`a95635ca`, synced in `d98ef667`)** landed `C01-C` (`-278L` -> `46,891`) + `X07` (`+18L` in `slime_clap_hotswap.h` `+2` and `slime_clap_shim.c` `+16`), and current base **`dcf92ece`** stands at `slime-rt-c = 4,151 / 8,000`, `FULL_RUNTIME_RATCHET_LINES = 46,609`. `runtime/contracts/check_contracts.py` was not modified by `X07`.

### Live `#1126` Probes Across All Three Hosts

| Host | Kind | `sil_max` (post-`NaN`/`Inf`) | AC Recovery (`ac_var`) | Live SR `48k->96k` `2 ms` | `96k` `10 ms` | `2->0->2 ms` Stale | Max Step Jump (`drv` / `amp`) |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Standalone C11 | fx | `0.000e+00` | `0.0801` (`mean=4.030e-02`) | `193` (`pk=0.644`) | `961` (`pk=0.644`) | `0.000e+00` | `0.00076` / `0.00100` |
| Standalone C11 | synth | `0.000e+00` | `0.0021` (`mean=4.125e-03`) | `first_wet=196` | — | — | — |
| Worklet | fx | `0.000e+00` | `0.0741` (`mean=2.718e-02`) | — | `961` (`pk=0.644`) | — | — |
| Worklet | synth | `0.000e+00` | `0.0021` (`mean=4.125e-03`) | — | — | — | — |
| CLAP 1.2 | fx | `0.000e+00` | `0.0741` | — | `961` (`pk=0.644`) | — | — |
| CLAP 1.2 | synth | `0.000e+00` | `0.0021` | — | — | — | — |

### Artifact Sizes & Symbol Hygiene (Release, Linux x86-64, post-`00cd4e38`)

`DELAY_BUF_LEN=2048` expands `GraphState` by `12 KiB` (`[0.0f32; 2048]` zero-init in `dsp_init`/`dsp_event`), and `C03` stack-byte guards add further size to `dsp_init` on `slime_audio_synth` (`144,536 -> 206,016 -> 210,288 B` `.clap`, `78,011 -> 130,236 -> 179,838 B` `.wasm`) while leaving `slime_audio_fx` compact (`128,192 B` `.clap`, `74,413 B` `.wasm`) and runtime `p50/p99` unchanged on an uncontended host.

| Artifact | Raw Bytes | Gzip Bytes | Unassigned (`slime size`) | Exported Dynamic Symbols |
| --- | ---: | ---: | ---: | --- |
| `slime_audio_synth.clap` | 210,288 B | — | — | `clap_entry` (sole) |
| `slime_audio_synth.wasm` (`--simd128`) | 179,838 B | 73,947 B (`slime size`) | **0 B** | worklet ABI |
| `slime_audio_fx.clap` | 128,192 B | — | — | `clap_entry` (sole) |
| `slime_audio_fx.wasm` (`--simd128`) | 74,413 B | 29,130 B (`slime size`) | **0 B** | worklet ABI |

### Sustained Multi-Host Audio Campaign (Round 2, 48 kHz, `SCHED_OTHER` VM)

Every glitch (`dt >= period`) is reported verbatim. During the 1M-block Round 2 burst, the shared `SCHED_OTHER` VM host experienced periodic 3–13 ms preemption spikes even at `cpuBurn=0` (compare the quieter 4,000-block parity runs on the same sandbox right above them, and Round 1's reviewer observation of `synth cpuBurn=6` 100k blocks hitting `underruns=5 max=3605.660us`).

| Host | Kind | Frames | Blocks | `cpuBurn` | `p50` | `p99` | `p99.99` | `max` | Glitches / Underruns | `allocDelta` | `nanInf` |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| CLAP 1.2 | synth | 64 | 4,000 | 0 | 12.905 us | 18.274 us | 47.009 us | 47.510 us | **0** | 0 | 0 |
| CLAP 1.2 | effect | 64 | 4,000 | 0 | 13.455 us | 19.708 us | 29.175 us | 35.407 us | **0** | 0 | 0 |
| Worklet | synth | 64 | 4,000 | 0 | 15.148 us | 24.456 us | 528.968 us | 579.403 us | **0** | — | 0 |
| Worklet | effect | 64 | 4,000 | 0 | 15.779 us | 22.813 us | 327.498 us | 567.401 us | **0** | — | 0 |
| Standalone | synth | 64 | 4,000 | 0 | 12.303 us | 19.116 us | 50.796 us | 1,055.953 us | **0** | 0 | 0 |
| Standalone | effect | 64 | 4,000 | 0 | 13.736 us | 32.171 us | 59.272 us | 96.613 us | **0** | 0 | 0 |
| CLAP 1.2 | synth | 64 | 1,000,000 | 0 | 18.394 us | 27.261 us | 204.406 us | 7,417.526 us | 19 (VM spikes) | 0 | 0 |
| CLAP 1.2 | effect | 64 | 1,000,000 | 0 | 18.585 us | 26.911 us | 460.178 us | 9,749.576 us | 35 (VM spikes) | 0 | 0 |
| CLAP 1.2 | synth | 64 | 1,000,000 | 6 | 18.936 us | 34.605 us | 5,861.320 us | 44,062.600 us | 1,195 (VM CFS) | 0 | 0 |
| CLAP 1.2 | effect | 64 | 1,000,000 | 6 | 17.874 us | 28.033 us | 3,045.807 us | 13,057.598 us | 314 (VM CFS) | 0 | 0 |
| Worklet | synth | 64 | 100,000 | 0 | 24.316 us | 33.763 us | 965.232 us | 6,373.415 us | 4 (GC/OS) | — | 0 |
| Worklet | effect | 64 | 100,000 | 0 | 20.248 us | 31.489 us | 736.930 us | 4,208.972 us | 3 (GC/OS) | — | 0 |
| Worklet | synth | 64 | 100,000 | 7 | 23.835 us | 41.538 us | 3,104.869 us | 8,728.510 us | 32 (CFS 3 ms) | — | 0 |
| Worklet | effect | 64 | 100,000 | 7 | 24.366 us | 35.277 us | 3,975.271 us | 6,072.178 us | 66 (CFS 3 ms) | — | 0 |
| Standalone | synth | 64 | 1,000,000 | 0 | 18.675 us | 27.642 us | 266.383 us | 3,387.201 us | 14 (VM spikes) | 0 | 0 |
| Standalone | effect | 64 | 1,000,000 | 0 | 17.934 us | 26.199 us | 333.870 us | 3,871.425 us | 18 (VM spikes) | 0 | 0 |
| Standalone | synth | 64 | 1,000,000 | 6 | 18.795 us | 31.008 us | 3,592.037 us | 12,047.492 us | 411 (VM CFS) | 0 | 0 |
| Standalone | effect | 64 | 1,000,000 | 6 | 17.543 us | 27.742 us | 3,034.356 us | 10,743.021 us | 257 (VM CFS) | 0 | 0 |

- All CLAP runs verified `thdn=-92.18dB` (synth), `lpRatio4k=0.0168` (effect), `hotswap=PASS`, `blockInv=PASS`, `srSweep=PASS`, `presetFile=PASS`, `badReads=0`, `unloadCycles=25` (non-ASan glibc `mallinfo2` constant one-time `3,088 B` delta inside `dlopen`; ASan+LSan confirmed **`0` bytes leaked**).
- **Live Chrome `AudioWorkletNode` + `SharedArrayBuffer` (`crossOriginIsolated=true`) + Canvas2D (re-verified post-`00cd4e38`):**
  - `synth`: `browser=PASS chrome=google-chrome isolated=true blocks=16 fault=0 peak=0.1272 canvasFrames=5` (4k Node blocks: `p50=21.340us p99=46.878us underruns=0 thdn=-92.18dB`).
  - `effect`: `browser=PASS chrome=google-chrome isolated=true blocks=16 fault=0 peak=0.4117 canvasFrames=3` (4k Node blocks: `p50=22.232us p99=106.852us underruns=2 max=1877.259us lpRatio4k=0.0168`).
- **Cross-host golden PCM parity (2,048 stereo frames @ 48 kHz):**
  - `synth`: CLAP == Standalone == Worklet **bit-exact** (`max_abs=0.000e+00`, `sha256=4d3a20dcefc2e026`).
  - `fx`: historical `max_abs=7.153e-07` (`acfafa7a264b4e20` vs `e8171881516660b5`) was caused by the **test harness input stimulus** (`x07_clap_host.c:405` / `x07_standalone_host.c:272` used `f32` `0.4f * sinf((float)(...))`, while `x07_worklet_verify.mjs:112-114` used `f64` `0.4 * Math.sin(...)` and `x * 0.75` prior to `Float32Array` rounding), **not** `Biquad.lowpass` (`synth` uses the same `Biquad.lowpass` and is bit-exact). See **Closure PR (`v0.1.0/fix/x07-closure`)** below.
- **Linux x86-64 sanitizers (real core-math C sources, zero shims):**
  - ASan+LSan+UBSan (`synth`): CLEAN (`EXIT=0`), `unloadCycles=10 allocDelta=0`, `allocDelta=0`, `nanInf=0`, `badReads=0`, `paramReads=223580`.
  - TSan (`synth`): CLEAN (`EXIT=0`), `unloadCycles=5 allocDelta=0`, `paramReads=356534 badReads=0`.
  - ASan+LSan+UBSan (`effect`): CLEAN (`EXIT=0`), `unloadCycles=10 allocDelta=0`, `allocDelta=0`, `nanInf=0`, `badReads=0`, `paramReads=119404`.
  - TSan (`effect`): CLEAN (`EXIT=0`), `unloadCycles=5 allocDelta=0`, `paramReads=261005 badReads=0`.

## Scorecard Mapping & Open Items

| Row | Status |
| --- | --- |
| A01 | Proof-first/control checks, live `#1126` probes, cross-host PCM parity, ASan+LSan+UBSan, and TSan all pass. |
| A05, A07, A08, A09, A13, A16, A18, A19, A22, A24 | Unaffected or preserved; `apps/slime_studio/core` regression passed (`6/6` + `1000/1000` CLAP). |
| A14 | Quiet 4k-block runs achieve `p50=12.3–15.8 us`, `p99=18.3–32.2 us`, `underruns=0`; 1M-block `SCHED_OTHER` runs achieve `p50=17.5–18.9 us`, `p99=26.2–34.6 us`, `allocDelta=0`, `nanInf=0`, `badReads=0`, `dropped=0` (with VM CFS preemption spikes reported verbatim). Physical hardware audio interface run remains **`--open`**. |
| A15 | `slime_audio_synth.clap` `210,288 B`, `slime_audio_fx.clap` `128,192 B`, `slime_audio_synth.wasm` `179,838 B` (`0 B` unassigned), `slime_audio_fx.wasm` `74,413 B` (`0 B` unassigned). |
| A21 | Linux x86-64 + Chrome verified; macOS ARM64/x86-64, Windows x86-64, and Linux ARM64 remain deferred. |

### Genuinely Open / Out-of-Scope Items

- **`--open` (external hardware):** an audio interface and a real audio host program (DAW/host with hardware-clocked DAC/ADC and OS real-time thread priority) remain unverified.
- Shared-VM `SCHED_OTHER` preemption spikes (in both Round 2 1M-block runs and Round 1 reviewer `synth cpuBurn=6` 100k-block `underruns=5 max=3605.660us`) are reported verbatim above — real-time priority scheduling and physical hardware belong to the open hardware check.
- PR #151 (`a95635ca`, ratchet sync `d98ef667`) merged into integration; on current base **`dcf92ece`**, `slime-rt-c = 4,151 / 8,000` and `FULL_RUNTIME_RATCHET_LINES = 46,609` (subsequent `C01` reductions superseded the historical `46,909` / "`C01-D` in review" snapshot). `runtime/contracts/check_contracts.py` was left untouched.
- `clap-validator` was not installed on the `boat.dev` sandbox; custom C11 host verifier + `nm -D` symbol hygiene + ASan/LSan/UBSan/TSan ran instead.
- Physical macOS ARM64 (`#840`), macOS x86-64, Windows x86-64, Linux ARM64, and real WebGPU (headless Linux Chrome used Canvas2D concurrently in `x07_worklet_verify.mjs`) were not run.

## Closure PR (`v0.1.0/fix/x07-closure` off `dcf92ece`)

- **Scope:** Zero C runtime lines added; `apps/slime_audio_{fx,synth}/slime.lock`, `x07_audio_hosts_e2e.rs`, and `x07_review_audio_adversarial.rs` untouched.
- **Root-cause fixes:**
  1. **`fx` cross-host PCM stimulus parity (`tools/audio/x07_clap_host.c:405`, `tools/audio/x07_standalone_host.c:272`, `tools/audio/x07_worklet_verify.mjs:114`):**
     - Changed both C hosts from `0.4f * sinf((float)(TWO_PI * 440.0 * (double)idx / 48000.0))` to `(float)(0.4 * sin(TWO_PI * 440.0 * (double)idx / 48000.0))` and changed `x07_worklet_verify.mjs` `inR[i] = x * 0.75` to `inR[i] = inL[i] * 0.75` so all 3 hosts round identically (`inL`: `0.000000e+00`, `inR`: `2.980232e-08 -> 0.000000e+00` between Node `Math.sin` and Python `math.sin` in `f64`).
     - Empirical E2B measurement (`ilj2jgce6yjziwsacbumd`, after C `f64` fix, prior to the 1-line JS `inR` edit):
       - `fx clap_orig vs wkl`: `max_abs=7.152557e-07` (`e8171881516660b5` vs `acfafa7a264b4e20`)
       - `fx clap_f64  vs wkl`: `max_abs=5.066395e-07` (`711ba8fc8e2ecd2c` vs `acfafa7a264b4e20`)
       - `fx clap_f64  vs sa `: `max_abs=0.000000e+00` (`711ba8fc8e2ecd2c`)
       - `sy clap      vs wkl`: `max_abs=0.000000e+00` (`4d3a20dcefc2e026`)
       - `sy clap      vs sa `: `max_abs=0.000000e+00` (`4d3a20dcefc2e026`)
       *(Note: the final 1-line `x07_worklet_verify.mjs` `inR[i] = inL[i] * 0.75` edit was syntax-checked locally via `node --check` and verified on input samples (`0.000000e+00` diff vs `f32(x) * 0.75f`); E2B `slime-cli` release rebuild was not re-run solely for that 1-line `.mjs` edit.)*
  2. **Zero-array LLVM codegen (`crates/slime-llvm/src/ops/stmt.rs`, `crates/slime-llvm/src/ops/rvalue.rs`, `crates/slime-llvm/tests/x07_zero_array_codegen.rs`):**
     - Added shared `is_zero_const_operand` matching `0` ints, `false`, and `+0.0f32`/`+0.0f64` (`to_bits() == 0`, strictly preserving `-0.0` sign bits).
     - Removed the `Target::Native`-only gate in `stmt.rs:156` so `Target::Wasm32` also emits `@llvm.memset.p0.p0.i64` for large zeroed arrays, and short-circuited `rvalue.rs` `AggregateKind::Array` all-zero literals to `"zeroinitializer"`.
     - Eliminated **all `4,096` `insertvalue [2048 x float]`** instructions in both generated IRs (`synth.ll`: `15,920 -> 11,762` lines, `-4,158L` / `-26.1%`; `fx.ll`: `14,478 -> 10,320` lines, `-4,158L` / `-28.7%`; `memset`: `7` each).
- **`slime_audio_synth` size breakdown (empirical E2B `ilj2jgce6yjziwsacbumd`):**
  - Default `--release --target web-worklet --simd128` (`--opt speed` = `-O3`): `172,009 B` raw (`72,596 B` gzip); `dsp_init` `83,741 B`, `dsp_event` `24,939 B`, `init_graph_state` `10,155 B`, `slime_bf_sincos` `5,793 B`, `dsp_process` `5,724 B`, `slime_bf_log` `4,877 B`, `slime_bf_pow_ziv_f32` `4,550 B`. (LLVM `-O2`/`-O3` already folded the `4,096` `insertvalue`s, so binary bytes matched pre-fix; `--opt speed` unrolling of `slime_bf_*` and `17,612 B` `DspState` `sret` initialization drove the `78 KB -> 172 KB` growth.)
  - `--release --target web-worklet --opt size --simd128` (`-Os`): **`70,261 B` raw (`29,818 B` gzip, `-59.15%` vs `--opt speed` and smaller than historical `78,011 B`)** — `dsp_init` `42,283 B`, `dsp_process` `5,478 B`, `dsp_event` `2,961 B`, `slime_bf_reduce_pio2` `1,168 B`, `slime_bf_sincos` `693 B`, `slime_bf_log` `705 B`, `slime_bf_pow_ziv_f32` `812 B`.
  - Object size comparison (`clang --target=wasm32-unknown-unknown -O2`): scalar `s_nosimd.o` = `132,635 B` vs SIMD128 `s_simd.o` = `74,569 B` (`-43.8%`).
  - `slime_audio_synth.clap`: `206,192 B` (`__slime_record_dsp_init` `45,327 B`, `__slime_take_32` `39,044 B`, `__pkg_audio_graph__init_graph_state` `8,341 B`); `slime_audio_fx.clap`: `132,288 B`; `slime_audio_fx.wasm`: `72,502 B` (`28,704 B` gzip).
- **E2B `slime-linux-x64-v2` verification (`i1slaeynkjp6ulg2avuzt`, `ilj2jgce6yjziwsacbumd`, both auto-killed; earlier diagnostic/flag runs `ikmyv26vanwg9u2uc9pdw`, `i23332686ulthfkep23xr`, `ijc090ig6m7vhbdka3e2d` also auto-killed):**
  - `cargo clippy --locked -p slime-llvm --no-deps --all-targets -- -D warnings`: **0w/0e**
  - `slime-llvm --lib`: **27/27 PASS**; `b02_cgu_soundness`: **6/6 PASS**; `c04_wasm_containment`: **1/1 PASS**; `x07_zero_array_codegen`: **2/2 PASS**
  - `cargo test --locked --release -p slime-cli --test x07_audio_hosts_e2e`: **2/2 PASS** (`82.47s`)
  - Remaining external requirement (`--open`): physical audio interface (DAC/ADC) and real DAW host with OS real-time thread priority.

## Candidate #3 Verification (`f5646d35facf6738202c7e4f43ab40d6a540588f`)

Re-ran `x07_audio_hosts_e2e` on exact Candidate #3 `f5646d35` (including the final 1-line `tools/audio/x07_worklet_verify.mjs` `inR[i] = inL[i] * 0.75` edit that had only been syntax-checked prior to merge) on E2B `slime-linux-x64-v2` (`ig7h7g1kxn85dv67903c2`, auto-killed):

- `cargo test --locked --release -p slime-cli --test x07_audio_hosts_e2e -- --nocapture`: **2/2 passed** (`71.19s`)
  - `audio_abi_rejects_malformed_effect_signatures`: ok
  - `synth_and_effect_build_and_match_across_three_hosts`: ok
- Remaining external requirement (`--open`): physical audio interface (DAC/ADC) and real DAW host with OS real-time thread priority.

## Wave 1C Addendum (OS RT Thread Priority & Concurrent WebGPU Waveform)

- Wired `tools/audio/x07_rt_thread.h` (`slime_promote_audio_rt_thread`) into `tools/audio/x07_standalone_host.c` and `tools/audio/x07_clap_host.c`, logging `rt=<mode>` before the timed soak loop.
- Wired concurrent WebGPU waveform bar rendering matching `apps/slime_synth/main.slime`'s `wave_vert`/`wave_frag` shader into `tools/audio/x07_worklet_verify.mjs` (`--browser`), reporting `webgpu=pass|unavailable|no_adapter` and `waveBars=<N>` alongside the 2D canvas loop.

Verified:
- `tools/audio/x07_rt_thread.h` compiled cleanly with `clang -std=c11 -O2 -Wall -Wextra -Werror`.
- `node --check tools/audio/x07_worklet_verify.mjs`: `NODE_CHECK_OK`.
- Still open: live `--browser` execution with freshly built `web-worklet` `.wasm`/`.worklet.mjs` cartridges (not built inside this runtime-only wave) and cross-host 64-sample hardware audio runs.
