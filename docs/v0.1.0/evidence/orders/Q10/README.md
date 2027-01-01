# Slime v0.1.0 review draft

- **Candidate base revision:** `34fcce2fc918c5fd8aa9a715825f13ee4ba78e13`
- **Ledger snapshot:** `9ad5a5901fcc98af33c584079f48318067ae077a`
- **Internal decision:** **`HOLD`**
- **Publication authorized:** false

This draft is for reviewing the implementation. Q10 is still active. A successful audit confirms that the source, ledger and evidence agree. It does not certify performance, hardware coverage or release readiness. The compiler still identifies itself as 0.0.10.

The [feature tracker](../../../FEATURES.md) records 171 confirmed implementations. The [qualification backlog](../../../QUALIFICATION-BACKLOG.md) separates the five implementation gaps from the other 77 provisional orders. The ledger records 94 accepted and 82 provisional, including 56 missed targets. All 45 gates still need qualification on the same source. Earlier evidence below belongs to the revisions named.

## Try the review build

From a clean checkout of this draft, build once using the [project toolchain](../../../../../AGENTS.md). If the local executable already exists, start with the version check. The snapshot intentionally retains the workspace version. The math example should pass three tests on each execution engine. The cluster example should recover one worker, maintain parity and record each of four effects once.

```sh
cargo build --locked --offline --release -p slime-cli
python3 -B tools/dist/check-version.py target/release/slime
target/release/slime test examples/01_hello_math.slime --no-record
target/release/slime test examples/01_hello_math.slime --backend jit --no-record
target/release/slime cluster verify --workers 2 --steps 4 --kill-step 2
```

## Checks on the combined source

