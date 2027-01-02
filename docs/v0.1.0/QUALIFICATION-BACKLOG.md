# Slime 0.1.0 qualification backlog

[Feature progress](FEATURES.md) · [Acceptance targets](SCORECARD.md) · [Previous measurements](STABILIZATION.md) · [Handoff](HANDOFF.md)

## Consolidated Helium v2 candidate (`b5cea851`) · January 2, 2027

The [Q10 HOLD candidate dossier](evidence/orders/Q10/README.md) pins consolidated `v0.1.0/integration` at [`b5cea851e98059e8f4a3dc54c5988cc147ea5fd0`](https://github.com/robzilla1738/slime/commit/b5cea851e98059e8f4a3dc54c5988cc147ea5fd0) (21 independently reviewed Helium v2 tracks + `fix-consolidate` + `fix-lsan` staged on `v0.1.0/fix/helium-v2-staging` at `c820c074` and promoted with normal `--no-ff`). Ledger [`058bcb569260`](https://github.com/robzilla1738/slime/commit/058bcb569260d5cb8b0784ca8b2ad920003fc0d8) records **94 accepted**, **82 provisional** (**56 missed targets**), **1 building (`Q10`)**, **0 in review**, **0 held**, and **0 unclaimed**.

Implementation progress stays strictly separate from release qualification: **[FEATURES.md](FEATURES.md) counts 172 of 177 confirmed implementations** while closing all achievable in-tree Wave 2A and Wave 2B provisional software gaps (`S04`, `V04`, `S05`, `S06`, `R12`, `G08`, `G06`, `Y07`, `Y11` `1,095/1,095`, `X05`, `Y06`, `Q06`, `K01`, `Y10`, `Q09`, `P07`, `Q04`, `Q03`, `Q02`, `Q05`, `V03`, `T07`, `V02`, `W03`, `W01`, `M02`, `G09`, `G01` `57/57 frontend_err=0`, `C05`, `T05`, `T09`, `T02`, `M04`, `L12`, `X09`, `Q08`, `K03`, `X04`). Four orders stay honestly **`Missing functionality`**: **`D09`**, **`Z01`**, **`Z02`**, and **`Z03`** (details and exact metrics in [Q10/README.md](evidence/orders/Q10/README.md)).

Key remaining qualification blockers and owner decisions (none nerfed):
- **Size & budget guards:** release `slime` measures **`40,393,456 B`** (`c820c074`) vs `64783de0` (`39,859,952 B`, **`+1.34%`** > 1% cap), vs `cdc18ee3` (`32,885,376 B`, **`+22.83%`** > 1% cap), and vs `tools/ci_perf_baseline.json` (`40,722,312 B`, **`-0.81%`**); compact Linux x86-64 SDK kit measures **`12,992,364 B >= 10,000,000 B`** (`Q09`, cap unchanged); `C01` full runtime is `46,351 / 46,397` lines vs brief's `8,000`-line whole-runtime target (`slime-rt-c` core is `4,151 / 8,000`); `Q08 --scale-95k` dev-watch reload measures `505–571 ms` vs `50 ms`.
- **Remaining in-tree / cross-OS gaps:** `Z01` `SLIME-26` `78.88%` vs `>=90%` (`slime_check_ok=0/26`) and dynamic `OnceLock::get_or_init(f)`; `Z02` `log`/`kv` runtime capabilities and 5 cyclic `math/constructs` tests at 512-frame cap; `Z03` Wasm `Clock`, non-Apple GPU validation, and Rust compiler replacement decision; `D09` official conformance vectors, 1B fuzz/format, Opus `1.83x` paired (`1.2x` stretch); `M02` LP02 `3.044x > 3x`; `C05` Windows `9,226 ms > 9,000 ms`; `sdl3.pc` absent on E2B Linux image; `test_watch.rs:458` non-blocking `all_spans_within` follow-up; `c7_coff_repro.rs:19` parallel temp-dir race.
- **External `OWNER-LIST.md` & `Z06`:** all 45 scorecard rows (`A01`–`A45`) remain `OPEN` pending same-source qualification across Windows, Linux ARM64, macOS x86-64, non-Apple GPUs, physical phones/boards/audio hardware, quiet dual-host rigs, human trials, signing keys, security audit, and `Z06` moonshot decision (`OWNER-LIST.md` intentionally left unmodified past candidate freeze per `verify_candidate.py`).

## Prior consolidated candidate (`b93a3c68`) · January 1, 2027

The [Q10 HOLD candidate dossier](evidence/orders/Q10/README.md) pins consolidated `v0.1.0/integration` and `v0.1.0/development` at [`b93a3c689b2a251d895d5649764e6c43c6e95ec5`](https://github.com/robzilla1738/slime/commit/b93a3c689b2a251d895d5649764e6c43c6e95ec5) (41 independently reviewed Helium branches staged onto `v0.1.0/fix/jan-progress` at `1ebe028b` and merged with normal `--no-ff`). Ledger [`3358f988ec0c`](https://github.com/robzilla1738/slime/commit/3358f988ec0c0b677318f8e8249f5a8f872025c6) records **94 accepted**, **82 provisional** (**56 missed targets**), **1 building (`Q10`)**, **0 in review**, **0 held**, and **0 unclaimed**.

Implementation progress stays strictly separate from release qualification: **[FEATURES.md](FEATURES.md) counts 172 of 177 confirmed implementations** after flipping `Q06`, `S04`, `S05`, `W03`, and `P07` to `Implemented` (`Q06`: 308/308 manifests, 631 tests; `S04`: compact native/JIT `NetWait` + frame-drop LSan + secret `alloc_sz`; `S05`: surface H3 deadlines + shared `slime-io` `AdmissionBudget`; `W03`: non-view fork captures + trap-free Metal auto-dispatch + Linux `MSG_NOSIGNAL`; `P07`: Linux/macOS Clang 23 companion + freestanding `<inttypes.h>` + Landlock+seccomp sandbox + live multi-host parity). Four orders stay honestly **`Missing functionality`**: **`D09`**, **`Z01`**, **`Z02`**, and **`Z03`**.

Key remaining qualification blockers (none nerfed):
- **Size/perf guards:** release `slime-cli` grew `+21.21%` vs `cdc18ee3` (`39,842,208 B` on `50f090eb` vs `32,885,376 B` on `cdc18ee3`; exact `b93a3c68` measurement recorded in [Q10/README.md](evidence/orders/Q10/README.md)); Linux x86-64 compact SDK kit measures `12,849,908 B >= 10,000,000 B` (owner decision required; cap unchanged).
- **Non-blocking harness / cross-OS notes:** `g08_inproc_parity` shares a PID temp dir under parallel test threads (10/10 at `--test-threads=1`); `t13_live_c_libs` hardcodes `target/release/slime`; `bench/v06/w8/verify.mjs` pin drift; `sdl3.pc` absent on E2B Linux image (2 SDL3 runtime tests `MISSING_PKG`).
- **External `OWNER-LIST.md` & cross-OS campaign:** all 45 scorecard rows (`A01`–`A45`) remain `OPEN` until same-source qualification runs across Windows, Linux ARM64, macOS x86-64, physical GPUs/devices/boards, audio hardware, quiet dual-host rigs, human trials, signing keys, and security audit.

## January 1 implementation review (prior staging history)

[Staging evidence and reproduction](evidence/orders/Q10/january-progress.md) · [Current status](HANDOFF.md)

At 87b5b845 self-hosted stages two and three matched at 1,306,280
bytes. Scope cleanup grew the executable by 18.26% compared to
1,104,616. Tagged payloads, nested rows and full media VM memory and
timing remain open. A bounded combined media VM probe reached 270 s.
The Blood reader grew 3.31% to 2,707,552 release bytes. The OpenType
and SVG native driver changes grew it by 1.11% and 1.10% respectively.
The HTTP/3 VM and JIT bridge grew the debug CLI from 167,435,504 to
179,383,328 bytes across development checkpoints. Measure release
builds against the last qualified result. All size targets still apply.

After cf98d065 the two bootstrap stages match at 1,341,096 bytes,
2.67% larger than 1,306,280. Tagged payloads and nested table ownership
now pass the focused lifetime checks. The combined optimized CLI at
0f6b9d5d was 39,205,632 bytes, up 11.14% from 35,277,328 at 3fc6c340.
Recheck size against the qualified baseline, including transport archives
and the installed SDK. These local deltas are for tracking only.

At 49bec038 the self-hosted stage executable was 1,358,376 bytes, 1.29% above the prior 1,341,096 byte checkpoint. This is a local delta and still needs qualified baseline comparison.

The [300-library audit](evidence/orders/Q06/inventory300.md) passed
locally at 1c001f34, including 296 grant-free libraries. Review older
packages for independent client coverage and keep per-target growth,
fuzzing, compatibility, downgrade and five permitted outside projects
open. The MP4 movie clock driver grew by 49,840 bytes (1.13%) over
9ba48241. WAV changes added 16,816 bytes to the driver. Recheck
guarded binaries against the last qualified build.

Self-hosted stages two and three matched at 1,104,456 bytes at
31570944. Earlier steps grew from 1,069,928 to 1,087,416 bytes
(1.63%) and then to 1,104,088 (1.53%). Track peak memory and
temporary cleanup separately from linear allocation scaling.
Keep the 1% size limit against the last qualified build.

The compact buffer case uses 52 KiB against the original 128 KiB limit.
All 26 Bitmap tests plus the independent flip test passed in Blood and
Slime JIT. The original 26-allocation compaction leak remains fixed in
the combined checks. Wider resource shapes and cross-platform coverage
remain open. Rebuild dependent native code for the changed internal layout.

Earlier observations follow for comparison.

At 8aa223a4 the self-hosted compiler grew from 967,288 to 984,168 bytes
(1.75% over the prior stage). Compare to the last qualified build and meet
the 1% size guard before release. Two native client runs exited with empty
stderr and passed unchanged on rerun. This also happened in the later
mixed-layout reflection test. Investigate before qualification.
The package audit at fb5f0204 found 225 top-level packages, 233 manifests
and 227 grant-free manifests. Additional devices and external use remain open.

Keep all five original gaps below open. Four additional provisional orders contain missing functionality. W03 rejects enclosing writes and runs plain worlds in parallel. Read-only slices of plain elements now run in parallel. Nested and owned state still need coverage. Column layout and GPU dispatch remain open. S04 needs compact continuations for the remaining wait shapes. S05 needs safe Slime access to protected HTTP/3. P07 needs platform coverage for its compiler bundle. The owner approved adding locked QUIC/TLS libraries and preparing a local companion Clang bundle with license notices. The native HTTP/3 transport and grant provider are staged. Safe Slime and cross-engine support remain open.

At 8e71951f the AVIF grid driver reached 3,560,760 bytes, an increase of 34,624 over its parent. Measure the combined media footprint and filter stripe scratch allocations against the qualified build. Keep high bit depth, other derived images and inter streams open. Measure table growth and snapshot size with the extra counter. The relational batch brings the catalog to 205 top-level packages, 213 audited manifests and 207 grant-free manifests. Preserve the individual three-agent review and grant checks as the catalog grows.

At 4c49ea38 the VM has seven standard cases left. The self-hosted compiler grew to 882728 bytes in the table work. Check the final native layouts and callback costs. Track the 3.26% Rational reader growth, exact binary64 formatting cost for extreme exponents, B picture reordering and the scheduler under sustained nesting. The 195 top-level packages include new signal processing and compression libraries. No external project or device evidence is implied.

At 18c1fe3c the native packed swap corruption below is fixed. The standard VM has ten outstanding cases. Track the larger compiler stage, complex text shaping, B pictures, interlacing and the media driver's increase to 3,438,456 bytes. Keep the independent native byte-vector and scope-exit checks in final qualification.

At 4948c224 the AV1 preset 10 failure below is resolved. VP9 superframes, segmentation and temporal prediction have focused proof. Full conformance and physical testing remain open. The self-hosted executable reached 815,720 bytes. Twelve standard tests, native collection layouts and larger compiler execution remain open. The SemVer reader grew 2.71% to 2,115,280 bytes. Track insertion-sort scaling and 16 outstanding Blood packages. An independent big-integer client also exposed native packed swap corruption. The fix must land before relying on native byte-vector reversal.

At c0f3eed5, temporal AV1 motion vectors still fail the documented SVT preset 10 restart. The self-hosted compiler increased from 731,512 to 748,712 bytes and the media driver grew by 68,160 bytes. The Blood reader grew 3.52% and reports allocation-budget violations at function exit. Keep instruction-level enforcement, the other 17 Blood packages, full standard library execution and guarded size comparisons open. The developer library batch brings the top-level count to 175 of 300. Manifest counts include nested projects.

The following measurements guide optimization. They do not waive the 2% time and 1% size limits for guarded programs. Compare guarded artifacts with the last qualified build on a quiet host.

- Migration batch wall time increased about 3% under concurrent load. The development port tool grew 5.69% versus its preceding change. Repeat on the qualified host.
- The self-hosted compiler grew from 424,456 through 457,992 to 475,352 bytes. The media development client grew from 1,431,784 to 1,466,856 bytes with predictive AVC.
- At 325ac398 the stage-two compiler measured 613,512 bytes. The VP9 WebM client measures 3,041,080 bytes. The C port reader grew 6.45% to 1,783,808 bytes. These are development observations.
- Keep cross-platform CI, hardware, device, external project, maintainer and signing evidence separate from implementation. The owner has authorized no release.

- The development migrator went from 9,770,096 to 10,089,552 bytes. The optimized port tool went from 1,451,088 to 1,544,176 to 1,582,992 bytes.
- Later self-hosted binaries measured 509,080 then 526,360 bytes. Opus decoding grew the media development client to 2,100,376 bytes. The JIT development archive measured 14,402,272 bytes after direct lock support. The separate debug HTTP/3 echo example was 11,255,440 bytes.

- At 4811b083 the self-hosted binary measured 544,488 bytes and the AV1 development client 2,252,584 bytes. A macOS rehearsal measured a 15,364,492-byte core and a separate 90,933,475-byte Clang archive before two subsequent fixes. Rebuild both together for qualification. The Apple SDK, direct ABI parity and other host platforms remain open.

- The Go match depth test passed on native Slime and took 3.24 seconds on JIT against the original one-second bound. Keep the JIT timing miss open. The port tool grew to 1,675,776 bytes (+2.37% over the preceding ANSI build).
- At e1e7d199 the latest individual builds measured 562,728 bytes for stage two, 2,537,416 for the media development client and 14,484,520 for the JIT archive. WebSocket stream capture added 577 bytes of object text and 9,216 bytes of static data. Measure the combined guarded artifacts against the qualified baseline.

- The latest individual measurements through 18fc0a3f are 664,296 bytes for stage two, 3,093,032 for the MP4 client, 1,897,296 for the optimized C reader and 10,240,992 for the development Rust reader. The [local CI checks](evidence/orders/Q10/combined-checks.md) passed after fixing two cumulative failures. They do not establish other host or final candidate results.

## December 31 history

Historical snapshot at integration [`c0506c6e7800`](https://github.com/robzilla1738/slime/commit/c0506c6e78006f49b200eb2855531b8f7810a22e) / ledger [`d9d6ec594691`](https://github.com/robzilla1738/slime/commit/d9d6ec594691b52a2db75d30d795bc09468ca588): **94 accepted**, **82 provisional** (**77 implemented** awaiting perf/scale, hardware/devices, people/money/signing, or cross-OS CI; **5 kept honestly `Missing functionality`** for multi-year moonshots), **0 building**, **0 in review**, **0 held**, **1 unclaimed** (`Q10` — final 177th order!) — **171 of 177 orders** have confirmed implementations (**10/10 Wave 1 + 7/7 Wave 2 + 5/5 Wave 3 + 9/9 Wave 4 + `Q09` merged**).

## Merged Wave 4 PRs (after `Q09` `965616a1`)

| Wave / Order | PR | Integration merge | Summary |
| --- | --- | --- | --- |
| Post-Wave-3/Q09 tracker | [#588](https://github.com/robzilla1738/slime/pull/588) | `eb366bff` | Docs-only post-Wave-3 + post-`Q09` snapshot (`170/177` implemented) |
| Wave 4F (`X04`) | [#591](https://github.com/robzilla1738/slime/pull/591) | `262f50c5` | Live iOS 27.0 Simulator (`iPhone 18 Pro`) install/launch/self-check (`SLMRUN02` `2,872 B` crash replay) + real Android `--host-jni` live JVM `mobile_core` execution (`JNI_HOST_CHECK_OK`) |
| Wave 4C (`Z02`) | [#589](https://github.com/robzilla1738/slime/pull/589) | `261577a6` | Lowered Blood `if let`/`while let`/closures/`match` guards/`::`, Go zero-prefix `?`, TS NaN-safe `Math.max`/`min` + mutating receivers (`29/29` parity vs `clang`/`go`/`node`) |
| Wave 4H (`Q06`) | [#592](https://github.com/robzilla1738/slime/pull/592) | `9b4a15e9` | Added 15 zero-grant, zero-`trusted` everyday Slime packages; `ecosystem_audit.py --strict-trusted` **`81/81` PASS (`153` tests, `75` grant-free, `0` failed)** |
| Wave 4A (`Z03`) | [#590](https://github.com/robzilla1738/slime/pull/590) | `fcd427de` | Self-hosted `compiler/` expansion with verified `stage2 == stage3` |
| Wave 4G (`D09`) | [#593](https://github.com/robzilla1738/slime/pull/593) | `6ec73d1f` | Pure-Slime ISO/IEC 11172-3 MPEG-1 Layer III (`MP3`) PCM decoder (`corr=1.000000` vs `ffmpeg` & `afconvert`) + verified OpenType `cmap` fmt 12 / `GPOS` fmt 1 / `GSUB` type 1 |
| Wave 4E (`Y07, G07, G01`) | [#595](https://github.com/robzilla1738/slime/pull/595) | `a625d69c` | Live Apple M5 Max Metal 4 ray-query MSL (`MTLAccelerationStructure`), all 5 fused `ComputeGraph` patterns on Metal 4, and HLSL split storage-struct-array emit (**`501/501 build_ok, lower_err=0, naga_err=0`**) |
| Wave 4D (`M04`) | [#594](https://github.com/robzilla1738/slime/pull/594) | `fae8121a` | Top-level `slime cluster {plan,worker,run,verify}` (`cli=52`) wired to compiler MIR placement & live multi-process `SLMCLST2` TCP with real `SIGKILL` recovery + `packages/cluster` topology JSON |
| Wave 4B (`Z01`) | [#596](https://github.com/robzilla1738/slime/pull/596) | `a527e79f` | Cut `M_AMBIGUOUS_NOT` `-64.8%` (`1,443 -> 508`), raised `SLIME-26` strict M-clean prod fns `72.68% -> 73.94%` (`slime-syntax 93.68%`), fixed `compute_super_glob_lines` + sibling re-exports |
| Wave 4A-2 (`Z03`) | [#597](https://github.com/robzilla1738/slime/pull/597) | `c0506c6e` | Payload enums + `match` guards + `for`-in lowering on VM & C, sound `comptime for f in T.fields`, module-scoped `E0406` (`std` `parse 56/57` / `check 49/57` `86.0%`, `packages` `check 131/150` `87.3%`, `examples 8/8`, `stage2 == stage3` `6b1063e5...`) |

Earlier merged batches also on `c0506c6e7800`: `Q09` (#587 `965616a1`), **5/5 Wave 3 PRs** (`3A` #579 `7ce5995f`, `3B` #578 `11059136`, `3C` #583 `ac476b8d`, `3D` #580 `a3323f7d`, `3E` #581 `17ddb5c3`), stabilization PRs (`#582`, `#584`, `#585`, `#586`), **7/7 Wave 2 PRs** (`#567`–`#576`), **10/10 Wave 1 PRs** (`#558`–`#574`), `Z06` (#557), `#569`, `#575`, and `#577`.

## Section A · Remaining multi-year moonshot gaps (5 provisional orders)

These five were the original recorded gaps. The January notes and [tracker](FEATURES.md) supersede the counts and implementation details below.

| Order | Landed | Remaining software or raised-bar gap |
| --- | --- | --- |
| `D09` | Pure-Slime MP3 (`corr=1.000000`), RFC 9649 `ALPH`+`VP8 ` alpha lossy WebP & `ANMF`, OpenType `cmap`12/`GPOS`1/`GSUB`1, SVG style/clip/filter/gradients/text, prog JPEG, PNG/WebP-lossless | AV1 pixel synth, Opus SILK/CELT, H.264/HEVC/VP9/AV1 video, and VP8 inter-frames (`UnsupportedCodec`/`UnsupportedFeature`) |
| `Q06` | `81/81` in-tree packages pass `ecosystem_audit --strict-trusted` (`153` tests, `75` grant-free, `0` failed, `trusted_unverified_self=[]`) | Raised-bar `300`-package ecosystem count and `5` external projects/maintainers |
| `Z01` | `98/98` tests, strict RFC 8259 JSON parser, `M_AMBIGUOUS_NOT` `-64.8%`, `SLIME-26` `73.94%` strict M-clean prod (`slime-syntax 93.68%`) | `>=90%` unedited functions and `0/26` (`0/100`) whole-package `slime check` |
| `Z02` | LP64 C `sizeof`, Blood `if let`/`while let`/closures/guards/`::`, Go `?`, TS NaN-safe `Math.max`/`min` (`29/29` parity vs `clang`/`go`/`node`) | `>=85%` across `80` external open packages |
| `Z03` | Self-hosted `compiler/` payload enums, `match` guards, `for`-in, sound `comptime T.fields`, `std` `check 49/57` (`86.0%`), `packages` `check 131/150` (`87.3%`), `examples 8/8`, `stage2 == stage3` | Full 285k-LOC Rust parity (non-C backends, LSP, incremental DB `A17`, remaining `8` `std` + `19` `packages` files) |

## Section B · Implemented provisional orders — perf, hardware, people & cross-OS (77)

This was the December classification. January review identified missing functionality in S04, S05 and P07.

### Performance / scale qualification (quiet-host or cluster load)
- `B05` (quiet-host size/perf CI), `G07` (discrete GPU perf), `G08` (in-process zero-RPC perf + multi-vendor), `M02` (LP02 `3.044x` vs `3x` checkpoint cost), `M04` (4 physical GPU machines + quiet-host 80% scale), `Q03` (paired quiet-host benchmark campaign), `R18` (quiet-host cold-start 2% time / 1% size), `T02` (arbitrary `main()` ABI + quiet-host 30-pair `>=98%` throughput), `V02` (A33/Linux/AArch64 drift), `V03` (CPUID/HWCAP tuning + cross-OS vector perf), `V04` (cross-OS vector/PGO perf), `W01` (quiet-host perf), `Y05` (quiet-host `<1%` overhead), `Y06` (quiet-host large-dataset perf), `Y09` (`53.63 ms` vs `50 ms` busy-host).

### External hardware, devices, people, signing, money, or cross-OS CI
- **Cross-OS / CI / sanitizers:** `C01` (Windows TSan + whole-runtime line goal), `C05` (Windows `9,000 ms` proof budget), `C06`, `D05` (sanitizers), `D06` (cross-OS size CI), `E01`, `E08`, `L12`, `P05`, `P08`, `Q02` (Linux ASan/LSan + campaign), `Q04` (physical Linux/Windows + OS-native GUI), `Q05` (human trials + cross-OS CI), `Q09` (cross-OS second-machine rebuilds, `package-kit.sh --run-kit`, owner signing key, `slime-test-allocator` license), `R02`, `R12` (cross-OS dialogs), `R19` (9-run cross-OS freeze bar), `S04` (`100k`-socket/`1M`-task + OS-fiber fallback ops), `S05` (1-RTT AEAD/perf), `S06` (Linux epoll fast-poll), `S07` (Windows/Linux ARM64), `T07` (GUI IDEs), `X03` (code signing + live Linux/Windows installs), `Y08` (live Windows CI), `Y11` (5 `Window.*` target/cap refusals), `Y12`, `Z04` (Windows MSVC bootstrap check; macOS ARM64 Clang 23 == Linux x86-64 GCC 12.2 == Clang 14.0.6 fixed point already proved!).
- **Non-Apple GPUs / physical boards / audio / mobile / SDKs:** `F03`, `G01` (`501/501 build_ok, lower_err=0, naga_err=0`; cross-OS GPU runs remain), `G04`, `G06` (physical Windows D3D12 `PROBE`; live Linux Vulkan 1.3 Lavapipe proved!), `G09`, `G10`, `G11`, `G12` (SG64/MPS `slime-gpu` provider + non-Apple GPUs), `K01`, `K02`, `K03` (physical bare-metal PC + full Linux kernel-headers kbuild/KASAN/lockdep), `M01`, `M03`, `P07` (Android SDK + Linux Landlock/seccomp), `P09`, `T05` (discrete GPU timing), `W03` (live Vulkan driver), `X02` (IME/cross-OS), `X04` (physical iPhone/Android devices, Android SDK/Gradle APK, App Store/Play Store accounts), `X05` (midrange device matrix), `X06` (cross-browser/clean device), `X07` (physical audio hardware), `X09` (non-Apple devices), `X10` (cross-browser/clean device), `Y03` (120 fps/a11y/phones), `Y07` (1M instances @ 60 fps on mid-range GPU + 4-machine multiplayer).
- **People / external decisions / hosting:** `F04` (independent non-macOS repro), `Q08` (human trials), `T09` (human trials), `X08` (clean OS installs + people + quiet-host perf), `Y01`, `Y02`, `Y10` (external registry hosting/signing), `Z05` (real-service access), `Z06` (owner decision on `OWNER-DECISION-DOSSIER.md`).

## Open orders

Anchor summary retained for `#open-orders` links from [FEATURES.md](FEATURES.md):

| Group | Orders |
| --- | --- |
| Remaining `Missing functionality` (4) | `D09`, `Z01`, `Z02`, `Z03` |
| Other provisional orders — software shipped, qualification / external / perf open (78) | `B05`, `C01`, `C05`, `C06`, `D05`, `D06`, `E01`, `E08`, `F03`, `F04`, `G01`, `G04`, `G06`, `G07`, `G08`, `G09`, `G10`, `G11`, `G12`, `K01`, `K02`, `K03`, `L12`, `M01`, `M02`, `M03`, `M04`, `P05`, `P07`, `P08`, `P09`, `Q02`, `Q03`, `Q04`, `Q05`, `Q06`, `Q08`, `Q09`, `R02`, `R12`, `R18`, `R19`, `S04`, `S05`, `S06`, `S07`, `T02`, `T05`, `T07`, `T09`, `V02`, `V03`, `V04`, `W01`, `W03`, `X02`, `X03`, `X04`, `X05`, `X06`, `X07`, `X08`, `X09`, `X10`, `Y01`, `Y02`, `Y03`, `Y05`, `Y06`, `Y07`, `Y08`, `Y09`, `Y10`, `Y11`, `Y12`, `Z04`, `Z05`, `Z06` |

## Earlier baseline observations (retained for audit continuity)

| Area | Evidence | Remaining work |
| --- | --- | --- |
| C05 proof budget | [Linux](https://github.com/robzilla1738/slime/actions/runs/53019690621/job/164169543630) proved the map in `6,894 ms` (`69/69`). [Windows](https://github.com/robzilla1738/slime/actions/runs/53019690621/job/164169543923) passed `66/67` (`9,226 ms`). | Keep the `9,000 ms` limit on Windows. |
| R18 time and size | [Last paired run](https://github.com/robzilla1738/slime/actions/runs/53018276564) failed paired Hello `1.30 -> 1.34 ms`. | Repeat original protocol on quiet host keeping 2% time and 1% size limits. |
| M02 checkpoint cost | [#480](https://github.com/robzilla1738/slime/pull/480) and [#481](https://github.com/robzilla1738/slime/pull/481) retain bounds, trap spans and alias checks. | LP02 median `3.044x` remains above `3x`. |
| C01 portability and size | Two native Windows TSan cases and whole-runtime line target remain unresolved. | Keep original coverage and limits; `FULL_RUNTIME_RATCHET_LINES = 46_397` enforced by `check_contracts.py`. |
| Hardware and people | Physical GPU/board/phone matrices, power loss, real audio, clean installs, external audit, usability and security contact remain open where specified. | Attach exact hardware, signed evidence and human decisions to each original brief. No public release. |

### Follow-ups 58–64

Recheck the 10,402,848-byte development migrator, 680,904-byte stage-two compiler and 3,197,352-byte HEVC MP4 client on the qualified host. Track the software binary64 cost separately. The package audit at b655873e covered 151 manifests including 145 without grants. The unsigned 128-bit gap found here is fixed in cfe8ea06. See [focused results](evidence/orders/Q10/january-progress.md#staged-follow-ups-5864).

### Follow-ups 65–70

Stage two reached 697,720 bytes. Check Clang unsigned 128-bit support on each target and retain signed 128-bit execution as implementation work. The media driver measured 3,232,680 bytes. The allocation observer grew the debug CLI by 1,072 bytes. Verify execution context boundaries and measure observer overhead on the qualified hosts. See [results](evidence/orders/Q10/january-progress.md#staged-follow-ups-6570).

### Follow-ups 71–78

The release port reader measured 1,989,376 bytes, up 4.85% from 1,897,296. The debug Rust migrator measured 10,511,584 bytes, the self-hosted compiler 731,512 bytes and the media driver 3,284,280 bytes. Measure these against qualified artifacts before any acceptance decision. Keep the 18 unfinished Blood packages, anonymous closures, remaining codec profiles and 135 additional top-level packages visible as implementation work. [Evidence](evidence/orders/Q10/january-progress.md#staged-follow-ups-7178)

### Through follow-up 128

Track the native media test driver at 4,026,824 bytes (+380,352 with multistream Opus), the release port reader at 2,340,336 bytes (+5.52%) and stage two at 882,792 bytes. Compare to qualified artifacts before deciding the size gate. The 131 standard cases passed on the self-hosted VM. Native parity, the remaining 13 pinned Blood packages and whole-crate Rust conversions are still implementation work. [Reproduction](evidence/orders/Q10/january-progress.md#staged-follow-ups-121128)

### Through follow-up 141

Stage two measured 916,344, 933,640 and 950,504 bytes in successive native table and testing changes. Compare all size growth against the original qualified artifact. The optimized Blood reader measured 2,396,128 bytes (+2.38%). Check map cleanup cost. Wasm32 still allocates four bytes per u8 vector slot. Preserve the counter reporting actual requested bytes while improving byte packing. Improve the early source diagnostic for a conditional shared slice assigned to an exclusive binding. MIR rejects it today. Track the 25 files that did not compile in the self-hosted native baseline as implementation work. [Review log](evidence/orders/Q10/january-progress.md#staged-follow-ups-129141)
