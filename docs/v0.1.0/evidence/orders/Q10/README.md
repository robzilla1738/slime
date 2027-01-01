# Q10 Evidence · Decide v0.1.0 on One Immutable Candidate

- **Order:** `Q10` (`v0.1.0/work/Q10-decide-v0-1-0-on-one-immutable-candidate`, final 177th order)
- **Candidate base revision:** `5e616e42c6c055b3935fbe04d47acdc96454a154` (`origin/v0.1.0/integration` and `origin/v0.1.0/development`; final immutable candidate is the `Q10` merge commit on that line)
- **Ledger snapshot:** pre-Q10 `d9d6ec594691` (`94` accepted + `82` provisional = `176/177` prior orders done, `0` held, `0` in review, `0` building); claim snapshot `89dc561131bdd0db35f0e4ef920608795bf9b43e` (`Q10` active by `helium-y03`)
- **Feature-implementation rollup:** `171/177` confirmed implementations (`94` accepted + `77` implemented provisional); strictly **`5`** honestly `Missing functionality` moonshots (`D09`, `Q06`, `Z01`, `Z02`, `Z03`)
- **Internal decision:** **`HOLD`** (pending project owner review and external hardware, people, money, signing, and missed-target decisions; **NO merge to `main`, NO tag, NO publish, NO release**)
- **Publication authorized:** `false` (`docs/v0.1.0/plan.json` keeps `"decision": "Q10"`, `"publication_authorized": false`; `.github/workflows/release.yml` permits manual `workflow_dispatch` only with `rehearsal: true` default and `--draft` per-step guard)
- **Compiler / runtime delta from `Q10`:** `0 B` / `+0.00%` (audit, verifier, and dossier only; zero edits to `crates/`, `runtime/`, `std/`, `packages/`, or `apps/`)
- **Cost:** `$0.00` (zero paid calls, zero external services, zero `SLIME_PERF_OVERRIDE`)

## Deliverables

1. [`bench/v010/q10/verify_candidate.py`](../../../../bench/v010/q10/verify_candidate.py) — fail-closed single-candidate audit enforcing:
   - `176/177` prior orders in `accepted | provisional` with zero overlap, zero unknown IDs, zero held/review/non-Q10-active orders, valid 40-hex commits (`git cat-file -e`), and safe existing evidence files.
   - `docs/v0.1.0/plan.json` keeps `"decision": "Q10"` (or `"hold"`), `"publication_authorized": false`, and verbatim `A01`–`A45` gates.
   - `.github/workflows/release.yml` passes `bench/v010/q09/rehearse_release.py:check_release_workflow` (blocks any automatic trigger, `default: false`, missing `inputs.rehearsal == false` gate, or missing `--draft`).
   - This dossier includes every row `A01`–`A45` exactly once, cites candidate SHA `5e616e42c6c055b3935fbe04d47acdc96454a154` and ledger `d9d6ec594691`, declares `HOLD` while any provisional/missed/open/external item remains, and contains zero personal paths or secrets.
   - `docs/v0.1.0/swarm.py verify --against cdc18ee3` exits `0`.
2. [`bench/v010/q10/tests/test_q10_candidate.py`](../../../../bench/v010/q10/tests/test_q10_candidate.py) — passing live-repo control plus 6 negative controls (tampered `RELEASE` decision, dropped `A42` row, personal path and `ghp_` secret leaks, re-injected `push: tags: ['v*']` workflow trigger, missing order / invalid SHA / `..` traversal evidence, and `publication_authorized: true`).

## Exact Commands

```sh
python3 -B -m unittest discover -s bench/v010/q10/tests -v
python3 -B bench/v010/q10/verify_candidate.py
bash tools/check_docs_codeblocks.sh
python3 -B docs/v0.1.0/swarm.py verify --against cdc18ee3
```

## Complete 45-Row Scorecard Matrix (`A01`–`A45`)

