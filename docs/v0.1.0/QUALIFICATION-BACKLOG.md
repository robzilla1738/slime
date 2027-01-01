# Slime 0.1.0 qualification backlog

[Feature progress](FEATURES.md) · [Acceptance targets](SCORECARD.md) · [Previous measurements](STABILIZATION.md) · [Handoff](HANDOFF.md)

The owner prioritized complete, honest functionality on December 31, 2026. Keep one [integration / development line](https://github.com/robzilla1738/slime/tree/v0.1.0/integration). Focused checks gate each merge; pre-Q09 stabilization, full cross-platform CI, and quiet-host performance qualification run next before `Q09` and `Q10`.

Live snapshot at integration [`c49bd662bb50`](https://github.com/robzilla1738/slime/commit/c49bd662bb5084b5d08b6c294ca02c9bed0b7b5e) / ledger [`59bdbfed339a`](https://github.com/robzilla1738/slime/commit/59bdbfed339a): **94 accepted**, **81 provisional** (**71 implemented** awaiting perf/scale, hardware/devices, people/money/signing, or cross-OS CI; **10 kept honestly `Missing functionality`** for real unimplemented software or raised-bar scope), **0 building**, **0 in review**, **0 held**, **2 unclaimed** (`Q09`, `Q10`) — **165 of 177 orders** have confirmed implementations (**10/10 Wave 1 + 7/7 Wave 2 + PRs #569/#575 merged**).

## Merged Wave 1 + Wave 2 feature-completion PRs (17 PRs + Z06 + #569/#575)

| Wave / Order | PR | Integration merge | Summary |
| --- | --- | --- | --- |
| Z06 | [#557](https://github.com/robzilla1738/slime/pull/557) | `9d753c4b` | Moonshot protocol, macOS ARM64 results, verifier, and `OWNER-DECISION-DOSSIER.md` |
| Wave 1J (`Z01, Z02, Z03`) | [#562](https://github.com/robzilla1738/slime/pull/562) | `e51be7f2` | Strict RFC 8259 diagnostic JSON parser, Blood `if let`/turbofish `>>`, C `sizeof`, verified `stage2 == stage3` bootstrap |
| Wave 1F (`Y06, D09, X05`) | [#558](https://github.com/robzilla1738/slime/pull/558) | `b4511a93` | Parquet codecs/dict/page & row bounds, SVG filter/clip validation & GSUB LookupType 4, hypot-safe quats & strict LBS in `scene_3d` |
| Wave 1D (`M02, V04, T07, V02, B05`) | [#559](https://github.com/robzilla1738/slime/pull/559) | `893c32c7` | Nested `grad` DAG, `SLMRNG01` `target_triple` & `CompactRingWriter`, `Map`/`Set`/`Task` DWARF + `-O2`, `retain_filter` `nsw`/`nuw`, `mergefunc`/`--icf=safe` |
| Wave 1I (`Q06, Q02`) | [#563](https://github.com/robzilla1738/slime/pull/563) | `da1b269d` | 55/55 in-scope packages clean (`ecosystem_audit --strict-trusted`), `hal/mmio` obligations, 9/9 everyday idiomatic tasks across VM/JIT/native (`27/27`) |
| Wave 1A (`Q03, D06, L12`) | [#565](https://github.com/robzilla1738/slime/pull/565) | `2942671a` | Float `to_i32`/`to_i64`/`to_u64` parity, inline `@when mod` pruning & `matches_mangled_module_path`, `FnPrint`/`FnPrintln`/`FnDbg` inference & LSP `V05` default |
| Wave 1G (`S05, P05, P07, K03`) | [#564](https://github.com/robzilla1738/slime/pull/564) | `e6c9c7f6` | Unified `slime-net` protocols w/ CRLF/H3 guards, 3-crate `pub use`, Kotlin local-ref cleanup + variadic/C++ static, RV32 `boot.S` `t0` fix + PLIC IRQ + `Kbuild` `libkernel_core.o` |
| Wave 1E (`M03, G12, M04, X09`) | [#560](https://github.com/robzilla1738/slime/pull/560) | `c30a8be7` | `Conv2d.backward` + SafeTensors/GGUF/ONNX forward inference + exact CPU/Metal 4 SHA-256, `vDSP`/`MPS`/`BNNS` rows, `SLMCLST2` auth/replay-fenced cluster, native `batch=32` `X09` |
| Wave 1B (`T09, T02, C05, G01, T05 CLI`) | [#566](https://github.com/robzilla1738/slime/pull/566) | `008f06d7` | `slime repair` (`cli=51`, `Y11 verify OK`), default `RecordMode::Failed` on effectful 8-arg services, `check --verify-contracts`, `check --gpu-target`, `--record-gpu` `SLMDEVR1` |
| Tracker refresh (mid) | [#569](https://github.com/robzilla1738/slime/pull/569) | `343c15d3` | Docs-only Wave 1 snapshot |
| Wave 2C (`W03, B05, Q04`) | [#567](https://github.com/robzilla1738/slime/pull/567) | `9c1a5765` | Pure-`u32` Chrome WebGPU (`0/1,000` diffs) & Vulkan SPIR-V plumbing, `slime_asteroids` SHA-256 download manifest (`607 B`), Linux/Windows receipt branches & Chrome/app `gui_walk.py` |
| Wave 2A (`S04`, verified `S07/W01`) | [#570](https://github.com/robzilla1738/slime/pull/570) | `e770635f` | Cranelift JIT heap-frame coroutine lowering (`#![deny(unsafe_code)]`); verified `par_handles.rs` & wasm32 parking |
| Wave 2F (`Q06, M03, G12`) | [#571](https://github.com/robzilla1738/slime/pull/571) | `8a888027` | Final 5 packages clean, live Apple M5 Max CoreML/ANE probe, compiled-Slime native/Metal 4 GEMM bridge |
| Wave 2B (`Y11, G07, F03`) | [#568](https://github.com/robzilla1738/slime/pull/568) | `e4265d5b` | Clean-room `draft S03` front-end (`1,069/1,090`, `98.07%`), `Filter`/`Reduce`/`PrefixScan`/`Scatter` MIR fusion, `@cpu_gpu` `dispatch_live` + parallel Metal top-8 (`0.514 ms`) + Chrome WebGPU |
| Wave 2E (`V03, W03, C01`) | [#573](https://github.com/robzilla1738/slime/pull/573) | `125a3800` | `@lanes` HIR/check/lower/MIR wiring, `forks(start, n)` syntax & lowering, `slime_safe_core.slime` verification wiring |
| Wave 2D (`D09, Y06, Q06`) | [#572](https://github.com/robzilla1738/slime/pull/572) | `6c3cbb23` | Pure-Slime VP8 keyframe (`vp8.slime`) & OpenType updates, exact-byte `MemoryLimit` fix + parallel chunked Parquet, 6 Wave 2D packages clean |
| Wave 1C (`T05, W03, G06, G11, X07, E01, E08`) | [#561](https://github.com/robzilla1738/slime/pull/561) | `45b6f6f6` | `NativeGpuDriver::submit_copy`, `MTLMathModeSafe`, Vulkan 30 bindings/storage images/subgroup 1.2–1.3, D3D12 `COBJMACROS` compute runtime, OS RT audio thread scheduling, portable `e01`/`e08` harnesses (`46,329/46,397` C lines) |
| Wave 1H (`Z04, Z05, Q05, Q08, X03, X08, X10, Y05, Y07, F04`) | [#574](https://github.com/robzilla1738/slime/pull/574) | `9a01f942` | `--target c` DDC seed, `--history` migration replay, `tools/ci.sh` `Q05`, RSS + `slime dev --watch`, `0.1.1` `.deb`/`.so`/`.dSYM`, `slime_shop` updates, Chrome `web_host` + `host.rs` Array release, Chrome `slime_editor` vs LSP, Metal `SLMDEVR1` in `F04` kit |
| Lockfile stabilization | [#575](https://github.com/robzilla1738/slime/pull/575) | `c7b3cfcc` | Refreshed 9 stale `slime.lock` files (`ecosystem_audit --strict-trusted` **66/66 PASS**, `121` tests) |
| Wave 2G (`S05, R12, Y05` + 5 gate fixes) | [#576](https://github.com/robzilla1738/slime/pull/576) | `c49bd662` | `Net.resolve_host` & `TcpStream.peer_addr` (VM/JIT/native), `PickedFile.display_name`, RFC 6455 WS frame boundary recording, `native_reuse.rs` `lanes_metadata`, `c01_trusted_inventory` `810/653`, `w01_native_mcr_e2e`, empty `xcodebuild` guard (`710` fns, `slime-rt-c 4151/8000`) |

## Section A · Remaining software / raised-bar gaps (10 provisional orders)

These 10 orders stay honestly marked **Missing functionality** in [FEATURES.md](FEATURES.md).

| Order | Landed | Remaining software or raised-bar gap |
| --- | --- | --- |
| `D09` | VP8 keyframe, ANMF, GSUB/GPOS, SVG style/clip/filter/gradients/text, prog JPEG, PNG/WebP-lossless | AV1 pixel synth, MP3 Layer III, Opus SILK/CELT, H.264/HEVC/VP9/AV1 video, and VP8 inter-frames (`UnsupportedCodec`/`UnsupportedFeature`) |
| `K03` | QEMU `riscv32` PLIC IRQ VirtIO HTTP, `Kbuild` `libkernel_core.o`, `aarch64`/`x86_64` link skeletons | `x86_64` 32→64-bit Multiboot1 trampoline; live Linux `kbuild`/KASAN/lockdep/sparse |
| `M04` | Standalone `crates/slime-cluster` (`SLMCLST2` auth/replay-fenced TCP) + `packages/cluster` | Not yet wired into `slime-mir`/`slime-llvm` codegen (plus quiet-host `w4` scale) |
| `Q06` | `66/66` in-tree packages pass `ecosystem_audit --strict-trusted` (0 issues, 121 tests) | Raised-bar 300-package ecosystem count and 5 outside projects/maintainers |
| `X04` | `slime run --device`, 5 Android JNI bindings, self-contained iOS sim build | Android SDK/Gradle/NDK absent on host (`build_android.sh` exits `BLOCKED`) and physical iOS/Android devices |
| `X08` | Loopback HTTP Slime Shop product | Server-side TLS (`--tls` fails closed exit 2; `std/`/`runtime/` expose client TLS only), clean installs, people, perf |
| `Y07` | 3D SDF/MSDF text, BVH ray queries, live Chrome `slime_editor` inspector vs LSP | Hardware RT lowering in `slime-gpu` |
| `Z01` | `98/98` tests, strict RFC 8259 diagnostic parser (`72.61%` prod / `67.77%` test M-clean) | `>=90%` unedited functions and `0/26` (`0/100`) whole-package `slime check` |
| `Z02` | Real LP64 C `sizeof` + Blood v0.0.27 parser (`if let`/turbofish `>>`) | `>=85%` across 80 external open packages and `0/80` whole-package check |
| `Z03` | Self-hosted `compiler/` (`stage2 == stage3`, `examples 8/8`, `std 30/57`, `packages 99/133`) | Full 285k-LOC Rust parity (non-C backends, LSP, incremental DB, remaining std/packages) |

*(Pre-Q09 stabilization fixes also tracked: `contracts_v007_sync::chan_v007_wait_progress_and_non_scalar_payloads` macOS hang, coalesced HTTP `101`+WS frame in `07_http_requests_heap.inc`, `slime_net_v1_resolve_host` mutex review, and `packages/stream_parser/slime.lock` re-check after Wave 2G.)*

## Section B · Implemented provisional orders — perf, hardware, people & cross-OS (71)

All 71 orders below are marked **Implemented** in [FEATURES.md](FEATURES.md).

### Performance / scale qualification (quiet-host or cluster load)
- `B05` (quiet-host size/perf CI), `G07` (discrete GPU perf + `slime-vm` plan wiring), `G08` (in-process zero-RPC perf + multi-vendor), `M02` (LP02 `3.044x` vs `3x` checkpoint cost), `Q03` (paired quiet-host benchmark campaign), `R18` (quiet-host cold-start 2% time / 1% size), `T02` (arbitrary `main()` ABI + quiet-host 30-pair `>=98%` throughput), `V02` (A33/Linux/AArch64 drift), `V03` (CPUID/HWCAP tuning + cross-OS vector perf), `V04` (cross-OS vector/PGO perf), `W01` (quiet-host perf), `Y05` (quiet-host `<1%` overhead + coalesced `101`+frame edge), `Y06` (quiet-host large-dataset perf), `Y09` (`53.63 ms` vs `50 ms` busy-host).

### External hardware, devices, people, signing, money, or cross-OS CI
- **Cross-OS / CI / sanitizers:** `C01` (Windows TSan + whole-runtime line goal), `C05` (Windows `9,000 ms` proof budget), `C06`, `D05` (sanitizers), `D06` (cross-OS size CI), `E01`, `E08`, `L12`, `P05`, `P08`, `Q02` (Linux ASan/LSan + campaign), `Q04` (physical Linux/Windows + OS-native GUI), `Q05` (human trials + cross-OS CI), `R02`, `R12` (cross-OS dialogs), `R19` (9-run cross-OS freeze bar), `S04` (`100k`-socket/`1M`-task + OS-fiber fallback ops), `S05` (1-RTT AEAD/perf), `S06` (Linux epoll fast-poll), `S07` (Windows/Linux ARM64), `T07` (GUI IDEs), `X03` (code signing + live Linux/Windows installs), `Y08` (live Windows CI), `Y11` (5 `Window.*` target/cap refusals), `Y12`, `Z04` (Linux GCC vs Clang DDC bootstrap).
- **Non-Apple GPUs / physical boards / audio / SDKs:** `F03`, `G01` (upstream Naga 24.0.0 HLSL struct-array limit), `G04`, `G06` (physical Windows D3D12 `PROBE`), `G09`, `G10`, `G11`, `G12` (SG64/MPS `slime-gpu` provider + non-Apple GPUs), `K01`, `K02`, `M01`, `M03`, `P07` (Android SDK + Linux Landlock/seccomp), `P09`, `T05` (discrete GPU timing), `W03` (live Vulkan driver), `X02` (IME/cross-OS), `X05` (midrange device matrix), `X06` (cross-browser/clean device), `X07` (physical audio hardware), `X09` (non-Apple devices), `X10` (cross-browser/clean device), `Y03` (120 fps/a11y/phones).
- **People / external decisions / hosting:** `F04` (independent non-macOS repro), `Q08` (human trials), `T09` (human trials), `Y01`, `Y02`, `Y10` (external registry hosting/signing), `Z05` (real-service access), `Z06` (owner decision on `OWNER-DECISION-DOSSIER.md`).

## Open orders

Anchor summary retained for `#open-orders` links from [FEATURES.md](FEATURES.md):

| Group | Orders |
| --- | --- |
| Section A (missing functionality, 10) | `D09`, `K03`, `M04`, `Q06`, `X04`, `X08`, `Y07`, `Z01`, `Z02`, `Z03` |
| Section B (qualification only, 71) | `B05`, `C01`, `C05`, `C06`, `D05`, `D06`, `E01`, `E08`, `F03`, `F04`, `G01`, `G04`, `G06`, `G07`, `G08`, `G09`, `G10`, `G11`, `G12`, `K01`, `K02`, `L12`, `M01`, `M02`, `M03`, `P05`, `P07`, `P08`, `P09`, `Q02`, `Q03`, `Q04`, `Q05`, `Q08`, `R02`, `R12`, `R18`, `R19`, `S04`, `S05`, `S06`, `S07`, `T02`, `T05`, `T07`, `T09`, `V02`, `V03`, `V04`, `W01`, `W03`, `X02`, `X03`, `X05`, `X06`, `X07`, `X09`, `X10`, `Y01`, `Y02`, `Y03`, `Y05`, `Y06`, `Y08`, `Y09`, `Y10`, `Y11`, `Y12`, `Z04`, `Z05`, `Z06` |

## Earlier baseline observations (retained for audit continuity)

| Area | Evidence | Remaining work |
| --- | --- | --- |
| C05 proof budget | [Linux](https://github.com/robzilla1738/slime/actions/runs/53019690621/job/164169543630) proved the map in `6,894 ms` (`69/69`). [Windows](https://github.com/robzilla1738/slime/actions/runs/53019690621/job/164169543923) passed `66/67` (`9,226 ms`). | Keep the `9,000 ms` limit on Windows. |
| R18 time and size | [Last paired run](https://github.com/robzilla1738/slime/actions/runs/53018276564) failed paired Hello `1.30 -> 1.34 ms`. | Repeat original protocol on quiet host keeping 2% time and 1% size limits. |
| M02 checkpoint cost | [#480](https://github.com/robzilla1738/slime/pull/480) and [#481](https://github.com/robzilla1738/slime/pull/481) retain bounds, trap spans and alias checks. | LP02 median `3.044x` remains above `3x`. |
| C01 portability and size | Two native Windows TSan cases and whole-runtime line target remain unresolved. | Keep original coverage and limits; `FULL_RUNTIME_RATCHET_LINES = 46_397` enforced by `check_contracts.py`. |
| Hardware and people | Physical GPU/board/phone matrices, power loss, real audio, clean installs, external audit, usability and security contact remain open where specified. | Attach exact hardware, signed evidence and human decisions to each original brief. No public release. |
