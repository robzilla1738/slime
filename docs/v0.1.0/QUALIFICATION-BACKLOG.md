# Slime 0.1.0 qualification backlog

[Feature progress](FEATURES.md) · [Acceptance targets](SCORECARD.md) · [Previous measurements](STABILIZATION.md) · [Handoff](HANDOFF.md)

The owner prioritized complete, honest functionality on December 31, 2026. Keep one [integration / development line](https://github.com/robzilla1738/slime/tree/v0.1.0/integration). Focused checks gate each merge; full cross-platform CI and quiet-host performance qualification run at major integration milestones and final stabilization.

Live snapshot at integration `4f53d7fa530b` / ledger `51efb92ab54e`: **94 accepted**, **67 provisional** (**43 implemented** awaiting qualification/hardware/people/money/perf; **24 with missing software functionality**), **4 building** (`F03`, `Q03`, `X06`, `X09`), **2 in review** (`M03` PR #537, `Y06` PR #538), **0 held**, **10 unclaimed** (**137 of 177 orders** have confirmed implementations).

## Merged Tier-A / Tier-B fix PRs (21 provisional closures + companion repairs)

| Order | PR | Integration merge | Summary |
| --- | --- | --- | --- |
| B05 | [#532](https://github.com/robzilla1738/slime/pull/532) | `691b6b64` | Gated CLAP/CLI-host `-lm`, unified sweep `shipped_total_bytes`, added PR size-diff workflow |
| C05 | [#505](https://github.com/robzilla1738/slime/pull/505) | `78d5e6c7` | Wired `slime verify-contracts` CLI and removed `assert(false)` fallback |
| D05 | [#496](https://github.com/robzilla1738/slime/pull/496) | `6e054402` | Wipes secret enum buffers, task-failure `Ref` allocs, and `retain_mut` tails |
| D09 | [#527](https://github.com/robzilla1738/slime/pull/527) | `b7361218` | Wired `media.gpu`, animated lossless WebP `ANMF`, OpenType `glyf`/`GSUB`/`GPOS`, SVG gradients & text |
| G06 | [#529](https://github.com/robzilla1738/slime/pull/529) | `afc7a3a4` | Completed 14/14 PTX suite (`TextureStore` + `MatrixUnitMulAdd`) & tightened `validate_ptx_text` |
| G07 | [#516](https://github.com/robzilla1738/slime/pull/516) | `60b55323` | Real transfer/live telemetry, aligned scratch totals, ordinary-call graph capture |
| L12 | [#513](https://github.com/robzilla1738/slime/pull/513) | `0c4fbff7` | Fixed `slime fix` edition bump/tests/inline-mod/escaped braces, lexer `\u{7b}`, promoted specs 08–11 |
| M01 | [#524](https://github.com/robzilla1738/slime/pull/524) | `483a5ecd` | Wired live GPU startup exactness probe and `GPUM` replay provenance |
| M02 | [#503](https://github.com/robzilla1738/slime/pull/503) | `db88cd26` | `grad` over struct, generic struct, array-of-struct, and mixed tuple inputs |
| P07 | [#519](https://github.com/robzilla1738/slime/pull/519) | `960fc51f` | Kotlin `Callback`/`AsyncCompletion` returns with wait-free close gate & sandbox `stat`/`access` deny |
| S04 | [#531](https://github.com/robzilla1738/slime/pull/531) | `1f39782c` | Compact heap-frame stackless coroutines for native tasks |
| S05 | [#528](https://github.com/robzilla1738/slime/pull/528) | `082d246f` | Zero-unsafe RFC 9204 QPACK, RFC 9000/9001/9002 QUIC v1, RFC 9114 HTTP/3 in `slime-net` |
| S06 | [#520](https://github.com/robzilla1738/slime/pull/520) | `407601c0` | Non-empty HTTP error bodies, `Net.wait` Shop concurrency, reactor fast-poll |
| S07 | [#523](https://github.com/robzilla1738/slime/pull/523) | `61037ccb` | Source-level `TaskScope` inspection and wasm32 `ChanSelectWait` parking |
| T07 | [#518](https://github.com/robzilla1738/slime/pull/518) | `7be28cb7` | Live DAP wired into `slime_editor` and upgraded 100-program visibility suite |
| V02 | [#530](https://github.com/robzilla1738/slime/pull/530) | `15261d13` | Independent `private_layout` B03 validation & fixed `bounds_hoist` `TrapOrder` rollbacks |
| W01 | [#509](https://github.com/robzilla1738/slime/pull/509) | `902cf2dc` | Native `SLMMCRR1` multicore recording in LLVM and CLI |
| X02 | [#517](https://github.com/robzilla1738/slime/pull/517) | `f6cee2b0` | Extended grapheme cluster editing and navigation in `TextBoxState` |
| X03 | [#522](https://github.com/robzilla1738/slime/pull/522) | `81823638` | Windows `StateId` lookup, installer env/collision guards, `--release --debug` trap-path fix |
| X04 | [#525](https://github.com/robzilla1738/slime/pull/525) | `ced0a325` | `slime run --device`, 5 Android JNI bindings, self-contained iOS sim build |
| Y05 | [#533](https://github.com/robzilla1738/slime/pull/533) | `e12ffc89` | Native HTTP header trace correlation, relay auto-build, and native recording proof |

Companion fixes also merged on `v0.1.0/integration`: `borrow64` ([#492](https://github.com/robzilla1738/slime/pull/492), `70719960`), `P09-ABI` ([#490](https://github.com/robzilla1738/slime/pull/490), `c6235cbd`), and `E_BOUND_*` diagnostics catalog ([#515](https://github.com/robzilla1738/slime/pull/515), `d409e5e1`).

## Section A · Provisional orders with missing software functionality (24)

These orders stay honestly marked **Missing functionality** in [FEATURES.md](FEATURES.md) until the listed software gaps land and pass review.

| Order | Status | Missing software functionality |
| --- | --- | --- |
| D06 | Active fix | `MAX_SOLVER_FEATURES=12` cliff in `solver.rs` and `linked_bytes: None` in size attribution |
| G01 | PR [#539](https://github.com/robzilla1738/slime/pull/539) in review | 40/56 unswept `std` GPU modules and `check_gpu_for_target` wiring |
| G10 | Active fix | Surface `Gpu.readback`/`Gpu.map_read` API and `--help` golden entry |
| P08 | Active fix | `slime.graph.json` multi-node execution and shared warm cache |
| Y10 | Active fix | Top-level `slime catalog` CLI, deferred publish flags, and `package_registry` search |
| Z01 | PR [#540](https://github.com/robzilla1738/slime/pull/540) in review | Wave 4 at `71.21%`/`68.37%` M-clean (`<90%`), Wave 5 reached `72.61%`/`67.77%`; still `<90%` and `0/26` whole-package `slime check` |
| Z04 | Active fix | `slime build compiler/src/main.slime --target c --release` exits `E0611` |
| C01 | Open | Whole-runtime line target and `slime_safe_core` LLVM wiring |
| D09 | Open | Lossy `VP8 `, `MP3 Layer III`, `AV1`/`AVIF`, `Opus SILK/CELT`, and `H.264/HEVC/VP9` decoders (after #527) |
| E01 | Open | Remaining effect/capability surface gaps and cross-engine enforcement checks |
| E08 | Open | Remaining GPU effect/resource lowering and cross-backend parity gaps |
| G06 | Open | D3D12 compute submission and Vulkan `storage_textures` (after PTX 14/14 in #529) |
| G11 | Open | Remaining GPU scheduling/profiling features and cross-vendor backend paths |
| G12 | Open | `slime-gpu` tensor op provider to dispatch from compiled Slime binaries (after #535) |
| R19 | Open | 9-run cross-OS freeze bar and release gate stabilization |
| T02 | Open | Default-on recording for effectful programs |
| V03 | Open | Remaining vectorization/SIMD lowering and cross-engine parity gaps |
| V04 | Open | Remaining AArch64/x86-64/Wasm vector proof and optimization gaps |
| W03 | Open | `MTLMathModeSafe` opt-in and `forks` surface syntax (after #508) |
| X07 | Open | Remaining cross-platform app/packaging/media functionality |
| Y07 | Open | 3D SDF/MSDF text and ray queries (after #500) |
| Y08 | Open | Win32 `child_run_piped` and `argv[0]` support |
| Z02 | Open | Open-package translation below 85% target (after #501) |
| Z03 | Open | Full self-hosted compiler parity beyond 12k-line C backend (after #504) |

## Section B · Provisional orders implemented — qualification only (43)

All 43 orders below are marked **Implemented** in [FEATURES.md](FEATURES.md); only hardware, people, money, signing, cross-OS, or quiet-host performance qualification remains.

| Group | Orders (remaining qualification) |
| --- | --- |
| Compiler, verification & tooling | `B05` (quiet-host size/perf CI), `C05` (Windows 9,000 ms proof budget), `C06` (cross-OS), `D05` (cross-OS/sanitizers), `L12` (cross-OS CI), `Q02` (Linux/Windows/full fuzz), `Q06` (cross-OS/campaign), `R18` (quiet-host cold-start paired check), `T07` (cross-OS/GUI IDEs), `T09` (human trials), `Z05` (real-service access/quiet-host parity) |
| GPU, differentiation & vector | `G04` (multi-vendor GPU/perf), `G07` (discrete GPU/perf), `G08` (multi-vendor HW/quiet-host), `G09` (physical GPU failure tests), `M01` (non-Apple GPUs/cross-OS), `M02` (LP02 `3.044x` vs `3x` checkpoint cost), `V02` (A33/Linux/AArch64 drift) |
| Delivery, execution & reliability | `K01` (physical boards/radios), `K02` (target HW), `K03` (physical HW), `P05` (cross-OS), `P07` (Android SDK/cross-OS), `P09` (physical boards), `R02` (cross-OS), `R12` (cross-OS), `S04` (cross-OS/perf), `S05` (1-RTT AEAD/DNS/perf), `S06` (Linux epoll/perf), `S07` (cross-OS), `T05` (discrete GPU timing HW), `W01` (cross-OS/quiet-host perf) |
| Applications & authoring | `X02` (IME/cross-OS), `X03` (signing/Linux/Windows installs), `X04` (Android SDK/physical phones), `X05` (midrange GPU/platform matrix), `X08` (clean installs/people/perf), `X10` (external/cross-OS/perf), `Y01` (external/cross-OS/people), `Y02` (external/cross-OS/people), `Y03` (120 fps/a11y/devices), `Y05` (quiet-host `<1%` overhead), `Y09` (`53.63 ms` vs `50 ms` busy-host/GUI IDEs/cross-OS) |

## Open orders

Historical group summary retained for anchor compatibility (`#open-orders` links from [FEATURES.md](FEATURES.md)):

| Group | Orders |
| --- | --- |
| Section A (missing functionality) | `C01`, `D06`, `D09`, `E01`, `E08`, `G01`, `G06`, `G10`, `G11`, `G12`, `P08`, `R19`, `T02`, `V03`, `V04`, `W03`, `X07`, `Y07`, `Y08`, `Y10`, `Z01`, `Z02`, `Z03`, `Z04` |
| Section B (qualification only) | `B05`, `C05`, `C06`, `D05`, `G04`, `G07`, `G08`, `G09`, `K01`, `K02`, `K03`, `L12`, `M01`, `M02`, `P05`, `P07`, `P09`, `Q02`, `Q06`, `R02`, `R12`, `R18`, `S04`, `S05`, `S06`, `S07`, `T05`, `T07`, `T09`, `V02`, `W01`, `X02`, `X03`, `X04`, `X05`, `X08`, `X10`, `Y01`, `Y02`, `Y03`, `Y05`, `Y09`, `Z05` |

## Earlier baseline observations (retained for audit continuity)

| Area | Evidence | Remaining work |
| --- | --- | --- |
| C05 proof budget | [Linux](https://github.com/robzilla1738/slime/actions/runs/53019690621/job/164169543630) proved the map in `6,894 ms` (`69/69`). [Windows](https://github.com/robzilla1738/slime/actions/runs/53019690621/job/164169543923) passed `66/67` (`9,226 ms`). | Keep the `9,000 ms` limit on Windows. |
| R18 time and size | [Last paired run](https://github.com/robzilla1738/slime/actions/runs/53018276564) failed paired Hello `1.30 -> 1.34 ms`. | Repeat original protocol on quiet host keeping 2% time and 1% size limits. |
| M02 checkpoint cost | [#480](https://github.com/robzilla1738/slime/pull/480) and [#481](https://github.com/robzilla1738/slime/pull/481) retain bounds, trap spans and alias checks. | LP02 median `3.044x` remains above `3x`. |
| C01 portability and size | Two native Windows TSan cases and whole-runtime line target remain unresolved. | Keep original coverage and limits; `FULL_RUNTIME_RATCHET_LINES = 46_397` enforced by `check_contracts.py`. |
| Hardware and people | Physical GPU/board/phone matrices, power loss, real audio, clean installs, external audit, usability and security contact remain open where specified. | Attach exact hardware, signed evidence and human decisions to each original brief. No public release. |