Counts are computed directly from `docs/v0.1.0/plan.json` (`review_gates`) and `origin/v0.1.0/ledger:ledger.json` (excluding `Q10` itself). No row is marked `GREEN / RELEASE` while required hardware, people, money, cross-OS, or missed-target items remain open.

| Row | Measure | Linked (Acc/Prov/Missed) | Key Evidence | Status on Candidate |
| --- | --- | --- | --- | --- |
| `A01` | Correctness | 176 (94/82/56) | [FEATURES.md](../../../FEATURES.md), [Q09](../Q09/README.md), [Z06](../Z06/README.md) | IMPLEMENTED / QUALIFICATION OPEN |
| `A02` | Ownership | 56 (42/14/10) | [C02](../C02/README.md), [L02](../L02/README.md), [R04](../R04/README.md) | IMPLEMENTED / QUALIFICATION OPEN |
| `A03` | Language conformance | 76 (45/31/20) | [Q02](../Q02/README.md), [L12](../L12/README.md), [Z03](../Z03/README.md) | IMPLEMENTED / QUALIFICATION OPEN |
| `A04` | Everyday use | 45 (36/9/4) | [L09](../L09/README.md), [Q02](../Q02/README.md), [R02](../R02/README.md) | IMPLEMENTED / QUALIFICATION OPEN |
| `A05` | Task progress | 41 (24/17/10) | [S04](../S04/README.md), [S07](../S07/README.md), [R08](../R08/README.md) | IMPLEMENTED / QUALIFICATION OPEN |
| `A06` | High fan-out | 27 (19/8/4) | [S04](../S04/README.md), [S06](../S06/README.md), [R10](../R10/README.md) | IMPLEMENTED / QUALIFICATION OPEN |
| `A07` | Durable service W5 | 37 (12/25/17) | [S04](../S04/README.md), [S06](../S06/README.md), [X08](../X08/README.md) | IMPLEMENTED / QUALIFICATION OPEN |
| `A08` | Shop and storage | 42 (24/18/11) | [X08](../X08/README.md), [R07](../R07/README.md), [S05](../S05/README.md) | IMPLEMENTED / QUALIFICATION OPEN |
| `A09` | Recording and replay | 30 (12/18/12) | [T02](../T02/README.md), [T03](../T03/README.md), [T05](../T05/README.md) | IMPLEMENTED / QUALIFICATION OPEN |
| `A10` | Resident Dispatch | 26 (7/19/11) | [G06](../G06/README.md), [G07](../G07/README.md), [F03](../F03/README.md) | IMPLEMENTED / QUALIFICATION OPEN |
| `A11` | Placement | 17 (5/12/5) | [E08](../E08/README.md), [G08](../G08/README.md), [G01](../G01/README.md) | IMPLEMENTED / QUALIFICATION OPEN |
| `A12` | Dispatch Live | 16 (5/11/5) | [F03](../F03/README.md), [F04](../F04/README.md), [G09](../G09/README.md) | IMPLEMENTED / QUALIFICATION OPEN |
| `A13` | Interactive applications | 41 (19/22/10) | [X02](../X02/README.md), [X06](../X06/README.md), [Y03](../Y03/README.md) | IMPLEMENTED / QUALIFICATION OPEN |
| `A14` | Real-time audio | 38 (16/22/10) | [G11](../G11/README.md), [X07](../X07/README.md), [D09](../D09/README.md) | IMPLEMENTED / QUALIFICATION OPEN |
| `A15` | Small artifacts | 39 (16/23/14) | [B05](../B05/README.md), [D06](../D06/README.md), [Q09](../Q09/README.md) | IMPLEMENTED / QUALIFICATION OPEN |
| `A16` | Installation and growth | 48 (28/20/14) | [B05](../B05/README.md), [P08](../P08/README.md), [Q09](../Q09/README.md) | IMPLEMENTED / QUALIFICATION OPEN |
| `A17` | Compiler feedback | 61 (43/18/11) | [V05](../V05/README.md), [R18](../R18/README.md), [Y09](../Y09/README.md) | IMPLEMENTED / QUALIFICATION OPEN |
| `A18` | Edit through result | 34 (13/21/14) | [Q08](../Q08/README.md), [B02](../B02/README.md), [W07](../W07/README.md) | IMPLEMENTED / QUALIFICATION OPEN |
| `A19` | Rust and Blood | 56 (20/36/24) | [Q03](../Q03/README.md), [Y12](../Y12/README.md), [V02](../V02/README.md) | IMPLEMENTED / QUALIFICATION OPEN |
| `A20` | Agent effectiveness | 18 (7/11/7) | [T09](../T09/README.md), [Z06](../Z06/README.md) | STRETCH / MISSED — OWNER DECISION |
| `A21` | Portability and adoption | 38 (11/27/21) | [Q04](../Q04/README.md), [Q06](../Q06/README.md), [X04](../X04/README.md) | IMPLEMENTED / QUALIFICATION OPEN |
| `A22` | Recovery | 46 (19/27/19) | [Y05](../Y05/README.md), [G09](../G09/README.md), [S06](../S06/README.md) | STRETCH / MISSED — OWNER DECISION |
| `A23` | First-use success | 32 (10/22/16) | [Y01](../Y01/README.md), [Q05](../Q05/README.md), [T09](../T09/README.md) | STRETCH / MISSED — OWNER DECISION |
| `A24` | Application breadth | 39 (10/29/24) | [Q05](../Q05/README.md), [X08](../X08/README.md), [Y02](../Y02/README.md) | IMPLEMENTED / QUALIFICATION OPEN |
| `A25` | Reason to switch | 33 (9/24/20) | [Y12](../Y12/README.md), [Z05](../Z05/README.md), [Z06](../Z06/README.md) | STRETCH / MISSED — OWNER DECISION |
| `A26` | Maintenance and trust | 46 (16/30/22) | [C06](../C06/README.md), [Y10](../Y10/README.md), [Z05](../Z05/README.md) | STRETCH / MISSED — OWNER DECISION |
| `A27` | Edit to answer | 6 (5/1/1) | [E04](../E04/README.md), [V05](../V05/README.md), [Y09](../Y09/README.md) | IMPLEMENTED / QUALIFICATION OPEN |
| `A28` | Cold check | 2 (2/0/0) | [B02](../B02/README.md), [R18](../R18/README.md) | GREEN on linked orders (1M-line scale open) |
| `A29` | Edit to running | 3 (2/1/1) | [W07](../W07/README.md), [Q08](../Q08/README.md), [E06](../E06/README.md) | IMPLEMENTED / QUALIFICATION OPEN |
| `A30` | Always on recording | 2 (1/1/1) | [E03](../E03/README.md), [T02](../T02/README.md) | IMPLEMENTED / QUALIFICATION OPEN |
| `A31` | Tasks at rest | 1 (0/1/1) | [S04](../S04/README.md), [Z06](../Z06/README.md) | STRETCH / MISSED — OWNER DECISION |
| `A32` | Same answer everywhere | 8 (1/7/5) | [E01](../E01/README.md), [M01](../M01/README.md), [G06](../G06/README.md) | STRETCH / MISSED — OWNER DECISION |
| `A33` | Kernels against Rust | 9 (5/4/3) | [V02](../V02/README.md), [V03](../V03/README.md), [Q03](../Q03/README.md) | IMPLEMENTED / QUALIFICATION OPEN |
| `A34` | Ownership proof | 6 (4/2/2) | [C02](../C02/README.md), [E05](../E05/README.md), [C05](../C05/README.md) | IMPLEMENTED / QUALIFICATION OPEN |
| `A35` | Slime's own exam | 3 (2/1/0) | [H05](../H05/README.md), [T09](../T09/README.md), [Z06](../Z06/README.md) | STRETCH / MISSED — OWNER DECISION |
| `A36` | Multicore replay | 5 (3/2/2) | [E02](../E02/README.md), [W01](../W01/README.md), [Z06](../Z06/README.md) | STRETCH / MISSED — OWNER DECISION |
| `A37` | Ten thousand futures | 4 (2/2/1) | [E07](../E07/README.md), [W03](../W03/README.md) | IMPLEMENTED / QUALIFICATION OPEN |
| `A38` | Smallest programs | 4 (2/2/2) | [B05](../B05/README.md), [Q09](../Q09/README.md) | IMPLEMENTED / QUALIFICATION OPEN |
| `A39` | Package depth | 1 (0/1/1) | [Q06](../Q06/README.md), [Z06](../Z06/README.md) | STRETCH / MISSED — OWNER DECISION |
| `A40` | No hidden slow paths | 4 (3/1/1) | [D01](../D01/README.md), [Q03](../Q03/README.md) | IMPLEMENTED / QUALIFICATION OPEN |
| `A41` | Slime in Slime | 3 (1/2/2) | [Z03](../Z03/README.md), [Z04](../Z04/README.md) | STRETCH / MISSED — OWNER DECISION |
| `A42` | Real code moves over | 7 (2/5/5) | [Z01](../Z01/README.md), [Z02](../Z02/README.md), [Z05](../Z05/README.md) | STRETCH / MISSED — OWNER DECISION |
| `A43` | Bugs found fast | 3 (2/1/1) | [H15](../H15/README.md), [T08](../T08/README.md) | IMPLEMENTED / QUALIFICATION OPEN |
| `A44` | Cause from the recording | 1 (0/1/1) | [T03](../T03/README.md), [Z06](../Z06/README.md) | STRETCH / MISSED — OWNER DECISION |
| `A45` | Reviewers catch faults | 1 (1/0/0) | [H01](../H01/README.md), [Z06](../Z06/README.md) | GREEN on linked order (200-fault trial open) |

