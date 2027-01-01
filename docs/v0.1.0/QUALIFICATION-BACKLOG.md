# Slime 0.1.0 qualification backlog

[Feature progress](FEATURES.md) · [Acceptance targets](SCORECARD.md) · [Previous measurements](STABILIZATION.md) · [Handoff](HANDOFF.md)

The owner prioritized complete, honest functionality on December 31, 2026. Keep one [integration / development line](https://github.com/robzilla1738/slime/tree/v0.1.0/integration). Focused checks gate each merge; the final pre-`Q10` workspace verification sweep runs next before locking the immutable `Q10` candidate.

Live snapshot at integration [`965616a16f9c`](https://github.com/robzilla1738/slime/commit/965616a16f9c89d3fe5547b8822d0cb00fd9845f) / ledger [`d9d6ec594691`](https://github.com/robzilla1738/slime/commit/d9d6ec594691b52a2db75d30d795bc09468ca588): **94 accepted**, **82 provisional** (**76 implemented** awaiting perf/scale, hardware/devices, people/money/signing, or cross-OS CI; **6 kept honestly `Missing functionality`** for multi-year moonshot or missing-SDK scope), **0 building**, **0 in review**, **0 held**, **1 unclaimed** (`Q10` — final 177th order!) — **170 of 177 orders** have confirmed implementations (**10/10 Wave 1 + 7/7 Wave 2 + 5/5 Wave 3 + `Q09` merged**).

## Merged Wave 3, stabilization & `Q09` PRs (after Wave 2 `c49bd662`)

| Wave / Order | PR | Integration merge | Summary |
| --- | --- | --- | --- |
| Wave 2 tracker refresh | [#577](https://github.com/robzilla1738/slime/pull/577) | `6e7fd0a5` | Docs-only Wave 2 snapshot (`165/177` implemented) |
| Wave 3B (`D09, Y06`) | [#578](https://github.com/robzilla1738/slime/pull/578) | `11059136` | RFC 9649 `ALPH`+`VP8 ` alpha lossy WebP & `ANMF` blending (verified vs `cwebp`/`dwebp`); genuine Slime `par for` disjoint-index writes in `dataframe` (VM & JIT) |
| Wave 3A (`K03, G07`) | [#579](https://github.com/robzilla1738/slime/pull/579) | `7ce5995f` | Real 32→64-bit Multiboot1 long-mode trampoline booted live in `qemu-system-x86_64` (`EFER.LMA=1`, `0x2BADB002`); `stage.fused_mir_fn` execution in `slime-vm` (`Filter`/`Reduce`/`PrefixScan`/`Scatter`) |
| Wave 3D (`Y07`) | [#580](https://github.com/robzilla1738/slime/pull/580) | `a3323f7d` | Hardware ray-query IR, Metal 2.4+/3.0 MSL (`xcrun metal`), Vulkan 1.4 `SPV_KHR_ray_query` SPIR-V (`spirv-val` on Debian 12 Linux x86-64), Naga-validated WGSL software-BVH fallback |
| Wave 3C (`X08`) | [#583](https://github.com/robzilla1738/slime/pull/583) | `ac476b8d` | Server-side TLS 1.2/1.3 in `apps/slime_shop/product` (`Tls.server_ctx`/`tls_ctx.accept`, `; Secure` cookies, `https://` Origin checks, slowloris recovery, fail-closed CLI/cert controls) |
| Wave 3E (`M04`) | [#581](https://github.com/robzilla1738/slime/pull/581) | `17ddb5c3` | Promoted `crates/slime-cluster` into root Cargo workspace (33 crates, `#![forbid(unsafe_code)]`) and wired `place_mir_compute_graph` to `slime-mir::compute_graph::ComputeGraph` with fault-injected TCP recovery |
| Pre-Q09 stabilization | [#582](https://github.com/robzilla1738/slime/pull/582) | `7c9ef02d` | Fixed native `Chan.bounded(1)` refill wake deadlock (macOS + E2B Debian 12 Linux ASan+LSan `detect_leaks=1`+UBSan); closed both Wave 2G C runtime notes |
| `wasm-ld` ICF guard | [#584](https://github.com/robzilla1738/slime/pull/584) | `5bb01b9a` | Fixed `wasm-ld` `--icf=safe` guard (`--target web --release` clean) |
| Post-Wave-3E doc sync | [#585](https://github.com/robzilla1738/slime/pull/585) | `fb8341fa` | Synced `spec_facts` & docs after Wave 3E workspace promotion |
| Linux Vulkan + GCC 12 | [#586](https://github.com/robzilla1738/slime/pull/586) | `f6637b84` | SPIR-V §2.4 binding-scan fix; E2B Debian 12 live Vulkan 1.3 Lavapipe `PROBE`/`COPY`/`DISPATCH` (`[52, 62, 72, 82]`)/`CREATE_TEX`/`READ_TEX`; GCC 12 `-Werror=sign-compare` fix in `slime_runtime_record.c` (all 5 C11 runtimes clean); cross-OS/arch/compiler DDC fixed point (`851643af...`) |
| `Q09` (local release rehearsal) | [#587](https://github.com/robzilla1738/slime/pull/587) | `965616a1` | `workflow_dispatch`-only `release.yml` (`rehearsal: true`), `14.50 MiB` toolchain archive, 150-crate + 66-package license/SBOM inventory, Ed25519 sign/verify + tamper controls, 2 clean offline installs, `0.1.0 -> 0.1.1` upgrade/rollback, 3-folder Wasm & Mach-O reproducibility (warm `0.903 s < 5 s`), draft release notes (`--missed` + `--second` recorded on ledger `d9d6ec594691`) |

Earlier merged batches also on `965616a16f9c`: `Z06` (#557 `9d753c4b`), all **10/10 Wave 1 PRs** (`1A` #565 `2942671a`, `1B` #566 `008f06d7`, `1C` #561 `45b6f6f6`, `1D` #559 `893c32c7`, `1E` #560 `c30a8be7`, `1F` #558 `b4511a93`, `1G` #564 `e6c9c7f6`, `1H` #574 `9a01f942`, `1I` #563 `da1b269d`, `1J` #562 `e51be7f2`), all **7/7 Wave 2 PRs** (`2A` #570 `e770635f`, `2B` #568 `e4265d5b`, `2C` #567 `9c1a5765`, `2D` #572 `6c3cbb23`, `2E` #573 `125a3800`, `2F` #571 `8a888027`, `2G` #576 `c49bd662`), Wave 1 tracker refresh (#569 `343c15d3`), and lockfile stabilization (#575 `c7b3cfcc`).

## Section A · Remaining multi-year / missing-SDK gaps (6 provisional orders)

Only these 6 orders stay honestly marked **Missing functionality** in [FEATURES.md](FEATURES.md).

| Order | Landed | Remaining software or raised-bar gap |
| --- | --- | --- |
| `D09` | RFC 9649 `ALPH`+`VP8 ` alpha lossy WebP & `ANMF` blending (verified vs `cwebp`/`dwebp`), GSUB/GPOS, SVG style/clip/filter/gradients/text, prog JPEG, PNG/WebP-lossless | AV1 pixel synth, MP3 Layer III, Opus SILK/CELT, H.264/HEVC/VP9/AV1 video, and VP8 inter-frames (`UnsupportedCodec`/`UnsupportedFeature`) |
| `Q06` | `66/66` in-tree packages pass `ecosystem_audit --strict-trusted` (0 issues, 121 tests) | Raised-bar 300-package ecosystem count and 5 outside projects/maintainers |
| `X04` | `slime run --device`, 5 Android JNI bindings, self-contained iOS sim build | Android SDK/Gradle/NDK absent on host (`build_android.sh` exits `BLOCKED`) and physical iOS/Android devices |
| `Z01` | `98/98` tests, strict RFC 8259 diagnostic parser (`72.61%` prod / `67.77%` test M-clean) | `>=90%` unedited functions and `0/26` (`0/100`) whole-package `slime check` |
| `Z02` | Real LP64 C `sizeof` + Blood v0.0.27 parser (`if let`/turbofish `>>`) | `>=85%` across 80 external open packages and `0/80` whole-package check |
| `Z03` | Self-hosted `compiler/` (`stage2 == stage3`, `examples 8/8`, `std 30/57`, `packages 99/133`) | Full 285k-LOC Rust parity (non-C backends, LSP, incremental DB, remaining std/packages) |

## Section B · Implemented provisional orders — perf, hardware, people & cross-OS (76)

All 76 orders below are marked **Implemented** in [FEATURES.md](FEATURES.md).

### Performance / scale qualification (quiet-host or cluster load)
- `B05` (quiet-host size/perf CI), `G07` (discrete GPU perf), `G08` (in-process zero-RPC perf + multi-vendor), `M02` (LP02 `3.044x` vs `3x` checkpoint cost), `M04` (4 physical GPU machines + quiet-host 80% scale), `Q03` (paired quiet-host benchmark campaign), `R18` (quiet-host cold-start 2% time / 1% size), `T02` (arbitrary `main()` ABI + quiet-host 30-pair `>=98%` throughput), `V02` (A33/Linux/AArch64 drift), `V03` (CPUID/HWCAP tuning + cross-OS vector perf), `V04` (cross-OS vector/PGO perf), `W01` (quiet-host perf), `Y05` (quiet-host `<1%` overhead), `Y06` (quiet-host large-dataset perf), `Y09` (`53.63 ms` vs `50 ms` busy-host).

### External hardware, devices, people, signing, money, or cross-OS CI
- **Cross-OS / CI / sanitizers:** `C01` (Windows TSan + whole-runtime line goal), `C05` (Windows `9,000 ms` proof budget), `C06`, `D05` (sanitizers), `D06` (cross-OS size CI), `E01`, `E08`, `L12`, `P05`, `P08`, `Q02` (Linux ASan/LSan + campaign), `Q04` (physical Linux/Windows + OS-native GUI), `Q05` (human trials + cross-OS CI), `Q09` (cross-OS second-machine rebuilds, `package-kit.sh --run-kit`, owner signing key, `slime-test-allocator` license), `R02`, `R12` (cross-OS dialogs), `R19` (9-run cross-OS freeze bar), `S04` (`100k`-socket/`1M`-task + OS-fiber fallback ops), `S05` (1-RTT AEAD/perf), `S06` (Linux epoll fast-poll), `S07` (Windows/Linux ARM64), `T07` (GUI IDEs), `X03` (code signing + live Linux/Windows installs), `Y08` (live Windows CI), `Y11` (5 `Window.*` target/cap refusals), `Y12`, `Z04` (Windows MSVC bootstrap check; macOS ARM64 Clang 23 == Linux x86-64 GCC 12.2 == Clang 14.0.6 fixed point already proved!).
- **Non-Apple GPUs / physical boards / audio / SDKs:** `F03`, `G01` (upstream Naga 24.0.0 HLSL struct-array limit), `G04`, `G06` (physical Windows D3D12 `PROBE`; live Linux Vulkan 1.3 Lavapipe proved!), `G09`, `G10`, `G11`, `G12` (SG64/MPS `slime-gpu` provider + non-Apple GPUs), `K01`, `K02`, `K03` (physical bare-metal PC + full Linux kernel-headers kbuild/KASAN/lockdep), `M01`, `M03`, `P07` (Android SDK + Linux Landlock/seccomp), `P09`, `T05` (discrete GPU timing), `W03` (live Vulkan driver), `X02` (IME/cross-OS), `X05` (midrange device matrix), `X06` (cross-browser/clean device), `X07` (physical audio hardware), `X09` (non-Apple devices), `X10` (cross-browser/clean device), `Y03` (120 fps/a11y/phones), `Y07` (physical mid-range GPU 1M instances @ 60 fps + 4-machine multiplayer).
- **People / external decisions / hosting:** `F04` (independent non-macOS repro), `Q08` (human trials), `T09` (human trials), `X08` (clean OS installs + people + quiet-host perf), `Y01`, `Y02`, `Y10` (external registry hosting/signing), `Z05` (real-service access), `Z06` (owner decision on `OWNER-DECISION-DOSSIER.md`).

## Open orders

Anchor summary retained for `#open-orders` links from [FEATURES.md](FEATURES.md):

| Group | Orders |
| --- | --- |
| Section A (missing functionality, 6) | `D09`, `Q06`, `X04`, `Z01`, `Z02`, `Z03` |
| Section B (qualification only, 76) | `B05`, `C01`, `C05`, `C06`, `D05`, `D06`, `E01`, `E08`, `F03`, `F04`, `G01`, `G04`, `G06`, `G07`, `G08`, `G09`, `G10`, `G11`, `G12`, `K01`, `K02`, `K03`, `L12`, `M01`, `M02`, `M03`, `M04`, `P05`, `P07`, `P08`, `P09`, `Q02`, `Q03`, `Q04`, `Q05`, `Q08`, `Q09`, `R02`, `R12`, `R18`, `R19`, `S04`, `S05`, `S06`, `S07`, `T02`, `T05`, `T07`, `T09`, `V02`, `V03`, `V04`, `W01`, `W03`, `X02`, `X03`, `X05`, `X06`, `X07`, `X08`, `X09`, `X10`, `Y01`, `Y02`, `Y03`, `Y05`, `Y06`, `Y07`, `Y08`, `Y09`, `Y10`, `Y11`, `Y12`, `Z04`, `Z05`, `Z06` |

## Earlier baseline observations (retained for audit continuity)

| Area | Evidence | Remaining work |
| --- | --- | --- |
| C05 proof budget | [Linux](https://github.com/robzilla1738/slime/actions/runs/53019690621/job/164169543630) proved the map in `6,894 ms` (`69/69`). [Windows](https://github.com/robzilla1738/slime/actions/runs/53019690621/job/164169543923) passed `66/67` (`9,226 ms`). | Keep the `9,000 ms` limit on Windows. |
| R18 time and size | [Last paired run](https://github.com/robzilla1738/slime/actions/runs/53018276564) failed paired Hello `1.30 -> 1.34 ms`. | Repeat original protocol on quiet host keeping 2% time and 1% size limits. |
| M02 checkpoint cost | [#480](https://github.com/robzilla1738/slime/pull/480) and [#481](https://github.com/robzilla1738/slime/pull/481) retain bounds, trap spans and alias checks. | LP02 median `3.044x` remains above `3x`. |
| C01 portability and size | Two native Windows TSan cases and whole-runtime line target remain unresolved. | Keep original coverage and limits; `FULL_RUNTIME_RATCHET_LINES = 46_397` enforced by `check_contracts.py`. |
| Hardware and people | Physical GPU/board/phone matrices, power loss, real audio, clean installs, external audit, usability and security contact remain open where specified. | Attach exact hardware, signed evidence and human decisions to each original brief. No public release. |
