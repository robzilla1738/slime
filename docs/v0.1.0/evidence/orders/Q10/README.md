# Slime v0.1.0 candidate dossier (`Q10`)

- **Candidate base revision:** `b5cea851e98059e8f4a3dc54c5988cc147ea5fd0`
- **Ledger snapshot:** `058bcb569260d5cb8b0784ca8b2ad920003fc0d8`
- **Internal decision:** **`HOLD`**
- **Publication authorized:** false

This dossier audits the consolidated `v0.1.0/integration` candidate at [`b5cea851`](https://github.com/robzilla1738/slime/commit/b5cea851e98059e8f4a3dc54c5988cc147ea5fd0), built by staging **21 independently reviewed Helium v2 tracks + 2 consolidation fixes (`fix-consolidate`, `fix-lsan`)** onto `v0.1.0/fix/helium-v2-staging` (`c820c074`, on top of `64783de0`, which itself consolidated 41 prior Helium branches onto `v0.1.0/fix/jan-progress`) and promoting via normal `--no-ff` merge. The compiler still identifies itself as `0.0.10`. No merge to `main`, tag, release, or publication is authorized.

The [feature tracker](../../../FEATURES.md) records **172 of 177 confirmed implementations** (closing all achievable in-tree Wave 2A & Wave 2B provisional software gaps across `S04`, `V04`, `S05`, `S06`, `R12`, `G08`, `G06`, `Y07`, `Y11`, `X05`, `Y06`, `Q06`, `K01`, `Y10`, `Q09`, `P07`, `Q04`, `Q03`, `Q02`, `Q05`, `V03`, `T07`, `V02`, `W03`, `W01`, `M02`, `G09`, `G01`, `C05`, `T05`, `T09`, `T02`, `M04`, `L12`, `X09`, `Q08`, `K03`, and `X04`; **4 orders stay honestly `Missing functionality`**: `D09`, `Z01`, `Z02`, `Z03`). Ledger `058bcb569260` records **94 accepted**, **82 provisional** (**56 missed targets**), **1 active (`Q10`)**, **0 in review**, **0 held**, and **0 unclaimed**. All **45 scorecard rows (`A01`–`A45`) remain `OPEN`** pending same-source qualification across the full platform, hardware, performance, and human matrix.

## Machine and tool versions

- **macOS ARM64 host:** `Darwin arm64`, `rustc 1.100.1 (20ddd0171 2026-11-25)`, `cargo 1.100.1 (3acc79c0c 2026-11-05)`, `Homebrew clang 23.1.8`, `LLD 23.1.8`, `Python 3.15.3`, `Node v26.15.1`, `git 2.56.1` (Apple M5 Max).
- **E2B Linux x86-64 sandbox (`slime-linux-x64-v2`):** `Linux 6.1.190+ x86_64`, `nproc=4`, Landlock ABI `2`, `rustc 1.101.0`, `Ubuntu clang 23.1.8`, `Ubuntu GCC 13.3.0`, `Python 3.12.3`, `Node v22.24.0` (`sdl3.pc` absent on image).

## Helium v2 consolidated tracks (`64783de0..c820c074`)

| Area | Tracks & tips | Summary |
| --- | --- | --- |
| `D09` | `d09-svg-font` (`29ea0699`), `d09-audio` (`7d5f38d9`), `d09-video` (`35315052`), `d09-combined-polish` (`a9022463`) | AV1 10/12b + superres + film grain, HEVC multi-tile/dep-slice/LTR/Main10/Main12, H.264 LTR/MMCO/lossless/Direct_4x4, VP9 P1/P3/scaled, MP1/MP2 + ISO CRC-16, Opus PLC/DTX + FFT IMDCT, standalone fMP4 + misplaced `pssh`, OpenType ctx 1/2 + GDEF mark sets + UAX #9 Bidi, SVG CSS3, `lib.slime` re-exports |
| `Z01` | `z01-lang` (`d7fdc865`), `z01-migrate` (`5ee8b121`), `z01-phase2` (`7260a14e`) | `@once const` 4-engine lazy storage, capturing `Fn`/`FnOnce`/`FnMut`, Wasm32 closure exports, `SLIME-26` `11,647/14,765` (`78.88%`, `slime-mir` `0` cycles), `CRATES-20` `934/1,299` (`71.90%`) |
| `Z02` | `z02-cgo-ts` (`c00f58fb`), `z02-blood` (`6357d7d6`) | Blood `20/20` pinned packages `100.00%` clean (`jwt` `43/43`, `jsonrpc` `40/40`, `math/dmat` `74/74`), C/Go/TS `100%` 60-module 4-engine parity, unmodified Go 1.27.5 stdlib `619/720` (`85.97%`) |
| `Z03` | `z03-core` (`20f73920`), `z03-ide` (`858a1cb5`), `z03-backends` (`cbcb9690`), `z03-closure-ret` (`6799ada6`) | Standalone `slimec` (`26 modules, 0 diags`), cross-OS bit-identical `stage2.c == stage3.c` (`fb8057b3...`), `04_landing_flight` `5/5` VM + `5/5` Native, `377/377` VM + `377/377` Native corpus, LLVM 23 IR + WGSL/MSL GPU emitters, incremental DB + stdio LSP (`4.79 ms` warm p50 / `5.21 ms` p95 on `111,079` lines; Lane B `4.98 ms` on `6b140246`), `|...| -> T` closure return types |
| Wave 2A | `prov-pkgs` (`84ea9b5c`), `prov-rt` (`13bc9217`), `prov-gpu` (`899343c8`), `prov-dist-tools` (`378e03ce`) | `Y11` `1,095/1,095`, `X05`, `Y06` Zstd/V2, `R12`, `Q06`, `K01`, `Y10`, `S04`, `V04`, `S06` epoll, `G08` tex/render, `G06` D3D12/Vulkan/PTX, `Y07` DXR HLSL, `Q09`, `P07`, `Q04`, `Q03`, `Q02`, `Q05` |
| Wave 2B | `wave2b-bench-net` (`da356f0c`), `wave2b-mir-vm` (`ef8c2412`), `wave2b-cli-cluster` (`1f35ceee`), `wave2b-llvm` (`2e772c9d`) | `X09`, `Q08`, `S05` FFI budget, `Y07`, `K03`, `X04`, `M02`, `G09`, `W03`, `G01` `57/57 frontend_err=0`, `P07`, `C05`, `T05`, `T09`, `T02`, `M04`, `W01`, `L12`, `V03`, `D09` fast-path/leaf guard, `T07`, `V02`, `W03` in-proc GPU |
| Consolidation | `fix-consolidate` (`20964489`), `fix-lsan` (`3336c75b`) | Fixed all 8 Lane A workspace failures (`t07` release DWARF `539/620`, Linux `.so`/`xcrun`, `H09`/`H10` splits, `Box<FnOnce>`, `all_spans_within`, `s07_select`, `v01_op_table`) and the `31 B` Linux LSan conditional `Box<FnOnce>` leak |

## Consolidated verification (Lanes A–D + E2B LSan)

All runs executed on isolated worktrees from `v0.1.0/fix/helium-v2-staging` (`6b140246` -> `75b58e8d` -> `c820c074`, ancestors of frozen `b5cea851`):

| Lane | Revision | Host | Suite / gate | Observed result |
| --- | --- | --- | --- | --- |
| A | `6b140246` | macOS ARM64 | `cargo clippy --locked --workspace --all-targets -- -D warnings` (+ `inproc`, `slime-net-ffi` default & `secure-h3`) | **PASS (`0w/0e` across all 4 invocations)** |
| A | `6b140246` | macOS ARM64 | `slime-wasm` + `slime-gpu/inproc` | **`15/15` PASS** + **`11/11` PASS** |
| A | `6b140246` | macOS ARM64 | `SLIME_ENFORCE_TIMING=0 cargo test --locked --workspace --no-fail-fast` | **`1,413` bins, `5,950` passed, `23` ignored, `12` failed** — all `8` genuine failures fixed in `20964489` (independently verified in `5752aa8f`, Clippy `0w/0e`, `r13_repo_attack` `4/4` `679.52s`); all `4` env/load items passed standalone (`c7_coff_repro` `2/2`, `b04_dev_engine` `1/1`, `g10_explain_perf` `4/4`) |
| B | `6b140246` | macOS ARM64 | `check_contracts.py`, `spec_facts.py --check`, `check_docs_codeblocks.sh`, `validate_editor.mjs` | **ALL PASS** (`721` exports, `slime-rt-c 4,151/8,000`, `FULL_RUNTIME 46,351/46,397`, `106` blocks, `36/36` keywords) |
| B | `6b140246` | macOS ARM64 | `tools/s03_frontend/run_conformance.py` (`Y11`) + `ecosystem_audit.py --strict-trusted` (`Q06`) | **`1,095/1,095` (`100.0%`, `0` mismatches)** + **`308/308` (`641` tests, `0` failed, `302` grant-free, `1` trusted)** |
| B | `6b140246` | macOS ARM64 | Combined `Z03` + `D09` + `W01` cross-crate pairing | `stage_bootstrap.sh` PASS (`stage2.c == stage3.c`, `6,440,583 B`, `fb8057b3...`, `26` mods / `0` diags), all Z03 suites PASS, `packages/media` **`33/33` VM + `33/33` JIT + all 15 suites** (`46/46` blind audio, `4/4` blind video, blind SVG/font), W01 `SLMMCRR1` + `.syms` byte-exact |
| C | `6b140246` / `75b58e8d` | E2B Linux x86-64 | `run_sanitizers.py` + cross-OS DDC + `helium2_wave2b_llvm` + `test_compiler.py` | **`336/336` sanitizers PASS** (`0` failures; aborted at `sdl3.pc` missing on headless image — `3` tests unreached: `test_desktop_prompt`, `test_a11y_atspi`, `tls_interop`); **cross-OS `stage2.c` bit-identical (`fb8057b3...`)**; `helium2_wave2b_llvm` **`7/7`**; `test_compiler.py` **`5/5`**; `helium2_z03_core` **`9/9`**; `helium2_z03_db_lsp` **`6/6`**; `helium2_z03_llvm_gpu` `5/6` on `6b140246` (`4` `xcrun` errors) -> `OK (skipped=1)` on `75b58e8d`; `test_pack_archive` `4/4`; `s05_h3` PASS; `slime-replay` `4/4`; `slime-llvm` extra `23/23` |
| C+LSan | `3336c75b` | E2B Linux x86-64 | `ASAN_OPTIONS=detect_leaks=1:halt_on_error=1` (`slime-lower`) | **`23/23` PASS (`0` leaks, `0` double-drops)**: `d03_review_runtime_adversarial` `14/14`, `helium2_fix_lsan` `1/1`, `test_rev_beta_blind_fix_lsan` `4/4`, `test_rev_delta_blind_consolidate` `4/4` (fixes prior `31 B` conditional move leak) |
| D | `c820c074` | macOS ARM64 (solo; bg `loadavg` `36–44`) | `tools/perf_gate.sh` (`SLIME_ENFORCE_TIMING=1 RUST_TEST_THREADS=1`) | **`6/6` PASS, `0` noisy** (DSP 64f p50 `0.008 ms`/worst `0.021 ms`, `w07` `1000` updates / `25,506` served / `0` failed / swap p50 `0 µs`, `memory-plateau` `1/1`) |
| D | `c820c074` | macOS ARM64 (solo) | Paired D09 native codecs (`64783de0` vs `c820c074` on identical source; 5 pairs) | `media_cli` `4,738,696 -> 4,756,344 B` (`+0.37%`, `__text +0.03%`); **PNG `-34.07%` (`1.517x`)**, **JPEG `-45.41%` (`1.832x`)**, **Opus 20s `-0.50%` (`1.005x`, `280.79` vs `ffmpeg 69.84 ms`)** |
| D | `c820c074` | macOS ARM64 (M5 Max) | Live Metal 4 matrix | `test_inproc_parity.py` **PASS**, `verify_gpu.mjs` **PASS** (`1M` instances **`3.876 ms` / `258 fps`**, `0` max byte diff), `verify_x09.py` **PASS** (`84` runs, `20` pairs, `reclaim=0 B`) |

## Q10 dossier verification commands

```sh
python3 -B docs/v0.1.0/feature_progress.py --check # reads live origin/v0.1.0/ledger (expected post-submit drift vs pinned 058bcb56)
python3 -B bench/v010/q10/verify_candidate.py --repo . --ledger-ref 058bcb569260d5cb8b0784ca8b2ad920003fc0d8
python3 -B -m unittest discover -s bench/v010/q10/tests -v
python3 -B docs/v0.1.0/swarm.py verify --against b5cea851e98059e8f4a3dc54c5988cc147ea5fd0
```

## Size, speed, and budget comparison (honest `HOLD` risks)

- **Release `slime` binary (`c820c074`, SHA-256 `ac39a1a541b5f2446643d432c6821a81428d0a8c1e36a62399aae33cb92fd46c`):** **`40,393,456 B`** (`__text=24,758,816 B`)
  - vs `64783de0` (`39,859,952 B`): **`+533,504 B` (`+1.34%`)** — exceeds `1%` guarded-binary cap; owner decision required.
  - vs `cdc18ee3` (`32,885,376 B`, historical reference): **`+7,508,080 B` (`+22.83%`)** — exceeds `1%` guarded-binary cap; owner decision required.
  - vs `tools/ci_perf_baseline.json` (`40,722,312 B`): **`-328,856 B` (`-0.81%`)**.
- **Shared Metal binaries:** `slime_gpu_metal` `74,432 B` (`0124ebd9...`), `libslime_gpu_metal.dylib` `74,584 B` (`5a803446...`).
- **Compact Linux x86-64 SDK kit (`Q09`, cap unchanged at `10,000,000 B`):** **`12,992,364 B >= 10,000,000 B`** (owner decision required; `package_toolchain.sh` `--with-clang` `21,514,052 B > 15 MiB` guard).
- **Full runtime lines (`C01`):** `46,351 / 46,397` ratchet (`slime-rt-c` core `4,151 / 8,000`) vs brief's `8,000`-line whole-runtime target.
- **`Q08` `--scale-95k` dev-watch:** `496–571 ms` vs `50.0 ms` budget (`[534.928, 495.609] ms` in `helium2-wave2b-bench-net.md`; `[505.511, 571.023] ms` in review; `Q08_DEV_WATCH_OVER_BUDGET`, honest fail-closed exit `1`).

## What is still open (honest `HOLD` reasons)

1. **Four `Missing functionality` orders (no nerfs):**
   - **`D09`:** official conformance vectors, `1B` fuzz runs/format, `1.2x` stretch parity (paired Opus `1.83x`; 20s batch `4.02x` vs `ffmpeg`), Windows/Linux media CI.
   - **`Z01`:** `SLIME-26` `78.88%` (`11,647/14,765`) vs `90%`, `slime_check_ok=0/26`, dynamic `OnceLock::get_or_init(f)` surface API, and `OPEN-100`.
   - **`Z02`:** `log`/`kv` Slime runtime capabilities (`Shared<Mutex<T>>`, `MemFs`/`SimFs`/`Net`/`Poll`, `std.Log`), `5` cyclic `math/constructs` tests at the 512-frame call-depth cap, and uncached offline `open20_{c,go,ts}_summary.json`.
   - **`Z03`:** Wasm `Clock`, non-Apple GPU shader execution, and Rust compiler replacement decision.
2. **Size, budget, and non-blocking follow-ups (no nerfs):** release `slime` `+1.34%` vs `64783de0` / `+22.83%` vs `cdc18ee3`, Linux SDK kit `12,992,364 B >= 10,000,000 B`, `C05` Windows `9,226 ms > 9,000 ms`, `M02` LP02 `3.044x > 3x`, `R18` quiet-host paired cold-start, `Q08 --scale-95k`, `sdl3.pc` absent on headless E2B Linux, `test_watch.rs:458` `all_spans_within`, `c7_coff_repro.rs:19` temp-dir race, `t10::merge_moved_branches` conditional-move drop flags, and LLVM 23 whole-aggregate `-O2` `dbg.value` location drop.
3. **Owner decisions, hardware, people, and money ([OWNER-LIST.md](../../../OWNER-LIST.md)):** Windows x86-64, Linux ARM64, macOS x86-64 CI/hardware; non-Apple GPUs (NVIDIA/AMD/Intel/Qualcomm/ARM, real `<vulkan/vulkan.h>`, live Windows D3D12/DXR 1.1, CUDA `ptxas`), physical iOS/Android phones, Cortex-M/RISC-V/bare-metal power-loss boards, audio interface/DAW, 64-core & 4-GPU cluster hosts, desktop IME clean installs; 20 new devs / 5 pilot users / 2 migration teams / 5 external package projects / real Rust service / outside contributor / security contact; external crypto audit, paid agent trials, signing identities, production Ed25519 key, and `Z06` moonshot decision (`OWNER-LIST.md` left unmodified past candidate freeze per `verify_candidate.py`).

## Scorecard

Counts below cover the 176 orders preceding `Q10` at ledger [`058bcb569260`](https://github.com/robzilla1738/slime/commit/058bcb569260d5cb8b0784ca8b2ad920003fc0d8). Historical reports stay linked for review; the final column tracks same-source qualification on `b5cea851`.

| Row | Measure | Linked (Acc/Prov/Missed) | Key Evidence | Status on Candidate |
| --- | --- | --- | --- | --- |
| `A01` | Correctness | 176 (94/82/56) | [FEATURES.md](../../../FEATURES.md), [Q09](../Q09/README.md), [Z06](../Z06/README.md) | OPEN |
| `A02` | Ownership | 56 (42/14/10) | [C02](../C02/README.md), [L02](../L02/README.md), [R04](../R04/README.md) | OPEN |
| `A03` | Language conformance | 76 (45/31/20) | [Q02](../Q02/README.md), [L12](../L12/README.md), [Z03](../Z03/README.md) | OPEN |
| `A04` | Everyday use | 45 (36/9/4) | [L09](../L09/README.md), [Q02](../Q02/README.md), [R02](../R02/README.md) | OPEN |
| `A05` | Task progress | 41 (24/17/10) | [S04](../S04/helium-s04-complete.md), [S07](../S07/README.md), [R08](../R08/README.md) | OPEN |
| `A06` | High fan-out | 27 (19/8/4) | [S04](../S04/helium-s04-complete.md), [S06](../S06/README.md), [R10](../R10/README.md) | OPEN |
| `A07` | Durable service W5 | 37 (12/25/17) | [S04](../S04/helium-s04-complete.md), [S06](../S06/README.md), [X08](../X08/README.md) | OPEN |
| `A08` | Shop and storage | 42 (24/18/11) | [X08](../X08/README.md), [R07](../R07/README.md), [S05](../S05/helium-s05-complete.md) | OPEN |
| `A09` | Recording and replay | 30 (12/18/12) | [T02](../T02/README.md), [T03](../T03/README.md), [T05](../T05/README.md) | OPEN |
| `A10` | Resident Dispatch | 26 (7/19/11) | [G06](../G06/README.md), [G07](../G07/README.md), [F03](../F03/README.md) | OPEN |
| `A11` | Placement | 17 (5/12/5) | [E08](../E08/README.md), [G08](../G08/helium-inproc.md), [G01](../G01/README.md) | OPEN |
| `A12` | Dispatch Live | 16 (5/11/5) | [F03](../F03/README.md), [F04](../F04/README.md), [G09](../G09/README.md) | OPEN |
| `A13` | Interactive applications | 41 (19/22/10) | [X02](../X02/README.md), [X06](../X06/README.md), [Y03](../Y03/README.md) | OPEN |
| `A14` | Real-time audio | 38 (16/22/10) | [G11](../G11/README.md), [X07](../X07/README.md), [D09](../D09/helium-d09-complete.md) | OPEN |
| `A15` | Small artifacts | 39 (16/23/14) | [B05](../B05/README.md), [D06](../D06/README.md), [Q09](../Q09/helium-e2b-kit.md) | OPEN |
| `A16` | Installation and growth | 48 (28/20/14) | [B05](../B05/README.md), [P08](../P08/README.md), [Q09](../Q09/helium-e2b-kit.md) | OPEN |
| `A17` | Compiler feedback | 61 (43/18/11) | [V05](../V05/README.md), [R18](../R18/README.md), [Y09](../Y09/helium-closures.md) | OPEN |
| `A18` | Edit through result | 34 (13/21/14) | [V05](../V05/README.md), [B02](../B02/README.md), [Y09](../Y09/helium-closures.md) | OPEN |
| `A19` | Rust and Blood | 56 (20/36/24) | [Z01](../Z01/helium-z01-slime26.md), [Z02](../Z02/helium-blood20.md), [P07](../P07/helium-p07-complete.md) | OPEN |
| `A20` | Agent effectiveness | 18 (7/11/7) | [T09](../T09/README.md), [Y11](../Y11/helium-window-handles.md), [Q05](../Q05/README.md) | OPEN |
| `A21` | Portability and adoption | 38 (11/27/21) | [P07](../P07/helium-p07-complete.md), [Q04](../Q04/README.md), [X03](../X03/helium-e2b-linux.md) | OPEN |
| `A22` | Recovery | 46 (19/27/19) | [W05](../W05/README.md), [S04](../S04/helium-s04-complete.md), [S05](../S05/helium-s05-complete.md) | OPEN |
| `A23` | First-use success | 32 (10/22/16) | [Y01](../Y01/README.md), [Q05](../Q05/README.md), [Q08](../Q08/README.md) | OPEN |
| `A24` | Application breadth | 39 (10/29/24) | [D09](../D09/helium-d09-complete.md), [X04](../X04/README.md), [Y07](../Y07/README.md) | OPEN |
| `A25` | Reason to switch | 33 (9/24/20) | [Q03](../Q03/README.md), [Z05](../Z05/README.md), [Z06](../Z06/README.md) | OPEN |
| `A26` | Maintenance and trust | 46 (16/30/22) | [C01](../C01/README.md), [C06](../C06/README.md), [Q06](../Q06/helium-coverage-audit.md) | OPEN |
| `A27` | Edit to answer | 6 (5/1/1) | [V05](../V05/README.md), [Y09](../Y09/helium-closures.md) | OPEN |
| `A28` | Cold check | 2 (2/0/0) | [B02](../B02/README.md), [R18](../R18/README.md) | OPEN |
| `A29` | Edit to running | 3 (2/1/1) | [V05](../V05/README.md), [W07](../W07/README.md) | OPEN |
| `A30` | Always on recording | 2 (1/1/1) | [T02](../T02/README.md), [T03](../T03/README.md) | OPEN |
| `A31` | Tasks at rest | 1 (0/1/1) | [S04](../S04/helium-s04-complete.md) | OPEN |
| `A32` | Same answer everywhere | 8 (1/7/5) | [F03](../F03/README.md), [E01](../E01/README.md), [G01](../G01/README.md) | OPEN |
| `A33` | Kernels against Rust | 9 (5/4/3) | [V02](../V02/helium-closures.md), [G12](../G12/README.md), [Q03](../Q03/README.md) | OPEN |
| `A34` | Ownership proof | 6 (4/2/2) | [C05](../C05/helium-closures.md), [L02](../L02/README.md) | OPEN |
| `A35` | Slime's own exam | 3 (2/1/0) | [Q02](../Q02/README.md), [R02](../R02/README.md) | OPEN |
| `A36` | Multicore replay | 5 (3/2/2) | [T03](../T03/README.md), [W02](../W02/README.md) | OPEN |
| `A37` | Ten thousand futures | 4 (2/2/1) | [W03](../W03/helium-w03-complete.md), [W05](../W05/README.md) | OPEN |
| `A38` | Smallest programs | 4 (2/2/2) | [B05](../B05/README.md), [D06](../D06/README.md) | OPEN |
| `A39` | Package depth | 1 (0/1/1) | [Q06](../Q06/helium-coverage-audit.md) | OPEN |
| `A40` | No hidden slow paths | 4 (3/1/1) | [B04](../B04/README.md), [G10](../G10/README.md) | OPEN |
| `A41` | Slime in Slime | 3 (1/2/2) | [Z03](../Z03/helium-z03-standalone.md), [Z04](../Z03/helium-z03-standalone.md) | OPEN |
| `A42` | Real code moves over | 7 (2/5/5) | [Z01](../Z01/helium-z01-slime26.md), [Z02](../Z02/helium-blood20.md), [Z05](../Z05/README.md) | OPEN |
| `A43` | Bugs found fast | 3 (2/1/1) | [T04](../T04/README.md), [T08](../T08/README.md) | OPEN |
| `A44` | Cause from the recording | 1 (0/1/1) | [T03](../T03/README.md), [W02](../W02/README.md) | OPEN |
| `A45` | Reviewers catch faults | 1 (1/0/0) | [Q01](../Q01/README.md), [Q10](README.md) | OPEN |