Note on `Z06` moonshot column (`bench/v010/moonshot/results-macos-arm64.json`, verified `Z06`): `met=0`, `partial=35`, `not_met=1` (`A25`, per `Y12` `adoption_gate_passed=false`), `blocked_external=9` (`A20`, `A22`, `A23`, `A26`, `A31`, `A32`, `A35`, `A36`, `A44`), `overall_moonshot_column_passed=false`, `owner_decision_approved=false`.

## Unified Post-Wave-4 Verification Matrix

### macOS ARM64 (`c0506c6e` unified sweep + PR `#599` sync to `5e616e42`, 23/23 PASS)

| Check | Result | Key Metrics / Hashes |
| --- | --- | --- |
| Release build (`slime-cli`) | PASS (`294.66s`) | `34,881,888 B` |
| `tools/dist/check-version.py` | PASS (`1.09s`) | `Slime 0.0.10` consistent across workspace, lockfiles, browser, runtime, HTTP, dist |
| `clippy --workspace --all-targets -- -D warnings` | PASS (`108.84s`) | All 33 crates `0w/0e` |
| `slime-wasm` tests | PASS (`24.69s`) | `15/15` |
| `01_hello_math.slime` | PASS (`0.19s`) | `3/3` (`7.30 ms`) |
| `slime cluster verify --workers 2 --steps 4 --kill-step 2` | PASS (`0.08s`) | `recoveries=1`, `parity_exact=true`, `effects=4/4`, `sha256=c3bed597...d29f`, `28.114 ms` |
| `ecosystem_audit.py --strict-trusted` | PASS (`5.86s`) | `81/81` check & verify, `80/80` consumer, `78/78` test pkgs (`153` tests, `0` failed), `75` grant-free, `trusted_unverified_self=[]`, `53,663` LOC |
| Android `--host-jni` | PASS (`9.92s`) | `JNI_HOST_CHECK_OK layout=51 ticks=1 replay_bytes=1209` |
| iOS `--host-checks` (+ Wave 4F Simulator) | PASS (`12.71s`) | `libmobile_core.o` `199,568 B` raw / `184,216 B` code; iOS 27.0 Simulator `SLMRUN02` `2,872 B` |
| `compiler/tests/stage_bootstrap.sh` | PASS (rel `Z03_WORK`) | `stage2.c==stage3.c` `e097fbe7...8a48`, `stage2==stage3` `6b1063e5...529d`, `self_check={"modules":11,"diags":[]}`, `20/20` neg, `7/7` + `25/25` diff |
| `bench/v010/q09/tests` (post-PR `#599` `5e616e42`) | PASS (`1.559s`) | `11/11` (synced `66 -> 81` packages with independent discovery + `0` missing licenses) |
| `slime-gpu` (Metal 4 ray-query + `ComputeGraph` + `G01` HLSL) | PASS (`8.02s`) | `6/6` (`w4e_review_birch_adversarial 3/3`, `y07_live_metal_ray_query 1/1`, `g07_live_metal_compute_graph 1/1`, `g01_hlsl_struct_array 1/1`) |
| `slime-migrate` | PASS (`5.38s`) | `10/10` (`w4b_regressions 4/4`, `birch/cedar/spruce` adversarial green) |
| `slime-port` | PASS (`10.14s`) | `29/29` parity vs `clang`/`go`/`node` |
| `slime-cli` targeted suites | PASS (`71.00s`) | `12/12` (`cli_command_goldens 2`, `contracts_v007_sync 4`, `w4d_cluster_e2e 4`, `w4d_review_maple_adversarial 2`) |
| `check_contracts.py` | PASS (`1.62s`) | `710` fns across 11 services; `slime-rt-c 4151 / 8000` |
| `gen_v007_api_docs.py --check` | PASS (`0.09s`) | OK |
| `spec_facts.py --check` & `test_spec_facts.py` | PASS (`3.64s`) | `packages=73, cli=52, stdlib=57, keywords=36, mcp=16, targets=29, diagnostics=274`; `9/9` |
| `build_offline_help.py --check` | PASS (`0.08s`) | `173,853 B`, `20` sections |
| `check_docs_codeblocks.sh` | PASS (`2.00s`) | `106` blocks (`check=11, run=52, pkg=1, compile_fail=42, ignore=0`) |
| `validate_editor.mjs` | PASS (`0.33s`) | `46` regexes, `36/36` keywords |
| `swarm.py verify --against cdc18ee3` | PASS (`5.55s`) | `177` orders, `45` gates, `28` inherited, `427` source items |

