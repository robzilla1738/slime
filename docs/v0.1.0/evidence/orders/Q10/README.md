# Slime v0.1.0 candidate dossier (`Q10`)

- **Candidate base revision:** `b93a3c689b2a251d895d5649764e6c43c6e95ec5`
- **Ledger snapshot:** `3358f988ec0c0b677318f8e8249f5a8f872025c6`
- **Internal decision:** **`HOLD`**
- **Publication authorized:** false

This dossier audits the consolidated `v0.1.0/integration` (and fast-forwarded `v0.1.0/development`) candidate at [`b93a3c68`](https://github.com/robzilla1738/slime/commit/b93a3c689b2a251d895d5649764e6c43c6e95ec5), built by merging 41 independently reviewed Helium branches onto `v0.1.0/fix/jan-progress` (`1ebe028b`) and consolidating via normal `--no-ff` merge. The compiler still identifies itself as `0.0.10`. No merge to `main`, tag, release, or publication is authorized.

The [feature tracker](../../../FEATURES.md) records **172 of 177 confirmed implementations** (`Q06`, `S04`, `S05`, `W03`, and `P07` moved from `Missing functionality` to `Implemented`; **4 orders stay honestly `Missing functionality`**: `D09`, `Z01`, `Z02`, `Z03`). Ledger `3358f988ec0c` records **94 accepted**, **82 provisional** (**56 missed targets**), **1 active (`Q10`)**, **0 in review**, **0 held**, and **0 unclaimed**. All **45 scorecard rows (`A01`–`A45`) remain `OPEN`** pending same-source qualification across the full platform, hardware, performance, and human matrix.

## Machine and tool versions

- **macOS ARM64 host:** `Darwin arm64`, `rustc 1.100.1 (20ddd0171 2026-11-25)`, `cargo 1.100.1 (3acc79c0c 2026-11-05)`, `Homebrew clang 23.1.8`, `LLD 23.1.8`, `Python 3.15.3`, `Node v26.15.1`, `git 2.56.1` (Apple M5 Max).
- **E2B Linux x86-64 sandbox (`slime-linux-x64-v2`):** `Linux 6.1.190+ x86_64`, `nproc=4`, Landlock ABI `2`, `rustc 1.101.0`, `Ubuntu clang 23.1.8`, `Ubuntu GCC 13.3.0`, `Python 3.12.3`, `Node v22.24.0` (`sdl3.pc` absent on image).

## Verification on frozen `b93a3c68`

Exact commands executed from a clean checkout of `b93a3c68` (with `Q10` dossier and verifier updates layered solely inside `bench/v010/q10/` and `docs/v0.1.0/{FEATURES,HANDOFF,QUALIFICATION-BACKLOG}.md`, `feature-evidence.json`, and `evidence/orders/Q10/README.md`):

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4
python3 -B runtime/contracts/check_contracts.py
python3 -B runtime/tools/amalgamate.py --check
python3 -B runtime/contracts/gen_slime_binding.py --check
python3 -B tools/spec_facts.py --check
python3 -B tools/gen_v007_api_docs.py --check
python3 -B tools/q05/build_offline_help.py --check
node tools/validate_editor.mjs
python3 -B docs/v0.1.0/swarm.py verify --against cdc18ee3
cargo build --locked --offline --release -p slime-cli
python3 -B tools/dist/check-version.py target/release/slime
target/release/slime test examples/01_hello_math.slime --no-record
target/release/slime test examples/01_hello_math.slime --backend jit --no-record
target/release/slime cluster verify
python3 -B bench/v008/packages/ecosystem_audit.py --slime target/release/slime --strict-trusted
cargo clippy --locked --offline --workspace --all-targets -- -D warnings
python3 -B docs/v0.1.0/feature_progress.py --check
python3 -B bench/v010/q10/verify_candidate.py --repo . --ledger-ref 3358f988ec0c0b677318f8e8249f5a8f872025c6
python3 -B -m unittest discover -s bench/v010/q10/tests
```

Observed results on `b93a3c68`:

- **Release `slime-cli` build:** `229 s` (`3m 49s`), **`39,859,952 B`**, SHA-256 `2bbe6ae6cdf611c88848e7db1c23ac83695cadbea7c5d5811f71348b63171417`.
- **`check-version.py`:** PASS (`Slime 0.0.10 matches the workspace, lockfiles, browser, native runtime, HTTP library and distribution versions`).
- **`examples/01_hello_math.slime`:** VM **3/3 passed** (`13.54 ms`); JIT **3/3 passed** (`19.81 ms; compile 14.46 ms, run 0.06 ms`).
- **`slime cluster verify`:** PASS (`world=2 steps=6 kill_step=3 recoveries=1 sha256=d06d7efe8fdb4e32f8ff1028a28b86864a4784c776d40d0124d8502a0f00d5a8 parity_exact=true effects=6/6`).
- **`ecosystem_audit.py --strict-trusted`:** PASS (`308/308` check & verify, `307/307` consumers, `305/305` test packages, **`631` tests executed, `0` failed**, `302` grant-free, `1` trusted, `trusted_unverified_self=[]`, `308` license/readme/compat, `87,994` LOC, `3,920,823 B`).
- **Strict workspace Clippy (`-D warnings`):** PASS (**0 warnings, 0 errors**, `58.06 s`).
- **Runtime contracts & amalgamations:** `check_contracts.py` PASS (`721` exported functions across `11` services; `slime-rt-c 4,151 / 8,000` lines; full runtime `46,390 / 46,397` lines; `7` lines headroom); `amalgamate.py --check` (`10` files); `gen_slime_binding.py --check` (`719` functions).
- **Spec, API, offline help, editor, plan:** `spec_facts.py --check` (`compiler=0.0.10, keywords=36, stdlib=58, packages=300, cli=52, mcp=16, targets=29, diagnostics=275`), `gen_v007_api_docs.py --check`, `build_offline_help.py --check` (`192,192 B`, `20` offline sections), `validate_editor.mjs` (`46` regexes, `36/36` keywords), and `swarm.py verify --against cdc18ee3` (`177` orders, `45` gates, `28` inherited, `427` source items) all PASS.

## Pre-freeze cross-OS, sanitizer, perf, and DDC evidence (ancestors of `b93a3c68`)

Only the reviewed `helium-s04-lsan-fix` (`6cb4a3b7`, `+41/-0` in `slime-llvm` compact coroutine frame drop/secret `alloc_sz`) landed between `50f090eb` and `b93a3c68`. All runs below belong to the exact commits named:

| Revision | Host | Suite / gate | Result |
| --- | --- | --- | --- |
| `50f090eb` | macOS ARM64 (quiet host) | `SLIME_BIN=<release> bash tools/perf_gate.sh` | **6/6 PASS, 0 noisy** (DSP 48 kHz 64f p99 `0.024 ms`, 128f `0.038 ms`, 256f `0.053 ms`, `0` underruns; `w07` `1000` updates / `24,575` served / `0` failed / swap p99 `1 µs`; `memory-plateau` `1/1`) |
| `50f090eb` | macOS ARM64 (M5 Max) | `slime-vm::g08_hardware_matrix` | **1/1 PASS** (`154.71 s`, `900` verify cells, `0` mismatches; `fast_gpu_resident` `agg_ratio=1.045 upper95=1.095 <= 1.10`) |
| `50f090eb` | macOS ARM64 | `slime-wasm` + `wasm32-unknown-unknown` + `slime-gpu/inproc` (`--test-threads=1`) | **15/15** + check OK + **10/10** |
| `50f090eb` | macOS ARM64 | Bucket A suites with `SLIME_BIN` & `SLIME_GPU_METAL` | **46/46 PASS** across `9/9` binaries (`w03`, `g10`, `helium_review_first_item`, `blood20`, `port25`, `t13_live_c_libs`) |
| `50f090eb` | E2B Linux x86-64 | `runtime/contracts/run_sanitizers.py` (`112` entries × ASan+LSan / TSan / UBSan) | **321/321 PASS** (`107×3`), `3` `COMPILE_OK` (`inproc_bench`), `0` FAIL, `0` TIMEOUT (`manifest_count=112 unlisted=[]`; `2` Darwin skipped, `2` SDL3 `MISSING_PKG`) |
| `50f090eb` | E2B Linux x86-64 | `tools/toolchain/tests/` + `tools/dist/tests/` | **12/12 OK** + **60/60 OK** (`1` macOS codesign skip; incl. `test_review_maple_x03_adversarial 4/4`, `test_r10_standard_lock 1/1`) |
| `50f090eb` | E2B Linux x86-64 | W03 / P07 (`w03_complete_captures_and_gpu`, `w03_review_helium_complete`, `w03_review_helium_linux_ir`, `p07_review_helium_complete`, `p07_review_helium_linux_wire`) | **12/12 PASS** (live Linux `MSG_NOSIGNAL` + compiled `slime-bindgen-sandbox` Landlock/seccomp) |
| `6cb4a3b7` | macOS ARM64 + E2B Linux x86-64 | `slime-llvm` with `ASAN_OPTIONS=detect_leaks=1:halt_on_error=1` | **28/28** macOS + **18/18** E2B Linux (`h10_split_layout`, `s04_complete_parity 4/4`, `s04_review_helium_lsan 3/3` — fixes the `1,736 B / 70 allocs` LSan leak found on `50f090eb` and adds secret `alloc_sz` frame slots) |
| `5cd7014e` | macOS ARM64 Clang 23 + E2B Linux Clang 23 + GCC 13.3 | `compiler/tests/stage_bootstrap.sh` (`Z04` DDC fixed point) | **6/6 `slimec.c` byte-identical** (`4,403,923 B`, SHA-256 `ff4da6f0fbfdb7d044c13603f9078e1e5203bc1676248a1824abea760ebcff37`) + **3/3** `stage2==stage3` native pairs |
| `5cd7014e` | macOS ARM64 | `docs/check_docs_codeblocks.sh`, `s03_frontend/run_conformance.py`, `bench/v010/q09/tests`, `wrapping-fold.py` | **106** doc blocks, **1,079/1,095** (`98.54%`, `18/18` refusals, `35/35` traps), **12/12** Q09 tests, `wrapping-fold` exit 0 (`126` fns, `30,870` results) |

## Cost vs `cdc18ee3` and compact SDK kit

- **Release `slime-cli` binary size (exceeds 1% guard — owner decision required):** `32,885,376 B` (`cdc18ee3`, built on the same macOS host in `5cd7014e` comparison) → **`39,859,952 B`** (`b93a3c68`): **`+6,974,576 B` (`+21.21%`)**. (`5cd7014e` was `39,861,008 B`; `50f090eb` was `39,842,208 B`.)
- **Loaded-host `01_hello_math.slime` timing (`5cd7014e` vs `cdc18ee3`, NOT quiet-host):** `5.87 ms` → `8.07 ms` median (`+2.20 ms`, `+37.57%`) during a 5-way parallel wave; requires a quiet-host rerun against `cdc18ee3` under the 2% guard.
- **Linux x86-64 compact SDK kit (`Q09`, cap unchanged at `10,000,000 B`):** **`12,849,908 B >= 10,000,000 B`** (`+2,849,908 B` over cap; see [Q09/helium-e2b-kit.md](../Q09/helium-e2b-kit.md)).

## What is still open (honest `HOLD` reasons)

1. **Four `Missing functionality` orders (no nerfs):**
   - **`D09`:** excluded codec profiles (AV1 12-bit/super-res/film grain, HEVC tiles/dependent slices/LTR/12-bit, H.264 LTR/transform bypass/B direct 4x4, VP9 profiles), `1B` fuzz runs/format (`1M` passes), and `1.2×` C decoder speed parity (`PNG 2.36–2.68×`, `JPEG 3.40–4.92×`, `Opus 11.47×`).
   - **`Z01`:** `SLIME-26` at `11,063 / 14,704` clean prod fns (`75.24%`, `slime_check_ok=0/26` vs `90%`); `OnceLock<T>` / module-level mutable `static` storage (`56` hits; Slime lacks `static`), final `slime-mir` cross-dir cycle (`ir -> ops -> ops.check -> passes.verify -> ir`), and `OPEN-100`.
   - **`Z02`:** `17/20` pinned Blood packages pass (`jsonrpc 40/40`, `math 74/74`); `jwt`/`kv`/`log` remain blocked by upstream Blood `0.0.27` / missing `crypto`/`verify`/`std.log.OwnedField`; `open20_{c,go,ts}_summary.json` remain unregenerated (external repos uncached offline).
   - **`Z03`:** standalone `slimec` Wasm32 + `542/543` corpus `check` + `6/6` cross-OS DDC match; `examples/04_landing_flight.slime` (`Tape.generate` VM / `sl_t_uint8_95_t` native), non-C/Wasm backends (Cranelift/LLVM/GPU/LSP/incremental DB), latent `let _ = ctx` drop-on-borrow, and full Rust compiler replacement remain open.
2. **Size, budget, and harness items (no nerfs):** `slime-cli` `+21.21%` vs `cdc18ee3`, Linux SDK kit `12,849,908 B >= 10,000,000 B`, `C05` Windows proof budget `9,226 ms > 9,000 ms`, `M02` LP02 `3.044× > 3×`, `R18` quiet-host paired comparison, `bench/v06/w8/verify.mjs` historical pin drift, `g08_inproc_parity` shared PID temp dir under parallel threads, `t13_live_c_libs` hardcoded `target/release/slime`, `packages/media` `test_review_helium_d09_r2` / `media_cli` dev size, and `sdl3.pc` absent on E2B Linux.
3. **Owner decisions, hardware, people, and money ([OWNER-LIST.md](../../../OWNER-LIST.md)):** Windows x86-64, Linux ARM64, macOS x86-64 CI/hardware; non-Apple GPUs (Vulkan/D3D12/WebGPU), physical iOS/Android phones, Cortex-M/RISC-V/bare-metal power-loss boards, audio interface/DAW, 64-core & 4-GPU cluster hosts, desktop IME clean installs; 20 new devs / 5 pilot users / 2 migration teams / 5 external package projects / real Rust service / outside contributor / security contact; external crypto audit, paid agent trials, signing identities, production Ed25519 key, and `Z06` moonshot decision (`bench/v010/moonshot/OWNER-DECISION-DOSSIER.md`).

## Scorecard

Counts below cover the 176 orders preceding `Q10` at ledger [`3358f988ec0c`](https://github.com/robzilla1738/slime/commit/3358f988ec0c0b677318f8e8249f5a8f872025c6). Historical reports stay linked for review; the final column tracks same-source qualification on `b93a3c68`.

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