The source at [34fcce2f](https://github.com/robzilla1738/slime/commit/34fcce2fc918c5fd8aa9a715825f13ee4ba78e13) includes #603 through #608 and the independent cases. The Mac used macOS 27.3.1, Apple M5 Max, Rust and Cargo 1.100.1, Clang 23.1.8, Python 3.15.3 and Node 26.15.1.

- 46 focused tests passed for task admission, real-time waits, recording, server behavior, gradients and trusted code. All 11 Q09 rehearsal tests passed.
- Runtime contract checks covered 710 exported functions across 11 services. All ten amalgamations matched. Specification checks and editor validation passed.
- The review audit at `fb510d71` passed all 19 tests. An independent reviewer added a stale assignment case in `f5f9319a`, bringing the total to 20 passing tests. It verified the 176 prior order commits are ancestors of the pinned source and found each order’s evidence at its recorded commit. Five original negative controls failed at `281808d7`. The earlier draft accepted unrelated history, the wrong evidence file, self-review, incorrect counts and conflicting decisions. The updated verifier rejected all five, and rejected a stale source pin during assembly.
- The open [Metal sanitizer finding](../R09/compact-waits.md) also reproduced in an independent Apple-only control with 5,224 bytes reported. No check was suppressed. A separate duplicate diagnostic for active transitive Console calls remains open.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=7
cargo test --locked --offline -p slime-cli --test r09_task_admission --test r09_review_mixed_timer --test cli_review_redwood --test m02_grad_syntax --test v007_merge3_path --test v007_server_surface --test w01_review_birch_adversarial -p slime-mir --test c01_trusted_inventory --test c01_review_trusted_inventory_adversarial --no-fail-fast -- --test-threads=1
python3 -B runtime/tools/amalgamate.py --check
python3 -B runtime/contracts/check_contracts.py
python3 -B -m unittest discover -s bench/v010/q09/tests
python3 -B tools/spec_facts.py --check
node tools/validate_editor.mjs
```

### Optimized Mac build

The CLI build took 2 minutes 56 seconds with prebuilt dependencies. The binary measured 34,912,096 bytes. Its local SHA-256 is `36f2cb4066215ad4a289932ea994b4747220749962790add8d4c95f868f54291`. This identifies this Mac artifact only. These measurements do not establish a performance or size pass against a qualified baseline.

The VM and JIT each passed all three math cases. The cluster run reported one recovery with exact parity and four effects out of four. The package audit checked and verified all 81 packages. All 80 library consumers passed and 78 packages ran 153 tests without failures. All 106 documentation examples passed their specified checks. Three C interop cases and three Rust migration cases passed. The self-host bootstrap produced identical stage-two and stage-three binaries and C output. All 25 generated programs agreed across engines. Full compiler parity remains open.

```sh
export SLIME_BIN="$PWD/target/release/slime"
shasum -a 256 "$SLIME_BIN"
bash tools/check_docs_codeblocks.sh
python3 -B bench/v008/packages/ecosystem_audit.py --slime "$SLIME_BIN" --strict-trusted
cargo test --locked --offline --no-fail-fast -p slime-interop --test t13_live_c_libs -p slime-migrate --test z01_differential_parity
SLIME="$SLIME_BIN" Z03_WORK=target/q10-selfhost-34fcce2f bash compiler/tests/stage_bootstrap.sh
```


## Verify the draft

Use a clean full checkout of the review branch with the ledger available locally. The audit reports the exact review commit separately from the compiler source revision. Only the Q10 audit and progress pages can differ between them.

```sh
git fetch origin v0.1.0/ledger
python3 -B -m unittest discover -s bench/v010/q10/tests -v
python3 -B bench/v010/q10/verify_candidate.py
python3 -B docs/v0.1.0/feature_progress.py --check
```

## Changes since the previous integration checkpoint

The review combines the fixes below on an isolated worktree based on [68a02adc](https://github.com/robzilla1738/slime/commit/68a02adc754237fbf9595666be20ab4ee69435ce). The review branch includes the independent regression cases with each repair. The shared base has its own checks and merge queue.

| Change | What to look for | Evidence |
| --- | --- | --- |
| [#603](https://github.com/robzilla1738/slime/pull/603) | Effects from inactive target branches no longer leak into active builds. Invalid types still fail. | [Checker](../../stab-b2-when-effects.md) |
| [#604](https://github.com/robzilla1738/slime/pull/604) | A real test can print through a helper. An ordinary export named like a test cannot. Both seeded parser failures remain visible. | [Test runner](../../stab-e.md) |
| [#605](https://github.com/robzilla1738/slime/pull/605) | The product of 2, 3 and 5 is 30. An empty product returns 1 and an explicit zero seed stays zero. The GPU race checker retains the lane guard. | [GPU and optimizer](../G01/stab-a.md) |
| [#606](https://github.com/robzilla1738/slime/pull/606) | A single manifest edit covers both an edition change and a new dependency path. Restore preserves CRLF and refuses intervening edits. | [Upgrade](../P03/edition-upgrade.md) |
| [#607](https://github.com/robzilla1738/slime/pull/607) | Paired builds check default recording and explicit opt-out. Nested gradients have known answers on VM, JIT and native. Cycles must fail. | [CLI test corrections](../../cli-regressions-jan.md) |
| [#608](https://github.com/robzilla1738/slime/pull/608) | The native scheduler reports a closed channel deadlock. Timers and external waits can still make progress. | [Task runtime and sanitizer results](../R09/compact-waits.md) |

### Combined checks at edd5a7a0

The first four repairs passed 22 checker, lowering, GPU and MIR tests together. All 23 CLI tests passed, including the reviewer’s mixed property report and migration cases. All ten Metal and simulation tests passed on the local Mac. The standard library GPU sweep ran separately on the earlier repair branch. Only the Metal backend was exercised on physical GPU hardware in this pass.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=7
export CARGO_TARGET_DIR="$PWD/target"
export SLIME_GPU_METAL="$CARGO_TARGET_DIR/slime-rt-gpu/slime_gpu_metal"
cargo test --locked --offline --no-fail-fast -p slime-check --test target_effects --test b2_when_review -p slime-lower --test g01_check_gpu_source --test g02_reduce_combiners --test stab_a_review_product --test b03_apps_equiv -p slime-gpu --test stab_a_race_check_scaling --test stab_a_review_lane -p slime-mir --test test_console_scope
bash runtime/slime-rt-gpu/build.sh "$CARGO_TARGET_DIR/slime-rt-gpu"
cargo test --locked --offline --no-fail-fast -p slime-forks --test w03_review_spruce_adversarial -p slime-gpu --test m01_review_spruce_gpu_adversarial
cargo test --locked --offline -p slime-cli --no-fail-fast --test p03_replay --test p03_review_redwood --test plan_dependencies --test stab_e_redwood --test forall_prop_e2e --test reproducible_locks --test y01_onboarding
```


## Scorecard

The counts below cover the 176 orders preceding Q10. Missed targets are included in the provisional count. The linked reports provide historical evidence for review. The final column tracks qualification on this source only.

| Row | Measure | Linked (Acc/Prov/Missed) | Key Evidence | Status on Candidate |
| --- | --- | --- | --- | --- |
| `A01` | Correctness | 176 (94/82/56) | [FEATURES.md](../../../FEATURES.md), [Q09](../Q09/README.md), [Z06](../Z06/README.md) | OPEN |
| `A02` | Ownership | 56 (42/14/10) | [C02](../C02/README.md), [L02](../L02/README.md), [R04](../R04/README.md) | OPEN |
| `A03` | Language conformance | 76 (45/31/20) | [Q02](../Q02/README.md), [L12](../L12/README.md), [Z03](../Z03/README.md) | OPEN |
| `A04` | Everyday use | 45 (36/9/4) | [L09](../L09/README.md), [Q02](../Q02/README.md), [R02](../R02/README.md) | OPEN |
| `A05` | Task progress | 41 (24/17/10) | [S04](../S04/README.md), [S07](../S07/README.md), [R08](../R08/README.md) | OPEN |
| `A06` | High fan-out | 27 (19/8/4) | [S04](../S04/README.md), [S06](../S06/README.md), [R10](../R10/README.md) | OPEN |
| `A07` | Durable service W5 | 37 (12/25/17) | [S04](../S04/README.md), [S06](../S06/README.md), [X08](../X08/README.md) | OPEN |
| `A08` | Shop and storage | 42 (24/18/11) | [X08](../X08/README.md), [R07](../R07/README.md), [S05](../S05/README.md) | OPEN |
| `A09` | Recording and replay | 30 (12/18/12) | [T02](../T02/README.md), [T03](../T03/README.md), [T05](../T05/README.md) | OPEN |
| `A10` | Resident Dispatch | 26 (7/19/11) | [G06](../G06/README.md), [G07](../G07/README.md), [F03](../F03/README.md) | OPEN |
| `A11` | Placement | 17 (5/12/5) | [E08](../E08/README.md), [G08](../G08/README.md), [G01](../G01/README.md) | OPEN |
| `A12` | Dispatch Live | 16 (5/11/5) | [F03](../F03/README.md), [F04](../F04/README.md), [G09](../G09/README.md) | OPEN |
| `A13` | Interactive applications | 41 (19/22/10) | [X02](../X02/README.md), [X06](../X06/README.md), [Y03](../Y03/README.md) | OPEN |
| `A14` | Real-time audio | 38 (16/22/10) | [G11](../G11/README.md), [X07](../X07/README.md), [D09](../D09/README.md) | OPEN |
| `A15` | Small artifacts | 39 (16/23/14) | [B05](../B05/README.md), [D06](../D06/README.md), [Q09](../Q09/README.md) | OPEN |
| `A16` | Installation and growth | 48 (28/20/14) | [B05](../B05/README.md), [P08](../P08/README.md), [Q09](../Q09/README.md) | OPEN |
| `A17` | Compiler feedback | 61 (43/18/11) | [V05](../V05/README.md), [R18](../R18/README.md), [Y09](../Y09/README.md) | OPEN |
| `A18` | Edit through result | 34 (13/21/14) | [Q08](../Q08/README.md), [B02](../B02/README.md), [W07](../W07/README.md) | OPEN |
| `A19` | Rust and Blood | 56 (20/36/24) | [Q03](../Q03/README.md), [Y12](../Y12/README.md), [V02](../V02/README.md) | OPEN |
| `A20` | Agent effectiveness | 18 (7/11/7) | [T09](../T09/README.md), [Z06](../Z06/README.md) | OPEN |
| `A21` | Portability and adoption | 38 (11/27/21) | [Q04](../Q04/README.md), [Q06](../Q06/README.md), [X04](../X04/README.md) | OPEN |
| `A22` | Recovery | 46 (19/27/19) | [Y05](../Y05/README.md), [G09](../G09/README.md), [S06](../S06/README.md) | OPEN |
| `A23` | First-use success | 32 (10/22/16) | [Y01](../Y01/README.md), [Q05](../Q05/README.md), [T09](../T09/README.md) | OPEN |
| `A24` | Application breadth | 39 (10/29/24) | [Q05](../Q05/README.md), [X08](../X08/README.md), [Y02](../Y02/README.md) | OPEN |
| `A25` | Reason to switch | 33 (9/24/20) | [Y12](../Y12/README.md), [Z05](../Z05/README.md), [Z06](../Z06/README.md) | OPEN |
| `A26` | Maintenance and trust | 46 (16/30/22) | [C06](../C06/README.md), [Y10](../Y10/README.md), [Z05](../Z05/README.md) | OPEN |
| `A27` | Edit to answer | 6 (5/1/1) | [E04](../E04/README.md), [V05](../V05/README.md), [Y09](../Y09/README.md) | OPEN |
| `A28` | Cold check | 2 (2/0/0) | [B02](../B02/README.md), [R18](../R18/README.md) | OPEN |
| `A29` | Edit to running | 3 (2/1/1) | [W07](../W07/README.md), [Q08](../Q08/README.md), [E06](../E06/README.md) | OPEN |
| `A30` | Always on recording | 2 (1/1/1) | [E03](../E03/README.md), [T02](../T02/README.md) | OPEN |
| `A31` | Tasks at rest | 1 (0/1/1) | [S04](../S04/README.md), [Z06](../Z06/README.md) | OPEN |
| `A32` | Same answer everywhere | 8 (1/7/5) | [E01](../E01/README.md), [M01](../M01/README.md), [G06](../G06/README.md) | OPEN |
| `A33` | Kernels against Rust | 9 (5/4/3) | [V02](../V02/README.md), [V03](../V03/README.md), [Q03](../Q03/README.md) | OPEN |
| `A34` | Ownership proof | 6 (4/2/2) | [C02](../C02/README.md), [E05](../E05/README.md), [C05](../C05/README.md) | OPEN |
| `A35` | Slime's own exam | 3 (2/1/0) | [H05](../H05/README.md), [T09](../T09/README.md), [Z06](../Z06/README.md) | OPEN |
| `A36` | Multicore replay | 5 (3/2/2) | [E02](../E02/README.md), [W01](../W01/README.md), [Z06](../Z06/README.md) | OPEN |
| `A37` | Ten thousand futures | 4 (2/2/1) | [E07](../E07/README.md), [W03](../W03/README.md) | OPEN |
| `A38` | Smallest programs | 4 (2/2/2) | [B05](../B05/README.md), [Q09](../Q09/README.md) | OPEN |
| `A39` | Package depth | 1 (0/1/1) | [Q06](../Q06/README.md), [Z06](../Z06/README.md) | OPEN |
| `A40` | No hidden slow paths | 4 (3/1/1) | [D01](../D01/README.md), [Q03](../Q03/README.md) | OPEN |
| `A41` | Slime in Slime | 3 (1/2/2) | [Z03](../Z03/README.md), [Z04](../Z04/README.md) | OPEN |
| `A42` | Real code moves over | 7 (2/5/5) | [Z01](../Z01/README.md), [Z02](../Z02/README.md), [Z05](../Z05/README.md) | OPEN |
| `A43` | Bugs found fast | 3 (2/1/1) | [H15](../H15/README.md), [T08](../T08/README.md) | OPEN |
| `A44` | Cause from the recording | 1 (0/1/1) | [T03](../T03/README.md), [Z06](../Z06/README.md) | OPEN |
| `A45` | Reviewers catch faults | 1 (1/0/0) | [H01](../H01/README.md), [Z06](../Z06/README.md) | OPEN |

Note on `Z06` moonshot column (`bench/v010/moonshot/results-macos-arm64.json`, verified `Z06`): `met=0`, `partial=35`, `not_met=1` (`A25`, per `Y12` `adoption_gate_passed=false`), `blocked_external=9` (`A20`, `A22`, `A23`, `A26`, `A31`, `A32`, `A35`, `A36`, `A44`), `overall_moonshot_column_passed=false`, `owner_decision_approved=false`.

## Historical results before the January repairs

### macOS ARM64 (`c0506c6e` unified sweep + PR `#599` sync to `5e616e42`, separate reruns included)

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

## Waves 1–4 implementation history (`31` Feature PRs + Stabilization)

| Wave | PRs & Integration Merges |
| --- | --- |
| Wave 1 (`10/10`) | `1J` `#562` `e51be7f2` (`Z01,Z02,Z03`), `1F` `#558` `b4511a93` (`Y06,D09,X05`), `1D` `#559` `893c32c7` (`M02,V04,T07,V02,B05`), `1I` `#563` `da1b269d` (`Q06,Q02`), `1A` `#565` `2942671a` (`Q03,D06,L12`), `1G` `#564` `e6c9c7f6` (`S05,P05,P07,K03`), `1E` `#560` `c30a8be7` (`M03,G12,M04,X09`), `1B` `#566` `008f06d7` (`T09,T02,C05,G01,T05`), `1C` `#561` `45b6f6f6` (`T05,W03,G06,G11,X07,E01,E08`), `1H` `#574` `9a01f942` (`Z04,Z05,Q05,Q08,X03,X08,X10,Y05,Y07,F04`) |
| Wave 2 (`7/7`) | `2C` `#567` `9c1a5765` (`W03,B05,Q04`), `2A` `#570` `e770635f` (`S04`), `2F` `#571` `8a888027` (`Q06,M03,G12`), `2B` `#568` `e4265d5b` (`Y11,G07,F03`), `2E` `#573` `125a3800` (`V03,W03,C01`), `2D` `#572` `6c3cbb23` (`D09,Y06,Q06`), `2G` `#576` `c49bd662` (`S05,R12,Y05`) |
| Wave 3 (`5/5`) | `3B` `#578` `11059136` (`D09,Y06`), `3A` `#579` `7ce5995f` (`K03,G07`), `3D` `#580` `a3323f7d` (`Y07`), `3C` `#583` `ac476b8d` (`X08`), `3E` `#581` `17ddb5c3` (`M04`) |
| Wave 4 (`9/9`) | `4F` `#591` `262f50c5` (`X04`), `4C` `#589` `261577a6` (`Z02`), `4H` `#592` `9b4a15e9` (`Q06` `81/81`), `4A` `#590` `fcd427de` (`Z03`), `4G` `#593` `6ec73d1f` (`D09` MP3), `4E` `#595` `a625d69c` (`Y07,G07,G01`), `4D` `#594` `fae8121a` (`M04` `slime cluster`), `4B` `#596` `a527e79f` (`Z01`), `4A-2` `#597` `c0506c6e` (`Z03` enums/`for`-in) |
| Stabilization & docs | `Z06` `#557` `9d753c4b`, trackers `#569`/`#577`/`#588`/`#598`, lockfile `#575`, pre-Q09 `#582`, `wasm-ld` `#584`, `spec_facts` `#585`, Linux Vulkan/GCC12 `#586`, `Q09` `#587`, `Q09` test sync `#599` `5e616e42` |

## Missed Targets, External Open Checks & Owner Decisions

The pinned ledger `9ad5a5901fcc` records 82 provisional orders including 56 missed targets. The plan lists external dependencies for 50 orders in the [owner list](../../../OWNER-LIST.md). Five tracked areas still have missing functionality.

1. **Five remaining software moonshots (Section A):** `D09` (AV1 pixel synth, Opus SILK/CELT, H.264/HEVC/VP9/AV1 video, VP8 inter-frames), `Q06` (`300`-package target + `5` external projects/maintainers; currently `81/81`), `Z01` (`>=90%` unedited fns + `0/26` whole-package `slime check`; currently `73.94%`), `Z02` (`>=85%` across `80` external open packages), `Z03` (full 285k-LOC Rust parity; currently `std` `49/57` `86.0%`, `packages` `131/150` `87.3%`).
2. **Hardware (`OWNER-LIST.md`):** 6-vendor GPUs (NVIDIA, AMD, Intel, Apple, Qualcomm, ARM; discrete/resettable), physical iPhone & Android devices, Cortex-M / RISC-V / 3-family boards, wipeable PC & switchable power-cut host, real audio interface & DAW host, 64-core host, 4 GPU cluster machines, AVX-512/SVE/RVV hosts, clean Mac/Windows/Linux desktops & IME keyboards, quiet dual-host benchmark rigs.
3. **People & signing (`OWNER-LIST.md`):** 20 first-time developers (`Y01`/`T09`), 5 pilot users (`Q05`), 2 independent migration teams (`Y12`), 1 real Rust service with permission (`Z05`), 1 independent non-macOS demo reproducer (`F04`), 1 outside contributor (`Y11`), security contact (`C06`), Mac/Windows/phone signing identities & developer accounts (`P08`/`X04`), original 1,167 ownership corpus if retained (`R02`), and owner decision on [`bench/v010/moonshot/OWNER-DECISION-DOSSIER.md`](../../../../../bench/v010/moonshot/OWNER-DECISION-DOSSIER.md) (`Z06`).
4. **Money (`OWNER-LIST.md`):** external cryptography audit (`D05`), paid 2-provider agent trials (`T09`), rented multi-GPU training/cluster hosts (`M03`/`M04`).

## Earlier failures and outstanding risks

- **`slime-lower::g01_std_56_gpu_sweep` runtime:** SIGTERM'd after ~7 min at 81.7% CPU inside `slime_gpu::race_check::RaceChecker::{check_stmts,eval_expr}` exponential mutual recursion during the full 33-crate sweep on `965616a1` (tracked for memoization/pruning before automated CI enables it).
- **Pre-`Q10` full 33-crate workspace sweep (`965616a1`, macOS ARM64, `SLIME_ENFORCE_TIMING=0 cargo test --locked --workspace --no-fail-fast`, `4,048s`):** `1,174` suites — **`5,049` passed / `40` failed / `23` ignored** (`33` failing suites incl. `g01_std_56_gpu_sweep` SIGTERM), alongside `clippy --workspace --all-targets -- -D warnings` `0w/0e`, `slime-wasm` `rc=0`, `check_contracts` `710` fns / `4151/8000`, `ecosystem_audit` `66/66` (`81/81` post-Wave-4H), and `verify_y11.py` OK. Honest root-cause grouping of the `40` failures (pre-existing on `965616a1`, reinforcing `HOLD`):
  - **1,500-line split-layout guards drifted over ceiling (4):** `slime-check::{h08_module_layout,h08_review_split_guard}` (`src/calls/methods.rs` = 1,508 lines), `slime-llvm::h10_split_layout`, `slime-lower::h09_split_guard` (`crates/slime-mir/src/bounds/analyze.rs` = 1,510 lines).
  - **Code/contract regressions needing triage (11):** `slime-interop` Kotlin callback rejections (`p07_ecosystems_e2e`, `p07_kotlin_callback_returns`, `p07_review_maple_adversarial`); `slime-lower` `b03` `OptVerifyFailure { pass: CopyRemoval }` (2), `g01_check_gpu_source` inactive `when` false positive (1), `g02` `final_outputs` mismatch (1), `l04` `E0315` (1); `slime-pkg` `l01` `E0315`/`E_CONTRACT_MISMATCH` (3).
  - **Environment / prebuilt binary / headless desktop tests (24+):** `slime-forks::w03_review_spruce_adversarial` (`SLIME_GPU_METAL` unset, 2), `slime-gpu::m01_review_spruce_gpu_adversarial` (`slime_gpu_metal` absent, 1), `slime-interop::t13_live_c_libs` (`target/release/slime`), `slime-migrate::z01_differential_parity` (`SLIME_BIN`, 2), `slime-cli` integration suites (`explain_codegen_e2e`, `forall_prop_e2e`, `g10_explain_perf` [2], `m02_grad_syntax`, `p03_replay`, `plan_dependencies`, `r09_task_admission`, `reproducible_locks`, `ticket13_context_builtins`, `v007_merge3_path` [2], `v007_server_surface` [2], `w01_review_birch_adversarial`, `y01_onboarding`), 2 headless desktop `cap_providers` panics, and `cli::tests::command_declarations_are_complete_unique_and_consistent` (missing golden JSON). Note `bench/v010/q09/tests` failed `errors=2` on `965616a1` (pre-Wave-4 run after target-dir cleanup), and failed `2/11` (`81 != 66`) on `c0506c6e` before PR `#599` synced it to `11/11` at `5e616e42`.
- **`stage_bootstrap.sh` with absolute `Z03_WORK`:** when `Z03_WORK` is an absolute path under `SLIME_GRANT_FS_ROOT`, `stage_bootstrap.sh` exits `1` writing the intermediate C file (default relative `Z03_WORK` passes cleanly).
- **`Z03` correctness gaps (Waves 4A/4A-2):** `comptime for`, const-generic values, and module-qualified calls pass `check` only (not lowered on backends); C backend omits bounds checks and truncates `to_<int>` conversions where VM/Rust trap; `slimec` lacks `E_BORROW_ESCAPE`, accepts unknown primitive methods / `ComptimeField` fields, and `split_use_leaf` can miss `E0406` on nested paths.
- **Earlier baseline limits preserved:** `C05` Windows proof budget `9,226 ms > 9,000 ms`, `R18` paired Hello `1.30 -> 1.34 ms`, `M02` LP02 median `3.044x > 3x`, `C01` two Windows TSan cases & whole-runtime line goal (`FULL_RUNTIME_RATCHET_LINES = 46_397`), `Q09` internal workspace crate `slime-test-allocator` lacks `license` field, `Q09` `package-kit.sh --run-kit` and production Ed25519 key open, and `Y12` Blood `0.0.19` vs `register.json` `0.0.22` version skew.
- **No release authorized:** `Q10` records **`HOLD`**. Merging to `main`, tagging, publishing, or releasing requires separate explicit authorization from the project owner after closing or waiving the open checks above.