### E2B Debian GNU/Linux 12 (bookworm) x86-64 (`c0506c6e`, `kernel 6.1.190+`, `gcc 12.2.0`, `clang 14.0.6`, `Mesa Lavapipe Vulkan 1.3.230`, `SPIRV-Tools v2023.1`)

- **Cross-OS / cross-arch / cross-compiler DDC fixed point (`Z04` / `Z03`):** `stage2_macos_seed.c == stage3_gcc.c == stage3_clang.c` exact SHA-256 `e097fbe7d4a8c7eb9ee79f5331bf63d7f62b80e678ba9dd7286eb0eac0cb8a48`.
- **Vulkan SPIR-V validation (`Y07`):** Khronos `spirv-val --target-env vulkan1.3` on emitted `SPV_KHR_ray_query` SPIR-V 1.4 (`3,552 B`, `888` words) -> `EXIT=0` (`Y07_SPIRV_VAL_OK`).
- **Live Vulkan 1.3 Mesa Lavapipe (`G06`):** `slime_gpu_vulkan` `PROBE`, `COPY` blit, SPIR-V `COMPILE`/`DISPATCH` `(52, 62, 72, 82)`, 2D `rgba8unorm` `CREATE_TEX`/`READ_TEX` -> `EXIT=0` (`LAVAPIPE_VULKAN13_FULL_E2E_OK`).
- **C11 runtime portability:** all 5 amalgamated C11 runtimes compile cleanly under Debian GCC 12.2 `-std=c11 -Wall -Wextra -Werror`, and `check_contracts.py --trusted-only` passes (`4151/8000`).
- **Linux sanitizers:** ASan + LSan (`detect_leaks=1`) + UBSan on `test_slime_tasks.c` + `test_slime_tls.c` -> `EXIT=0` (`0` leaks, `0` errors).
- **Packaging & host receipt:** `X03` Debian `dpkg-deb` tests `7/7` PASS; `Q04` Linux x86-64 host inventory receipt emitted (`slime.q04.inventory.v1`).

