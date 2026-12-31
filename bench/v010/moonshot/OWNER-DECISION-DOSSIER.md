# Z06 Project Owner Decision Dossier — Scorecard Moonshot Column

- **Base integration commit:** `c0dd7eca48c5c3cf84fe0f8c5941c8eca104c70b`
- **Ledger commit:** `63c82086fe9074c8e7f25e9458069dcbdf719b1c`
- **Host:** `Darwin 27.3.0 arm64 (single-host macOS ARM64)`
- **Toolchain:** `rustc 1.100.1 (20ddd0171 2026-11-25)` · `Python 3.15.3`
- **`overall_moonshot_column_passed`:** `false` (strictly honest — zero rows falsely marked `met`)
- **`owner_decision_approved`:** `false` (awaiting project owner decision)

## Rollup

- Total Scorecard rows: **45** (`A01`–`A45`)
- `met`: **0** · `partial`: **35** · `not_met`: **1** · `blocked_external`: **9**
- Rows with >=3 distinct linked roadmap agents: **38 / 45**
- Rows with 3 dedicated post-Required moonshot code-change iterations: **0 / 45**

## Per-Row Status & Owner Decision Needed

| ID | Metric | Status | Acc/Prov | Distinct Agents | Commit | Best Result | Limit / Decision |
| --- | --- | --- | --- | ---: | --- | --- | --- |
| A01 | Correctness | `partial` | 94/80 | 5 | `785c2ca6` | 174/177 orders accepted (94 accepted, 80 provisional with open checks); zero skipped tests on core PRs; automated minimized-regression intake not yet active for all defects. | Complete remaining Q09/Q10 gates and owner sign-off on open external checks. |
| A02 | Ownership | `partial` | 42/14 | 5 | `6129c3f7` | Ownership suites green on core repairs; 100k edit-model and zero-exception library-writer moonshot proof not yet run end-to-end. | Run 3 dedicated moonshot trials on streaming parser, arena, and graph editor. |
| A03 | Language conformance | `partial` | 45/30 | 5 | `785c2ca6` | Q02 conformance matrix verified on macOS ARM64; 1M rotating distinct-case cross-host shrinking campaign unrun. | Approve multi-host 1M rotating conformance campaign or defer to v0.2.0. |
| A04 | Everyday use | `partial` | 36/9 | 5 | `4f53d7fa` | Everyday use suites and repair controls verified; 40/40 independent unseen owner-approved tasks remain open. | Provision owner-approved unseen everyday task set. |
| A05 | Task progress | `partial` | 24/17 | 5 | `5ac80c96` | Multi-worker task progress verified on single host; simultaneous CPU+device bounded-queue latency moonshot unrun. | Run simultaneous CPU+device deadline benchmark on reference hosts. |
| A06 | High fan-out | `partial` | 19/8 | 5 | `68a4dfa6` | High fan-out validated on single host; <=2 KiB RSS/task, 1M suspended tasks, and 100k live sockets on provisioned hosts unrun. | Provision dedicated host for 1M-task / 100k-socket trial or accept current floor. |
| A07 | Durable service W5 | `partial` | 12/24 | 5 | `785c2ca6` | W5 durable SQLite service parity implemented; >=1.5x matched Rust goodput with recording enabled unreached. | Run quiet-host paired W5 trials with recording enabled across 1 and 4 cores. |
| A08 | Shop and storage | `partial` | 24/18 | 5 | `5ac80c96` | Shop/storage functional and size proofs landed; <=200 KiB stripped gzip executable and <=8 MiB RSS moonshot unreached. | Authorize dedicated binary-size/RSS sprint or defer <=200 KiB target. |
| A09 | Recording and replay | `partial` | 12/18 | 5 | `5ac80c96` | Recording/replay functional checks green; >=97% throughput retention and <=250 ms verdict p95 moonshot not yet certified. | Measure >=97% retention under quiet-host load and certify verdict p95. |
| A10 | Resident Dispatch | `partial` | 7/18 | 5 | `785c2ca6` | Resident Dispatch verified on Apple M5 Max Metal 4; p99 <=8.33 ms and >=25% calibrated joules reduction unverified. | Provide reference GPUs and privileged energy telemetry. |
| A11 | Placement | `partial` | 5/12 | 5 | `3c68820d` | G08 placement model landed; upper 95% auto/best-fixed ratio <=1.03 on quiet held-out bursts uncertified. | Approve quiet-host multi-GPU calibration sweep. |
| A12 | Dispatch Live | `partial` | 5/11 | 5 | `3c68820d` | F03 live 1,048,579-point run verified on M5 Max Metal 4 (rgb_exact=1, intermediate_rb=0, final_rb=64); matched native kernels vs @gpu emission remain open. | Provide reference graphics chips and complete @gpu codegen emission. |
| A13 | Interactive applications | `partial` | 19/22 | 5 | `5ac80c96` | X06 Orbit (19,174 B gz, p95=3.40 ms <=4 ms) & mini.html (2,134 B gz) and Fluid soak passed Chrome; Notes <=16.67 ms across 3 browsers unrun. | Run interactive 3-browser + hardware IME/a11y verification. |
| A14 | Real-time audio | `partial` | 16/22 | 5 | `5ac80c96` | Real-time audio engine verified offline/headless; <25% callback period p99.99 across native plugin/standalone/browser hosts open. | Provide physical audio interface and real-time host matrix. |
| A15 | Small artifacts | `partial` | 16/23 | 5 | `5ac80c96` | Compact Wasm fixtures verified (e.g., X09 gpu.wasm 782 B raw / 446 B gz, orbit.wasm 739 B raw / 431 B gz); >=50% total deployment win on 2 apps open. | Run matched deployment-byte comparison against peers. |
| A16 | Installation and growth | `partial` | 28/20 | 5 | `3c68820d` | Install & size checks landed; both kits <10 MB and CPU-only service <=16 MiB RSS full dependency-tree moonshot open. | Complete clean-room dual-host kit size audit. |
| A17 | Compiler feedback | `partial` | 43/17 | 5 | `785c2ca6` | Compiler feedback benchmarks landed; 5/5/30/100/30 ms F100 budgets on 1M lines with measured fanout unreached. | Fund dedicated incremental-compiler scaling sprints toward 1M-line budgets. |
| A18 | Edit through result | `partial` | 13/20 | 5 | `785c2ca6` | Edit-through-result improved; <=500 ms W7 / <=50 ms Studio / <=30 s CI and <=0.50 peer ratio on both hosts open. | Complete dual-host W7/Studio/CI timing campaign. |
| A19 | Rust and Blood | `partial` | 20/35 | 5 | `785c2ca6` | Y12 verified 3-way parity on macOS ARM64 (slime 33,744 B vs rust 454,272 B vs blood 169,002 B); slime/rust compile_ms 1.2456x slower; blood 0.0.19 != 0.0.22 pin. | Complete dual-host 30-block 7-family trials and align Blood 0.0.22 pin. |
| A20 | Agent effectiveness | `blocked_external` | 7/10 | 5 | `785c2ca6` | T09 study protocol & 70-task repair corpus prepared (approved=false, $0 spent); 60x2x5x2 paid provider trial unrun. | Approve paid agent-trial budget or waive moonshot. |
| A21 | Portability and adoption | `partial` | 11/26 | 5 | `785c2ca6` | Multi-platform CI and macOS ARM64 runs landed; two independent external teams keeping migrated components through upgrades unrun. | Recruit independent external maintainers and provision physical device fleet. |
| A22 | Recovery | `blocked_external` | 19/26 | 5 | `785c2ca6` | Fault-recovery unit/soak tests landed (e.g., M04 4 SIGKILL recoveries, 60/60 zero-repeat effects); combined 7,200 s load+upgrade+device-loss+restart endurance unrun. | Schedule dedicated 7,200 s combined endurance run. |
| A23 | First-use success | `blocked_external` | 10/21 | 5 | `785c2ca6` | First-use templates and offline rebuild checks prepared; 20-participant human study unrun. | Approve and staff 20-participant first-use study. |
| A24 | Application breadth | `partial` | 10/29 | 5 | `cc443ea6` | Nine journeys have reference evidence (Y12 checks 12 journey paths); second-team local-registry publications & reuse cases open. | Assign independent second team for registry publications. |
| A25 | Reason to switch | `not_met` | 9/22 | 5 | `785c2ca6` | Y12 reports adoption_gate_passed=false (blood_passed=false, rust_passed=false, 9 owned losses); >=20% wins on runtime + workflow across 3 products unreached. | Keep open until quiet dual-host 3-product studies and external teams complete. |
| A26 | Maintenance and trust | `blocked_external` | 16/29 | 5 | `785c2ca6` | Tooling for upgrade-diff/rollback verified live in Y12 (fd57ffc5... exact rollback); independent-team incident/upgrade/rollback across all apps unrun. | Schedule independent-team maintenance audit. |
| A27 | Edit to answer | `partial` | 5/1 | 5 | `785c2ca6` | Incremental edit-to-answer checks landed; <10 ms at 1M lines p99 external wall-clock unverified. | Run quiet 1M-line edit-to-answer p99 benchmark. |
| A28 | Cold check | `partial` | 2/0 | 2 | `26d6af03` | Cold check optimizations landed; 1 s cold check for 1M lines on 4 cores unverified. | Run 1M-line 4-core cold-check benchmark. |
| A29 | Edit to running | `partial` | 2/1 | 3 | `785c2ca6` | Live edit-to-running landed on smaller fixtures; <50 ms at 1M lines with 100k clean-diff edits unverified. | Fund 1M-line live-patch verification campaign. |
| A30 | Always on recording | `partial` | 1/1 | 2 | `c5cbf6dd` | Always-on recording infrastructure landed; >=99% speed retention on all recordable-effect benchmarks unverified. | Run quiet-host >=99% recording-overhead benchmark. |
| A31 | Tasks at rest | `blocked_external` | 0/1 | 1 | `1201c701` | Task runtime landed; 10M waiting tasks at <=512 B each and <100 ns switch unrun. | Provision host for 10M-task / <=512 B stretch trial or defer. |
| A32 | Same answer everywhere | `blocked_external` | 1/7 | 5 | `874cd870` | Exact mode verified on VM/JIT/native/Wasm and Apple M5 Max Metal; six distinct GPU makers at <1.1x fast mode unrun. | Provision GPUs from six vendors (NVIDIA/AMD/Intel/Apple/Qualcomm/ARM). |
| A33 | Kernels against Rust | `partial` | 5/4 | 5 | `65edbf62` | Kernel benchmark harnesses landed; 1.25x geometric-mean lead over Rust across 60 overflow-checked kernels unreached. | Run 60-kernel Rust-vs-Slime suite on both hosts and authorize opt sprints. |
| A34 | Ownership proof | `partial` | 4/2 | 5 | `56b13829` | Ownership proof/model checks landed; proved checker shipping directly with 10M accepted + 10M planted errors unrun. | Approve mechanized checker-extraction roadmap. |
| A35 | Slime's own exam | `blocked_external` | 2/1 | 3 | `152510da` | Exam suite prepared; 200/200 fresh-agent docs-only score unrun. | Approve fresh-agent exam evaluation budget. |
| A36 | Multicore replay | `blocked_external` | 3/2 | 5 | `24c0755c` | Multicore replay determinism tested on smaller scale; 100,000 runs on 64 cores at >=98% speed unrun. | Provision 64-core host for 100k-run replay proof. |
| A37 | Ten thousand futures | `partial` | 2/2 | 4 | `71ad5b0b` | Forked-world parity tests landed; 100,000 GPU copies >=100x faster than serial CPU unrun. | Provision mid-range reference GPU for 100k-copy benchmark. |
| A38 | Smallest programs | `partial` | 2/2 | 4 | `8a1a7627` | Smallest program checks landed; <=12 KiB native Linux and <=150 B web moonshot unreached. | Approve linker/Wasm micro-size optimization rounds. |
| A39 | Package depth | `partial` | 0/1 | 1 | `8d710e02` | Package ecosystem expanded (58 stdlib/workspace packages); 1,000 packages with consumer tests unrun. | Track 300/1,000 package growth in post-v0.1.0 ecosystem milestone. |
| A40 | No hidden slow paths | `partial` | 3/1 | 4 | `65edbf62` | Collection complexity tests landed; sorting 5M numbers faster than Rust (stable & unstable) unverified. | Run quiet-host 5M-element sort comparison on both hosts. |
| A41 | Slime in Slime | `partial` | 1/2 | 2 | `93ea0f34` | Z04 + PR #544 proved 3-stage self-hosting fixed point (stage2==stage3==stage4) and C-seed DDC; retiring the Rust compiler remains open. | Decide Rust-compiler retirement timeline after v0.1.0 stabilization. |
| A42 | Real code moves over | `partial` | 2/5 | 5 | `cd7b8fdb` | Z05 live strangler-fig migration verified on bench/v007/rust_order; Z01 Wave 5 merged; 20 open repositories unrun. | Select and fund 20-repo migration cohort or keep 1-service bar. |
| A43 | Bugs found fast | `partial` | 2/1 | 3 | `56b13829` | Fault-finding/bisect harnesses landed; planted-fault discovery within 10 changes across fleet unrun. | Run controlled planted-fault latency drill. |
| A44 | Cause from the recording | `blocked_external` | 0/1 | 1 | `785c2ca6` | Replay/debug tools landed; 50 planted production faults diagnosed by docs-only agents in <10 s each unrun. | Approve 50-fault agent diagnosis drill. |
| A45 | Reviewers catch faults | `partial` | 1/0 | 1 | `9a39fd13` | Adversarial blind-test review caught real bugs across swarm PRs (e.g., F03, M04, Y06, Y12, Z01 W5, PR #544); 200-change planted-fault recall benchmark unrun. | Run controlled 200-change seeded-fault review experiment. |

## Decision Options for Each Open Row

1. **Keep open and fund:** approve the hardware, paid trial budget, human study, or quiet-host sprint listed above.
2. **Defer stretch column to v0.2.0:** ship v0.1.0 on the verified Required floor while keeping the exact Moonshot text unchanged.
3. **Commission 3 dedicated moonshot sprints:** assign three distinct agents with isolated predictions, code changes, and measurements per row.
