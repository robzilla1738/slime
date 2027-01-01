# Slime 0.1.0 qualification backlog

[Feature progress](FEATURES.md) · [Acceptance targets](SCORECARD.md) · [Previous measurements](STABILIZATION.md) · [Handoff](HANDOFF.md)

The owner prioritized complete, honest functionality on December 31, 2026. Keep one [integration / development line](https://github.com/robzilla1738/slime/tree/v0.1.0/integration). Focused checks gate each merge; full cross-platform CI and quiet-host performance qualification run at major integration milestones and final stabilization.

Live snapshot at integration [`008f06d712e3`](https://github.com/robzilla1738/slime/commit/008f06d712e374b3192fd17f9c2ff7a3db71c42d) / ledger [`59bdbfed339a`](https://github.com/robzilla1738/slime/commit/59bdbfed339a): **94 accepted**, **81 provisional** (**41 implemented** awaiting qualification/hardware/people/money/perf; **40 with missing software functionality** across Wave 1C, Wave 1H, and Wave 2), **0 building**, **0 in review**, **0 held**, **2 unclaimed** (`Q09`, `Q10`) — **135 of 177 orders** have confirmed implementations (`Z06` plus 8 of 10 Wave 1 PRs merged).

## Merged Z06 + Wave 1 feature-completion PRs (8 of 10 Wave 1 PRs + Z06)

| Wave / Order | PR | Integration merge | Summary |
| --- | --- | --- | --- |
| Z06 | [#557](https://github.com/robzilla1738/slime/pull/557) | `9d753c4b` | Moonshot protocol, macOS ARM64 results, verifier, and `OWNER-DECISION-DOSSIER.md` |
| Wave 1J (`Z01, Z02, Z03`) | [#562](https://github.com/robzilla1738/slime/pull/562) | `e51be7f2` | Strict RFC 8259 JSON diagnostic parser, Blood `if let`/turbofish `>>`, C `sizeof`, verified `stage2 == stage3` bootstrap |
| Wave 1F (`Y06, D09, X05`) | [#558](https://github.com/robzilla1738/slime/pull/558) | `b4511a93` | Parquet codecs/dict/page & row bounds, SVG filter/clip validation & GSUB LookupType 4, hypot-safe quats & strict LBS in `scene_3d` |
| Wave 1D (`M02, V04, T07, V02, B05`) | [#559](https://github.com/robzilla1738/slime/pull/559) | `893c32c7` | Nested `grad` DAG, `SLMRNG01` `target_triple` & `CompactRingWriter`, `Map`/`Set`/`Task` DWARF + `-O2`, `retain_filter` `nsw`/`nuw`, `mergefunc`/`--icf=safe` |
| Wave 1I (`Q06, Q02`) | [#563](https://github.com/robzilla1738/slime/pull/563) | `da1b269d` | 55/55 in-scope packages clean (`ecosystem_audit --strict-trusted`), `hal/mmio` obligations, 9/9 everyday idiomatic tasks across VM/JIT/native (`27/27`) |
| Wave 1A (`Q03, D06, L12`) | [#565](https://github.com/robzilla1738/slime/pull/565) | `2942671a` | Float `to_i32`/`to_i64`/`to_u64` parity, inline `@when mod` pruning & `matches_mangled_module_path`, `FnPrint`/`FnPrintln`/`FnDbg` inference & LSP `V05` default |
| Wave 1G (`S05, P05, P07, K03`) | [#564](https://github.com/robzilla1738/slime/pull/564) | `e6c9c7f6` | Unified `slime-net` protocols w/ CRLF/H3 guards, 3-crate `pub use`, Kotlin local-ref cleanup + variadic/C++ static, RV32 `boot.S` `t0` fix + PLIC IRQ + `Kbuild` `libkernel_core.o` |
| Wave 1E (`M03, G12, M04, X09`) | [#560](https://github.com/robzilla1738/slime/pull/560) | `c30a8be7` | `Conv2d.backward` + SafeTensors/GGUF/ONNX forward inference + exact CPU/Metal 4 SHA-256, `vDSP`/`MPS`/`BNNS` rows, `SLMCLST2` auth/replay-fenced cluster, native `batch=32` `X09` |
| Wave 1B (`T09, T02, C05, G01, T05 CLI`) | [#566](https://github.com/robzilla1738/slime/pull/566) | `008f06d7` | `slime repair` (`cli=51`, `Y11 verify OK`), default `RecordMode::Failed` on effectful 8-arg services, `check --verify-contracts`, `check --gpu-target`, `--record-gpu` `SLMDEVR1` |

Earlier pre-Wave-1 merged PRs also on `008f06d7`: `Y12` (#556 `c0dd7eca`), precon hygiene (#555 `ef314366`), `Q08` (#554 `785c2ca6`), `Q04` (#553 `6e811361`), `Y11` (#552 `cc443ea6`), `Q05` (#551 `152510da`), `F04` (#550 `3c68820d`), `Y10+G10` (#549 `2a263c8f`), `Y07+T02+Y08` (#548 `4cd24fa2`), `P08+D06` (#547 `8f1a0f4c`), `X06` (#546 `5ac80c96`), `Q03` (#536 `65edbf62`), plus the 21 Tier-A/B fix PRs (`#496`–`#534`) and companion fixes `#490`, `#492`, `#515`.

## Section A · Remaining missing software functionality (40 provisional orders)

These 40 orders stay honestly marked **Missing functionality** in [FEATURES.md](FEATURES.md) until their Wave 1C, Wave 1H, or Wave 2 PRs land and pass blind review.

| Wave | Orders | Remaining software functionality |
| --- | --- | --- |
| **Wave 1C** (5, in flight) | `E01`, `E08`, `G06`, `G11`, `X07` | Vulkan storage textures / 30 bindings / subgroup query / D3D12 compute; zero-length range fix; OS RT thread scheduling + `@gpu` waveform in `x07_worklet_verify.mjs`; portable non-Metal `e01`/`e08` harnesses |
| **Wave 1H** (9, in flight) | `F04`, `Q08`, `X03`, `X08`, `X10`, `Y05`, `Y07`, `Z04`, `Z05` | Real Metal `SLMDEVR1` sample in `F04` kit; per-process RSS + `slime dev --watch`; `0.1.1` `.deb`/`.so`/`.dSYM`; `slime_shop --tls`; Chrome `web_host` + `host.rs` Array release; `relay.wasm` browser verify (+ WS recording); Chrome `slime_editor` vs LSP (+ 3D SDF/MSDF/rays); `--target c` `E0611`; `--history` replay in `verify_migration.py` |
| **Wave 2A** (4, in flight) | `S04`, `S07`, `V03`, `W01` | Cranelift JIT heap-frame coroutines + VM/JIT/native/Wasm parking parity; non-`@copy` `par for` writes in JIT; CPUID/HWCAP multiversion SIMD dispatch; auto-attach `slime_task_pool_set_mcr` on recorded native builds |
| **Wave 2B** (3, PR [#568](https://github.com/robzilla1738/slime/pull/568) in review) | `F03`, `G07`, `Y11` | Independent `draft S03` front-end (`1,080/1,090`); `Filter`/`Reduce`/`PrefixScan`/`Scatter` MIR fusion; `@cpu_gpu` `dispatch_live` + parallel Metal top-8 + Chrome WebGPU |
| **Wave 2C** (3, PR [#567](https://github.com/robzilla1738/slime/pull/567) returned for 3 fixes) | `B05`, `Q04`, `W03` | `apps/slime_asteroids` SHA-256 first-run manifest; Linux/Windows receipt branches + Chrome/app `gui_walk.py`; `slime-forks` WebGPU/Vulkan backends |
| **Wave 2D** (3, in flight) | `D09`, `Q06`, `Y06` | Lossy WebP `VP8`/`ANMF` + OpenType `GPOS`/raster (plus MP3/AV1/Opus/video decoders); exact-byte `MemoryLimit` fix + parallel chunked Parquet; metadata/tests for `dataframe`/`media`/`scene_3d` |
| **Wave 2E** (3, in flight) | `C01`, `V03`, `W03` | `slime_safe_core.slime` verification wiring; `@lanes` HIR/check/lower/MIR wiring; `forks(start, n)` surface syntax & lowering |
| **Wave 2F** (2, in flight) | `G12`, `Q06` | Compiled Slime native/Metal tensor dispatch bridge (plus `M03` CoreML/ANE probe); final 5 packages (`ml`/`model_import`/`tensor`/`cluster`/`kernel`) to 66/66 clean |
| **Other Wave 2 / queued** (11) | `G01`, `K03`, `Q02`, `R12`, `S05`, `T02`, `T05`, `X04`, `Z01`, `Z02`, `Z03` | Remaining HLSL Naga struct-array emit (`G01`); `x86_64` 32→64-bit Multiboot trampoline & Linux `kbuild`/`sparse` (`K03`); Linux ASan/LSan & full campaign (`Q02`); `PickedFile.display_name(&self)` (`R12`); `TcpStream.peer_addr`/`Net.resolve_host` runtime + host plumbing (`S05`); arbitrary `main()` default recording (`T02`); `NativeGpuDriver::submit_copy` / real Metal `SLMDEVR1` CLI (`T05`); full mobile/cross-OS packaging (`X04`); Rust M-clean >=90% (`Z01`); open-package translation >=85% (`Z02`); self-hosted parity beyond C backend (`Z03`) |

*(Note: `V03`, `W03`, and `Q06` each appear in two Wave 2 rows; unique count across Section A is exactly **40** orders: `B05, C01, D09, E01, E08, F03, F04, G01, G06, G07, G11, G12, K03, Q02, Q04, Q06, Q08, R12, S04, S05, S07, T02, T05, V03, W01, W03, X03, X04, X07, X08, X10, Y05, Y06, Y07, Y11, Z01, Z02, Z03, Z04, Z05`.)*

## Section B · Implemented provisional orders — separated by remaining qualification (41)

All 41 orders below are marked **Implemented** in [FEATURES.md](FEATURES.md).

### Performance / scale qualification (quiet-host or cluster load)
- `M02` (LP02 `3.044x` vs `3x` checkpoint cost), `M04` (`w4=80.3%` idle vs `60.0%` under swarm load), `Q03` (paired quiet-host benchmark campaign), `R18` (quiet-host cold-start paired check, 2% time / 1% size), `V02` (A33/Linux/AArch64 drift), `V04` (cross-OS vector/PGO perf), `Y09` (`53.63 ms` vs `50 ms` busy-host).

### External hardware, devices, people, signing, money, or cross-OS CI
- **Cross-OS / CI / sanitizers:** `C05` (Windows `9,000 ms` proof budget), `C06`, `D05` (sanitizers), `D06` (cross-OS size CI), `L12`, `P05`, `P08`, `Q05` (`tools/ci.sh` hook in Wave 1H + human trials), `R02`, `R19` (9-run cross-OS freeze bar), `S06` (Linux epoll fast-poll), `T07` (GUI IDEs), `Y08` (live Windows CI), `Y12`.
- **Non-Apple GPUs / physical boards / phones / SDKs:** `G04`, `G08`, `G09`, `G10`, `K01`, `K02`, `M01`, `M03` (live CoreML/ANE probe in Wave 2F + cross-OS GPUs), `P07` (Android SDK + Linux Landlock/seccomp), `P09`, `X02` (IME/cross-OS), `X05` (midrange device matrix), `X06` (cross-browser/clean device), `X09` (non-Apple devices), `Y03` (120 fps/a11y/phones).
- **People / external decisions / hosting:** `T09` (human trials), `Y01`, `Y02`, `Y10` (external registry hosting/signing), `Z06` (owner decision on `OWNER-DECISION-DOSSIER.md`).

## Open orders

Anchor summary retained for `#open-orders` links from [FEATURES.md](FEATURES.md):

| Group | Orders |
| --- | --- |
| Section A (missing functionality, 40) | `B05`, `C01`, `D09`, `E01`, `E08`, `F03`, `F04`, `G01`, `G06`, `G07`, `G11`, `G12`, `K03`, `Q02`, `Q04`, `Q06`, `Q08`, `R12`, `S04`, `S05`, `S07`, `T02`, `T05`, `V03`, `W01`, `W03`, `X03`, `X04`, `X07`, `X08`, `X10`, `Y05`, `Y06`, `Y07`, `Y11`, `Z01`, `Z02`, `Z03`, `Z04`, `Z05` |
| Section B (qualification only, 41) | `C05`, `C06`, `D05`, `D06`, `G04`, `G08`, `G09`, `G10`, `K01`, `K02`, `L12`, `M01`, `M02`, `M03`, `M04`, `P05`, `P07`, `P08`, `P09`, `Q03`, `Q05`, `R02`, `R18`, `R19`, `S06`, `T07`, `T09`, `V02`, `V04`, `X02`, `X05`, `X06`, `X09`, `Y01`, `Y02`, `Y03`, `Y08`, `Y09`, `Y10`, `Y12`, `Z06` |

## Earlier baseline observations (retained for audit continuity)

| Area | Evidence | Remaining work |
| --- | --- | --- |
| C05 proof budget | [Linux](https://github.com/robzilla1738/slime/actions/runs/53019690621/job/164169543630) proved the map in `6,894 ms` (`69/69`). [Windows](https://github.com/robzilla1738/slime/actions/runs/53019690621/job/164169543923) passed `66/67` (`9,226 ms`). | Keep the `9,000 ms` limit on Windows. |
| R18 time and size | [Last paired run](https://github.com/robzilla1738/slime/actions/runs/53018276564) failed paired Hello `1.30 -> 1.34 ms`. | Repeat original protocol on quiet host keeping 2% time and 1% size limits. |
| M02 checkpoint cost | [#480](https://github.com/robzilla1738/slime/pull/480) and [#481](https://github.com/robzilla1738/slime/pull/481) retain bounds, trap spans and alias checks. | LP02 median `3.044x` remains above `3x`. |
| C01 portability and size | Two native Windows TSan cases and whole-runtime line target remain unresolved. | Keep original coverage and limits; `FULL_RUNTIME_RATCHET_LINES = 46_397` enforced by `check_contracts.py`. |
| Hardware and people | Physical GPU/board/phone matrices, power loss, real audio, clean installs, external audit, usability and security contact remain open where specified. | Attach exact hardware, signed evidence and human decisions to each original brief. No public release. |