## Waves 1–4 Feature-Completion Pass Summary (`31` Feature PRs + Stabilization)

| Wave | PRs & Integration Merges |
| --- | --- |
| Wave 1 (`10/10`) | `1J` `#562` `e51be7f2` (`Z01,Z02,Z03`), `1F` `#558` `b4511a93` (`Y06,D09,X05`), `1D` `#559` `893c32c7` (`M02,V04,T07,V02,B05`), `1I` `#563` `da1b269d` (`Q06,Q02`), `1A` `#565` `2942671a` (`Q03,D06,L12`), `1G` `#564` `e6c9c7f6` (`S05,P05,P07,K03`), `1E` `#560` `c30a8be7` (`M03,G12,M04,X09`), `1B` `#566` `008f06d7` (`T09,T02,C05,G01,T05`), `1C` `#561` `45b6f6f6` (`T05,W03,G06,G11,X07,E01,E08`), `1H` `#574` `9a01f942` (`Z04,Z05,Q05,Q08,X03,X08,X10,Y05,Y07,F04`) |
| Wave 2 (`7/7`) | `2C` `#567` `9c1a5765` (`W03,B05,Q04`), `2A` `#570` `e770635f` (`S04`), `2F` `#571` `8a888027` (`Q06,M03,G12`), `2B` `#568` `e4265d5b` (`Y11,G07,F03`), `2E` `#573` `125a3800` (`V03,W03,C01`), `2D` `#572` `6c3cbb23` (`D09,Y06,Q06`), `2G` `#576` `c49bd662` (`S05,R12,Y05`) |
| Wave 3 (`5/5`) | `3B` `#578` `11059136` (`D09,Y06`), `3A` `#579` `7ce5995f` (`K03,G07`), `3D` `#580` `a3323f7d` (`Y07`), `3C` `#583` `ac476b8d` (`X08`), `3E` `#581` `17ddb5c3` (`M04`) |
| Wave 4 (`9/9`) | `4F` `#591` `262f50c5` (`X04`), `4C` `#589` `261577a6` (`Z02`), `4H` `#592` `9b4a15e9` (`Q06` `81/81`), `4A` `#590` `fcd427de` (`Z03`), `4G` `#593` `6ec73d1f` (`D09` MP3), `4E` `#595` `a625d69c` (`Y07,G07,G01`), `4D` `#594` `fae8121a` (`M04` `slime cluster`), `4B` `#596` `a527e79f` (`Z01`), `4A-2` `#597` `c0506c6e` (`Z03` enums/`for`-in) |
| Stabilization & docs | `Z06` `#557` `9d753c4b`, trackers `#569`/`#577`/`#588`/`#598`, lockfile `#575`, pre-Q09 `#582`, `wasm-ld` `#584`, `spec_facts` `#585`, Linux Vulkan/GCC12 `#586`, `Q09` `#587`, `Q09` test sync `#599` `5e616e42` |

## Missed Targets, External Open Checks & Owner Decisions

Per `origin/v0.1.0/ledger` (`d9d6ec594691`): **`82` provisional orders** remain open (`56` with `missed: true`), **`50` orders** carry `external` owner-list items ([OWNER-LIST.md](../../../OWNER-LIST.md)), and **`5` moonshot orders** stay honestly `Missing functionality`:

1. **Five remaining software moonshots (Section A):** `D09` (AV1 pixel synth, Opus SILK/CELT, H.264/HEVC/VP9/AV1 video, VP8 inter-frames), `Q06` (`300`-package target + `5` external projects/maintainers; currently `81/81`), `Z01` (`>=90%` unedited fns + `0/26` whole-package `slime check`; currently `73.94%`), `Z02` (`>=85%` across `80` external open packages), `Z03` (full 285k-LOC Rust parity; currently `std` `49/57` `86.0%`, `packages` `131/150` `87.3%`).
2. **Hardware (`OWNER-LIST.md`):** 6-vendor GPUs (NVIDIA, AMD, Intel, Apple, Qualcomm, ARM; discrete/resettable), physical iPhone & Android devices, Cortex-M / RISC-V / 3-family boards, wipeable PC & switchable power-cut host, real audio interface & DAW host, 64-core host, 4 GPU cluster machines, AVX-512/SVE/RVV hosts, clean Mac/Windows/Linux desktops & IME keyboards, quiet dual-host benchmark rigs.
3. **People & signing (`OWNER-LIST.md`):** 20 first-time developers (`Y01`/`T09`), 5 pilot users (`Q05`), 2 independent migration teams (`Y12`), 1 real Rust service with permission (`Z05`), 1 independent non-macOS demo reproducer (`F04`), 1 outside contributor (`Y11`), security contact (`C06`), Mac/Windows/phone signing identities & developer accounts (`P08`/`X04`), original 1,167 ownership corpus if retained (`R02`), and owner decision on [`bench/v010/moonshot/OWNER-DECISION-DOSSIER.md`](../../../../bench/v010/moonshot/OWNER-DECISION-DOSSIER.md) (`Z06`).
4. **Money (`OWNER-LIST.md`):** external cryptography audit (`D05`), paid 2-provider agent trials (`T09`), rented multi-GPU training/cluster hosts (`M03`/`M04`).

## Known Risks & What Is Still Not True

- **`slime-lower::g01_std_56_gpu_sweep` runtime:** SIGTERM'd after ~7 min at 81.7% CPU inside `slime_gpu::race_check::RaceChecker::{check_stmts,eval_expr}` exponential mutual recursion during the full 33-crate sweep on `965616a1` (tracked for memoization/pruning before automated CI enables it).
- **Pre-`Q10` full 33-crate workspace sweep (`965616a1`, macOS ARM64, `SLIME_ENFORCE_TIMING=0 cargo test --locked --workspace --no-fail-fast`, `4,048s`):** `1,174` suites — **`5,049` passed / `40` failed / `23` ignored** (`33` failing suites incl. `g01_std_56_gpu_sweep` SIGTERM), alongside `clippy --workspace --all-targets -- -D warnings` `0w/0e`, `slime-wasm` `rc=0`, `check_contracts` `710` fns / `4151/8000`, `ecosystem_audit` `66/66` (`81/81` post-Wave-4H), and `verify_y11.py` OK. Honest root-cause grouping of the `40` failures (pre-existing on `965616a1`, reinforcing `HOLD`):
  - **1,500-line split-layout guards drifted over ceiling (4):** `slime-check::{h08_module_layout,h08_review_split_guard}` (`src/calls/methods.rs` = 1,508 lines), `slime-llvm::h10_split_layout`, `slime-lower::h09_split_guard` (`crates/slime-mir/src/bounds/analyze.rs` = 1,510 lines).
  - **Code/contract regressions needing triage (11):** `slime-interop` Kotlin callback rejections (`p07_ecosystems_e2e`, `p07_kotlin_callback_returns`, `p07_review_maple_adversarial`); `slime-lower` `b03` `OptVerifyFailure { pass: CopyRemoval }` (2), `g01_check_gpu_source` inactive `when` false positive (1), `g02` `final_outputs` mismatch (1), `l04` `E0315` (1); `slime-pkg` `l01` `E0315`/`E_CONTRACT_MISMATCH` (3).
  - **Environment / prebuilt binary / headless desktop tests (24+):** `slime-forks::w03_review_spruce_adversarial` (`SLIME_GPU_METAL` unset, 2), `slime-gpu::m01_review_spruce_gpu_adversarial` (`slime_gpu_metal` absent, 1), `slime-interop::t13_live_c_libs` (`target/release/slime`), `slime-migrate::z01_differential_parity` (`SLIME_BIN`, 2), `slime-cli` integration suites (`explain_codegen_e2e`, `forall_prop_e2e`, `g10_explain_perf` [2], `m02_grad_syntax`, `p03_replay`, `plan_dependencies`, `r09_task_admission`, `reproducible_locks`, `ticket13_context_builtins`, `v007_merge3_path` [2], `v007_server_surface` [2], `w01_review_birch_adversarial`, `y01_onboarding`), 2 headless desktop `cap_providers` panics, and `cli::tests::command_declarations_are_complete_unique_and_consistent` (missing golden JSON). Note `bench/v010/q09/tests` failed `errors=2` on `965616a1` (pre-Wave-4 run after target-dir cleanup), and failed `2/11` (`81 != 66`) on `c0506c6e` before PR `#599` synced it to `11/11` at `5e616e42`.
- **`stage_bootstrap.sh` with absolute `Z03_WORK`:** when `Z03_WORK` is an absolute path under `SLIME_GRANT_FS_ROOT`, `stage_bootstrap.sh` exits `1` writing the intermediate C file (default relative `Z03_WORK` passes cleanly).
- **`Z03` non-blocking gaps (Waves 4A/4A-2):** `comptime for`, const-generic values, and module-qualified calls pass `check` only (not lowered on backends); C backend omits bounds checks and truncates `to_<int>` conversions where VM/Rust trap; `slimec` lacks `E_BORROW_ESCAPE`, accepts unknown primitive methods / `ComptimeField` fields, and `split_use_leaf` can miss `E0406` on nested paths.
- **Earlier baseline limits preserved:** `C05` Windows proof budget `9,226 ms > 9,000 ms`, `R18` paired Hello `1.30 -> 1.34 ms`, `M02` LP02 median `3.044x > 3x`, `C01` two Windows TSan cases & whole-runtime line goal (`FULL_RUNTIME_RATCHET_LINES = 46_397`), `Q09` internal workspace crate `slime-test-allocator` lacks `license` field, `Q09` `package-kit.sh --run-kit` and production Ed25519 key open, and `Y12` Blood `0.0.19` vs `register.json` `0.0.22` version skew.
- **No release authorized:** `Q10` records **`HOLD`**. Merging to `main`, tagging, publishing, or releasing requires separate explicit authorization from the project owner after closing or waiving the open checks above.

## Q10 Verifier Results

Executed on `5e616e42c6c055b3935fbe04d47acdc96454a154` (macOS `arm64`, `Python 3.15.3`, `$0.00` cost, zero Cargo rebuild):

- `python3 -B -m unittest discover -s bench/v010/q10/tests -v` — **`Ran 7 tests in 22.140s — OK`** (passing live-repo control + 6 negative controls).
- `python3 -B bench/v010/q10/verify_candidate.py` — **`ok: true`**, `internal_decision: "hold"`, `publication_authorized: false`, `accepted_count: 94`, `provisional_count: 82`, `missed_count: 56`, `open_count: 82`, `external_orders_count: 50`, `prior_orders_covered: 176`, `verified_commits: 176`, `verified_evidence: 176`, `active_orders: ["Q10"]`, `review_orders: []`, `held_orders: []`.
- `bash tools/check_docs_codeblocks.sh` — **`OK: verified 106 slime code blocks (check=11, run=52, pkg=1, compile_fail=42, ignore=0, legacy_spec_fragments=0)`**.
- `python3 -B docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration` — clean (`177 work orders, 45 gates and 28 inherited tickets`, `427 source items traced`).
