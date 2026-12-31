# Slime v0.1.0 stabilization history

**Feature implementation resumed on December 31, 2026.** Follow [feature progress](FEATURES.md) and the [qualification backlog](QUALIFICATION-BACKLOG.md). Use one [development branch](https://github.com/robzilla1738/slime/tree/v0.1.0/development). The snapshot below records the previous stabilization phase.

## Historical snapshot through Candidate 16

> **Hard merge freeze active on `v0.1.0/integration` at Candidate #6 `6788a5b27a52cc5809d277e7c8baacfcb5461771`.**
> Candidate #6 fast-forwarded `ed61c669 -> 6788a5b2` with **10 `--no-ff` merges (`#303–#312`) — zero conflicts, zero glue needed, zero C lines changed** (**`126` total stabilization PRs** across Cand #2 `26` + Cand #3 `46` + Cand #4 `27` + Cand #5 `17` + Cand #6 `10`!). Do **not** merge to `v0.1.0/integration`, push to `v0.1.0/integration`, or cancel any Candidate #6 run until the coordinator lifts the freeze.
>
> **Owner Decision (`2026-12-30T18:24:19-06:00`):** Closing previously missed or provisionally accepted targets is authorized **ONLY** once their **ORIGINAL requirements** are demonstrably met, independently verified, and supported by reproducible evidence. Zero waiving, weakening, redefining, or lowering of any target is permitted.

**Snapshot metadata**

| Field | Value |
| --- | --- |
| Frozen candidate SHA (`origin/v0.1.0/integration`) | `6788a5b27a52cc5809d277e7c8baacfcb5461771` (**Candidate #6**: 10 PRs `#303–#312`, 0 glue, atop Cand #5 `ed61c669`) |
| Ledger tip (`origin/v0.1.0/ledger`) | `25ee7605f7ac` (unchanged pending a green revision and evidence review) |
| Dashboard branch | `v0.1.0/stabilization-dashboard` (draft [PR #190](https://github.com/robzilla1738/slime/pull/190); worktree `slime-v100-stab-dash`; **not merged during freeze**) |
| Audit timestamp | `2026-12-31T18:37Z` (`2026-12-31T12:37-06:00`) |
| Candidate #6 verified invariants | `CORE=4,151 / 8,000`, `FULL=46,397 / 46,397`, `703` bound exports (`gen_slime_binding` fresh), `unlisted_tests: []`, `REVIEWED_WORKFLOW=4d5aaefb53e0f5487010955ba8d97449ee578b3ac0e97286514c70dc0235e919`, `PROFRAW_LEAKS=0`, workspace `clippy --all-targets -- -D warnings` **0w/0e**, `spec_facts.py --check` **OK**, `amalgamate` **10 fresh**, `gen_trusted_wrappers` fresh, `check-snapshots` **PASS**, `conformance --validate-only` **0 error(s)**, `test_verdicts` **8/8**, `docs_codeblocks` **99/99**, `validate_editor` **PASS**, `node --test` **44/44**, `test_audit` **8/8**, `h09_split_guard` **3/3**, `h10_split_layout` **1/1**, **`p05_*` `91/91` (18 suites, `RUSTUP_AUTO_INSTALL=0`)** |
| Safety / compute policy | Zero `boat.dev` calls (ban active), zero ungranted Mac Cargo builds, zero edits to `tools/ci_perf_baseline.json`, zero `SLIME_PERF_OVERRIDE`, zero `strip = "symbols"` / sidecars |

---

## 1. Honest Progress Counts (Provisional ≠ Finished)

All 44 provisional orders remain open pending evidence against their original requirements, independent review and green checks on the combined revision.

| Category | Count | Share of 177 | Notes |
| --- | ---: | ---: | --- |
| **Fully Accepted** (no open checks / no missed target) | **90** | 50.8% | Accepted strictly per `swarm.py status` |
| **Provisional Open — `MISSED TARGET`** | **28** | 15.8% | `B05, C01, C05, D06, D09, G07, L12, M01, M02, P05, P07, P08, R18, S04, S05, S07, T02, T07, V02, V04, W01, X02, X03, X04, X10, Y05, Y08, Z01` |
| **Provisional Open — `EXTERNAL/OTHER`** | **16** | 9.0% | `C06, D05, E01, E08, G01, G04, G06, G11, R02, R12, R19, S06, V03, X07, Y01, Y02` |
| **Provisional Closed** | **0** | 0.0% | P05, D06 and C05 have focused evidence. Candidate 6 failed full CI. Keep all three open through independent verification on a green revision. |
| **In Review / Active** | **0 / 0** | 0.0% | `9` unstarted unlocked (`6` together: `P09 P06 P10 Q07 X05 P03`); held behind stabilization-first pivot |
| **Remaining (unstarted / blocked downstream)** | **43** | 24.3% | `177 - 90 - 44 = 43` |
| **Total Roadmap Orders** | **177** | 100.0% | Verified against `docs/v0.1.0/plan.json` and `docs/v0.1.0/swarm.py status` |

---

## 2. Candidate 6 results and verification branches

Integration remains frozen at `6788a5b2`. [Candidate 7](https://github.com/robzilla1738/slime/tree/v0.1.0/candidate/7-check) at [505e61a0](https://github.com/robzilla1738/slime/commit/505e61a07aa4ad8b0563323b126a8a2ae8771973) combines 37 proposed changes for testing. No provisional orders have closed.

| Candidate 6 run | Final result |
| --- | --- |
| [Full CI](https://github.com/robzilla1738/slime/actions/runs/52966968345) | Failed. Linux timed out after workspace failures. Windows, Apple Silicon and Intel Mac workspace tests failed. The Linux kit measured 14,136,708 bytes and the Apple Silicon kit measured 11,789,446 bytes. Both exceeded 10,000,000 bytes. |
| [Linux performance](https://github.com/robzilla1738/slime/actions/runs/52966968203) | Failed the frozen comparison. The paired comparison passed. Both must pass. |
| [Linux qualification](https://github.com/robzilla1738/slime/actions/runs/52966967053) | Primary job passed. Control shard 6 received a different processor and qualification failed. [PR #332](https://github.com/robzilla1738/slime/pull/332) retries allocation before sampling and keeps the full measurement requirements. |
| [Plan verification](https://github.com/robzilla1738/slime/actions/runs/52966968233) | Passed. All 177 orders, 45 gates and 28 inherited tickets remain in the plan. |

### Verification checkpoints

- At `2884ef5e`, strict workspace Clippy passed. A focused rerun passed 76 tests in 19 binaries, including checks for archive recovery, Win64 slice layout, duplicate wakeups and replicated state.
- At `931cf8e0`, 52 CI self-tests passed but the runtime exceeded its ceiling by 42 lines. At `505e61a0`, strict workspace Clippy, the plan check, spec facts and full runtime contracts passed locally. The runtime now measures **4,151 core and 46,387 total lines** against ceilings of 8,000 and 46,397. All 705 functions, 11 services and 10 generated amalgamations passed.
- [Candidate 7 CI](https://github.com/robzilla1738/slime/actions/runs/52983421106) is running. Cross-target compilation, desktop packaging, clean Windows installation and removal, rustdoc and Windows Clippy passed. Linux failed the kit and conformance steps.
- [Candidate 8](https://github.com/robzilla1738/slime/tree/v0.1.0/candidate/8-combined) at `8cecbca3` combines 51 proposed changes. [Linux performance](https://github.com/robzilla1738/slime/actions/runs/52987505981) passed all ten paired comparisons. The sole frozen miss was Shop check time, 23.775 ms against 21.01 ms (+13.2%, limit +2%). The compiler measured 38,341,376 bytes.
- Contract validation, the plan and generated spec facts passed at this revision. The runtime measures 4,151 core and **46,386 total C lines**. Five Metal tests passed on physical Apple Silicon. The hosted virtual GPU lacks required features, so the hosted hardware check remains open.
- [Conformance](https://github.com/robzilla1738/slime/pull/366) now requires eight previously refused array and slice sorting cells to execute successfully. All 30 conformance unit tests and 20 focused cells passed locally. The full hosted conformance step passed on Candidate 10.
- [S07](https://github.com/robzilla1738/slime/pull/368) replaces #315 without increasing the C ceiling. Linux x86-64 under emulation passed 22 sanitizer checks during development. The final atomic PID change passed the fork and nested reduction controls under ASan and UBSan. macOS LeakSanitizer still hangs in a standalone fork control. No alarm was extended.
- [S04](https://github.com/robzilla1738/slime/pull/345) supersedes #314. [V04](https://github.com/robzilla1738/slime/pull/353) supersedes #316. The first editor replay failed at edit 93,430. [PR #386](https://github.com/robzilla1738/slime/pull/386) now uses lexer tokens for malformed calls and fixes CR-only comment boundaries. All 50 focused checks passed at `c78e2f3a`. [Both full replays](https://github.com/robzilla1738/slime/pull/397) passed all 100,000 edits. The original 2,630-file tree took 380.41 seconds. The combined 2,631-file tree took 356.16 seconds. Independent review confirmed all three tree IDs, edit 93,430 and log hashes.
- The [hosted Mac build](https://github.com/robzilla1738/slime/actions/runs/52984972704/job/164053130847) at `c8148e5e` passed with a 9,180,908-byte SDK and a 14,074,759-byte toolchain. The [hosted Linux build](https://github.com/robzilla1738/slime/actions/runs/52988203107/job/164063888305) at `de05bb6e` passed the SDK checks at 9,591,872 bytes. Its separate 16,012,198-byte standard toolchain exceeded 15 MiB by 283,558 bytes. [PR #389](https://github.com/robzilla1738/slime/pull/389) changes the Linux gzip encoder. An independent check confirmed the extracted tar is unchanged.
- [M02 evidence](https://github.com/robzilla1738/slime/pull/377) covers 50 programs across VM, JIT and native O3. All 50 agree with the numerical reference. The number over the 3× step limit fell from 45 to 33. The five-run VM median for the 100-step projectile remains above budget at 3.11×.
- [Build tracking](https://github.com/robzilla1738/slime/pull/369) at `461a7c2e` preserves source watches and isolates standalone outputs. The stale incremental compiler reproducer at `980ab276` now passes.
- The Candidate 9 rehearsal at `2fb0cfb8` passed 15 suites covering build inputs, bridge scheduling, numerical behavior and tape storage. [PR #378](https://github.com/robzilla1738/slime/pull/378) also passed an independent Linux test for repeated interrupts and simultaneous timer and file descriptor readiness. The test failed at `6788a5b2`.

- [Candidate 9](https://github.com/robzilla1738/slime/commit/1e5fb730cfd88acf96289f1d13180010ce933bad) combines 64 proposed changes. All 45 focused tests in 20 suites, 53 CI self-tests, strict workspace Clippy, generated spec facts, the [plan](https://github.com/robzilla1738/slime/actions/runs/52990782401) and 705 runtime contracts passed. The runtime has 4,151 core and 46,352 total C lines. All five Metal tests passed on a physical M5 Max. [Full CI](https://github.com/robzilla1738/slime/actions/runs/52990782436) remains open. The hosted Linux development kit, strict lint, conformance and Wasm tests passed. [Performance](https://github.com/robzilla1738/slime/actions/runs/52990782268) failed despite passing all frozen limits. Shop checked in 20.68 ms. Hello built in 110.165 ms against a paired 107.26 ms (+2.7% against the 2% cap). Sample five took 275.62 ms, above the separate 15% guard.
- [R19 failure ledger](https://github.com/robzilla1738/slime/pull/388) records 146 failed executions across 84 distinct workspace tests on Candidate 6. An independent check matched all host and source rows. Each fix still needs qualification.

- [The standard Linux installer](https://github.com/robzilla1738/slime/pull/389) dropped from 16,012,414 to 15,528,911 bytes with an identical decompressed archive. The isolated compute check, checksum checks, examples, Dispatch and rollback passed. Recheck the combined package on the hosted runner.
- [R18](https://github.com/robzilla1738/slime/pull/395) eliminates per-unit cache setup when a build stays in one unit. All 16 local diagnostic builds produced identical bytes. [B04](https://github.com/robzilla1738/slime/pull/396) checks the package while hashing the complete compiler. Ten combined reuse and planning tests passed at `0650ce9a`. Hosted timing remains required.
- [C05](https://github.com/robzilla1738/slime/pull/398) exposes quantified goals to the solver. The combined proof took 3,696 ms at `54302776`. A new independent control proves the guarded bound at 10 and replays a counterexample at 9. [The integer solver](https://github.com/robzilla1738/slime/pull/392) now shares a proof clock across retries. A delayed solver that previously returned a proof after exceeding its budget now returns a timeout.
- The hosted Intel [first shard](https://github.com/robzilla1738/slime/actions/runs/52983421106/job/164047921246) on Candidate 7 reported seven failures. B04, R09 and C05 have targeted repairs. Four G06 tests require subgroup operations absent from the Apple Paravirtual device. The physical Mac result is separate. Keep the full hardware checks required.

- [Candidate 10](https://github.com/robzilla1738/slime/commit/64e8f34b7e6faf6ec5c0c06581b2a7fdfec4dad1) combines 84 proposals. Strict workspace Clippy, spec facts, 705 runtime contracts, 53 CI self-tests and the [hosted plan](https://github.com/robzilla1738/slime/actions/runs/52995166079) passed. The workflow hash matches the reviewed digest. [Full CI](https://github.com/robzilla1738/slime/actions/runs/52995336146) is running.
- [R09](https://github.com/robzilla1738/slime/pull/399) compiles generated IR alongside the task runtime. The unmodified 48-case sweep passed locally. On emulated x86-64 Linux, a cold build took 4.725 seconds compared with 8.157 previously, with byte-identical ELF output. Building two jobs simultaneously on the same two emulated CPUs still exceeded five seconds.

- [Candidate 10 performance](https://github.com/robzilla1738/slime/actions/runs/52995161633) passed all ten pairs, the paired aggregate and the ownership checks. Frozen check times failed for Dispatch at 18.29 ms against 15.34 ms and Shop at 26.125 ms against 21.01 ms. [Both workloads and the preceding Hello failure](https://github.com/robzilla1738/slime/pull/410) remain visible for comparison.
- [Candidate 7 Windows](https://github.com/robzilla1738/slime/actions/runs/52983421106/job/164047921363) has 11 assertion failures, down from 53. Eight repeated and three were new. Two more Cranelift suites aborted during large-frame tests. [The Intel application build](https://github.com/robzilla1738/slime/actions/runs/52983421106/job/164047921306) hit an obsolete compiler invocation count. [PR #405](https://github.com/robzilla1738/slime/pull/405) covers both scheduling modes and preserves the invalid-input control.
- During Candidate 11 preparation, `8baf0d8c` contained 96 distinct proposals. At `3afb223e` the strict workspace lint, plan, spec facts, 705 runtime contracts and 53 CI self-tests passed. The standard Linux installer weighed 15,730,225 bytes at `0650ce9a`, 1,585 above its 15 MiB limit. The separate development kit passed on hosted Linux.
- [P05](https://github.com/robzilla1738/slime/pull/406) now cleans up Rust worker thread state. All 88 Mac bridge tests ran successfully, including Serde, Clap and Futures. The [hosted nightly results](https://github.com/robzilla1738/slime/pull/408) each cover 73 tests. [M02](https://github.com/robzilla1738/slime/pull/411) has 50 of 50 numerical matches and 42 of 50 within the 3× step limit. Three warm VM projectile medians exceed 3×.
- [Physical Metal evidence](https://github.com/robzilla1738/slime/pull/409) for `64e8f34b` reproduced byte-for-byte in an independent checkout on the M5 Max. Five live tests passed, with 15 matching shader and reflection hashes. This leaves hosted virtual GPU coverage open.
- [R13](https://github.com/robzilla1738/slime/pull/404) shares embedded source indexes between diagnostic maps. At `1a6c1461` all 71 focused checks and the full debug replay of 100,000 edits across 2,631 files passed in separate invocations. With the same seed and 2,631 files, the unmodified control at `d2b880be` passed in 3,098.98 s. The patched run took 517.79 s. This is one comparison on a shared M5 Max. Both log hashes are on the PR.

- The [Candidate 10 Linux job](https://github.com/robzilla1738/slime/actions/runs/52995336146/job/164087968188) passed the complete offline development kit and conformance steps. The full job then timed out at 120 minutes. The log recorded two C05 map proof timeouts and one G03 failure. The [Windows ledger](https://github.com/robzilla1738/slime/pull/461) records nine failed tests and two process aborts on this revision.
- At `563b8fb2` all 37 focused tests passed in 13 suites. These include [JIT preflight and Windows page probes](https://github.com/robzilla1738/slime/pull/417), [target-specific native headers](https://github.com/robzilla1738/slime/pull/415), [launcher selection](https://github.com/robzilla1738/slime/pull/414), [parser storage](https://github.com/robzilla1738/slime/pull/413) and [checkpoint lookup](https://github.com/robzilla1738/slime/pull/416). Native Windows remains required.
- At `ae10a880` the verification branch included 105 proposals. The plan, spec facts, runtime contracts, strict workspace Clippy, five Metal evidence tests, three PDB controls and all 13 debugger tests passed. **52 of 53** CI self-tests passed. The Windows test still required the old source expression and #415 was returned. The two C01 tests also need a supported ThreadSanitizer target. LLVM 23.1.8 rejects that flag on MSVC even for an empty program.
- [Reordering ELF text sections](https://github.com/robzilla1738/slime/pull/418) reduced the Candidate 10 Linux standard installer from 15,730,225 to 14,906,254 bytes. Independent replay preserved 28 global definitions, 202 dynamic symbols, three shared library dependencies and both app check results. The compact SDK measured 9,686,528 bytes. [Cold restore and relocation](https://github.com/robzilla1738/slime/pull/420) kept all 28 locks byte-identical.

- At `f700da68` the updated host-selection tests passed all 53 CI self-tests. The [checkpoint evidence](https://github.com/robzilla1738/slime/pull/422) records 43 of 50 passing step budgets. Three warm VM projectile medians remain above 3×.
- [Candidate 7 Linux](https://github.com/robzilla1738/slime/actions/runs/52983421106/job/164047921263) timed out with 4,339 passes, six failures and 24 ignored cases. B04, L11, V03, half precision and two C05 cases have later proposed fixes. The debug edit replay took 3,099.04 seconds. The release replay reached 53,222 edits. [Intel shard 2](https://github.com/robzilla1738/slime/actions/runs/52983421106/job/164047920988) timed out with 2,105 passes, six failures and nine ignored cases. B04, R09, S07, C05 and builtin context missed deadlines. S05 reported the delayed-response failure. Keep both jobs red pending new full runs.

- [Candidate 11](https://github.com/robzilla1738/slime/commit/8f0476a7015e894fef905fe89edb8263892976a0) contains 109 distinct proposals. The [hosted plan](https://github.com/robzilla1738/slime/actions/runs/53002660939) passed. The [Linux comparison](https://github.com/robzilla1738/slime/actions/runs/53002657418) passed all ten pairs and ownership runs (median ratio 4.370703, maximum 4.434096). The frozen comparison failed for Dispatch at 18.255 ms (+19.0%) and Shop at 25.740 ms (+22.5%). The original 2% guard remains in force. Local checks passed strict workspace Clippy, spec facts, 705 runtime contracts, 53 CI self-tests, five report tests, three PDB controls, 13 debugger cases and 16 tests across 11 further suites. The 50-program gradient comparison passed but a new post-loop overwrite case needs a separate correction.
- The physical M5 Max ran all five live Metal tests on Candidate 11. The device, runtime, test source and all 15 shader and layout digests agree with the Candidate 10 report. Only the commit differs. Candidate 11 report SHA-256 is `efa87c45a15a9a8a0c0d8f35b1047a4daa05184d2009d7dd545a4ebff88b929a`. Hosted Apple Paravirtual hardware, discrete GPUs and the other backends remain separate checks.
- [Startup isolation](https://github.com/robzilla1738/slime/pull/425) and [S07 native probes](https://github.com/robzilla1738/slime/pull/426) are follow-ups. A concurrent build reproduced the CLI timeout. Both CLI cases passed isolated. S07 kept its five-second bound, compiled the same module once and ran three fresh processes. Independent failure controls caught late compilation, a slow last child, bad output, process failures and a wrong result.

- The extracted Apple Silicon SDK for `8f0476a7` was 9,051,320 bytes. The archive and symbol sidecars, all ten offline examples, Dispatch, upgrade and rollback, seven showcase app budgets and 22 web-reuse checks passed. The kit still identifies itself as 0.0.10. These are internal verification builds.
- [Candidate 12](https://github.com/robzilla1738/slime/commit/9d9f13c78c0343b0dd1c409eeffdc1e24f88958f) combines 117 proposed repairs. The [hosted plan](https://github.com/robzilla1738/slime/actions/runs/53004492689) passed. [Full CI](https://github.com/robzilla1738/slime/actions/runs/53004485246) remains open. [Linux performance](https://github.com/robzilla1738/slime/actions/runs/53004488812) passed both the paired and frozen comparisons. Local checks passed all 29 tests in 15 suites, 54 tooling tests, five evidence collector tests, three PDB controls, all 705 runtime contracts, strict workspace Clippy and generated spec facts.
- The [Candidate 12 measurements](https://github.com/robzilla1738/slime/pull/442) include ten successful ownership runs (median 4.4264105×, peak 4.522922×). Dispatch checked in 12.965 ms and Shop in 18.265 ms. The audit reproduced Shop cache growth to 113,208 bytes. The candidate used 56,927 bytes. The host changed from an EPYC 7763 to a 9V74 between Candidates 11 and 12. Compare paired timings within each host.
- [Post-loop replay](https://github.com/robzilla1738/slime/pull/428) now restores a value modified after loop exit and charges it to the byte budget. [AST parsing](https://github.com/robzilla1738/slime/pull/431) preserved recovered nodes, diagnostics and spans for 2,630 files in both editions. [VM image scanning](https://github.com/robzilla1738/slime/pull/432) kept static bytes valid across cache reuse. Hosted timings remain decisive.
- [Candidate 7 failure reconciliation](https://github.com/robzilla1738/slime/pull/452) matched 40 failed executions and two Windows process crashes in all five workspace logs, including ten failures on Apple Silicon. The [Metal probe](https://github.com/robzilla1738/slime/pull/435) was added after Candidate 12. It distinguishes actual driver support from the reported Apple family. Hosted hardware replay remains open.

- [Candidate 13](https://github.com/robzilla1738/slime/commit/a076a1efc54cbc8beffeb595359ca6f4b95d16f1) combines 127 proposals. The [hosted plan](https://github.com/robzilla1738/slime/actions/runs/53007171074) passed. [Full CI](https://github.com/robzilla1738/slime/actions/runs/53007164314) is pending. [Linux performance](https://github.com/robzilla1738/slime/actions/runs/53007167812) passed the paired comparison but failed the frozen check limit on Xeon Platinum 8370C. Dispatch took 16.225 ms (+5.8%) and Shop took 22.81 ms (+8.6%). The ownership ratio peaked at 4.474645×. Local checks passed all 88 tests in 20 suites, 54 tooling tests, three PDB controls, five collector tests, strict workspace Clippy, the plan, generated spec facts and 705 runtime contracts.
- Five live Metal tests passed at `a076a1ef` on an M5 Max (report SHA-256 `4699a252009bbe6e3df8303686620bfabd4cf43a888ab5951f4e3a818a5b4ac1`). This result covers physical Metal only. The [liveness change](https://github.com/robzilla1738/slime/pull/441) preserved the old solver's answers on 128 diamonds and an extended temporary. The [pinned checkpoint](https://github.com/robzilla1738/slime/pull/440) covers proven trip counts inside two replay windows. M02 still needs its full cost proof.

- The [Candidate 9 Windows run](https://github.com/robzilla1738/slime/actions/runs/52990782436/job/164072578837) timed out after 2,632 passes, seven failed tests and two crashes. The 100,000-edit replay passed in 3,501.94 s. [Linux](https://github.com/robzilla1738/slime/actions/runs/52990782436/job/164072578786) timed out with 4,392 passes and three failed tests. These jobs predate [shared source indexing](https://github.com/robzilla1738/slime/pull/404). The [Windows trap fix](https://github.com/robzilla1738/slime/pull/453) still needs hosted confirmation.
- [R13 recovery](https://github.com/robzilla1738/slime/pull/445) fixes the diagnostic count mismatch at edit 68,325 on Candidate 13. The same seed and complete 2,632-file corpus passed all 100,000 edits in 125.68 s on the local release build at `e8083a1c`. Both the debug build and hosted replay remain required.

- [Candidate 14](https://github.com/robzilla1738/slime/commit/cb9873aea6c90ad4df6caf8625637e6858e5e5f0) combines 138 proposals. The [hosted plan](https://github.com/robzilla1738/slime/actions/runs/53010909559) passed. [Full CI](https://github.com/robzilla1738/slime/actions/runs/53010901050) is pending. [Linux performance](https://github.com/robzilla1738/slime/actions/runs/53010905431) passed all ten pairs and the frozen comparisons. [R18](https://github.com/robzilla1738/slime/pull/463) records Dispatch at 11.37 ms and Shop at 15.72 ms on Xeon Platinum 6975P-C. Candidate 13's miss on a different host remains in the record.
- Local verification passed 55 Rust tests in 25 suites, 55 Node tests, 34 Python tooling tests, three PDB tests, five collector tests, strict workspace Clippy, the plan, generated spec facts and all 705 runtime contracts. Five live Metal tests passed on the M5 Max (report SHA-256 `965ce8434e3afa74235420a32d2e77a26ae4e664f99cb372c0911e55d1a48fa0`). Independent COFF disassembly confirmed both archive orders with the default handler and with the strong host handler. Native Windows proof is still required.
- [Watcher replacement](https://github.com/robzilla1738/slime/pull/451) and [task composition scheduling](https://github.com/robzilla1738/slime/pull/446) need hosted replay. [B04 tiered allocations](https://github.com/robzilla1738/slime/pull/450) and [VM writes](https://github.com/robzilla1738/slime/pull/455) are outside this candidate pending stronger performance proof.

- The Candidate 14 debug replay passed 100,000 edits over 2,632 files in 693.92 seconds at seed `0x123456789abcdef0`. All 19 editor identity checks passed. The captured log SHA-256 is `ac0f2312774427bd256a6e49345b6d9aa4575a82073e8eeffc6ea46e22c75c47`.
- [Candidate 12 Windows](https://github.com/robzilla1738/slime/actions/runs/53004485246/job/164118616579) reported 16 failures. The two Cranelift binaries that aborted on Candidate 10 finished, but nine spawned-task cases reported out-of-memory traps. [JIT fiber reservation](https://github.com/robzilla1738/slime/pull/466) targets those nine cases. The seven other failures were the two C01 ThreadSanitizer builds, COFF archive linking, R13 edits, the M02 native clock, S07 shutdown and C05 map proof time.
- [Isolated Windows replay](https://github.com/robzilla1738/slime/actions/runs/53012798380/job/164146558718) passed seven tests on `d9e6de27`. The pool joined exactly once at both optimization levels. All 50 M02 programs agreed across VM, JIT and optimized native execution. The diagnostic workflow lives only on the probe branch.
- [C05](https://github.com/robzilla1738/slime/pull/462) passed 29 local checks at the intermediate merge `f7c8a3d1` with the locked Z3 4.15.4. The original map proof took 5,591 ms under its 9,000 ms deadline. All eight map mutations timed out, so none supplied a concrete counterexample. [G03](https://github.com/robzilla1738/slime/pull/465) preserves detected feature masks in the CPU test. Linux reproduced an illegal instruction under an artificial CPU mismatch. The original hosted failure did not record its signal.

- [Candidate 15](https://github.com/robzilla1738/slime/commit/594c262b7530b1763660686bc8f3f5c54bb787d4) combines 149 proposals. The [hosted plan](https://github.com/robzilla1738/slime/actions/runs/53015383683) passed. [Linux performance](https://github.com/robzilla1738/slime/actions/runs/53015380925) passed all ten pairs, the paired aggregate and the frozen comparison. Median check times were 11.24 ms for Dispatch and 15.17 ms for Shop. The median ownership ratio was 4.400486×. The next full run uses Candidate 16.
- Local checks passed 34 focused Rust tests plus 31 stack and scheduling tests, 55 Node tests, 34 Python tools tests, three PDB tests, five collector tests, 705 runtime contracts, strict workspace Clippy, generated spec facts, the unchanged plan and five live Metal checks. The Metal report SHA-256 is `10168ceeeecb2b2e38c469f9bae99840d59107c55cd32fd7104b97ea3fcbfac8`. The independent CPU control found YMM instructions under the native mask, ZMM with the model alone and XMM under the SSE-only mask.
- [Windows trace](https://github.com/robzilla1738/slime/actions/runs/53013920135/job/164150257121) showed a 262,144-byte task stack with the entire range reserved for safety. A 1,152-byte frame was rejected. [With the task reservation fix](https://github.com/robzilla1738/slime/actions/runs/53014321953/job/164151612368), 85 tests passed in 16 suites at `52a8e0f9`, including the nine failed children, both new stack boundary cases and the COFF final link. The unchanged map solver missed its 9,000 ms deadline in the first run and proved the target in 6,561 ms in the second. All eight faulty versions timed out. The probe is separate from full CI.
- [Candidate 10 Intel Mac shard 2](https://github.com/robzilla1738/slime/actions/runs/52995336146/job/164087968569) ran out of time during R13. Earlier failures covered the C05 map proof, S07 native select timing, four Metal capability checks and S04 timed waiters. [S04](https://github.com/robzilla1738/slime/pull/469) is being reviewed separately. Its original 8× limit remains in effect.

- [Linux Candidate 13](https://github.com/robzilla1738/slime/actions/runs/53007164314/job/164127645391) reported the R13 replay mismatch, two H08 file-length checks, two missing sanitizer manifest entries and six unresolved dependency errors during the independent Cargo audit. The missing showcase size file occurred downstream of the audit. [The workspace fix](https://github.com/robzilla1738/slime/pull/470) passed all eight audit checks locally without changing the set of 29 Cargo members.

- [Candidate 16](https://github.com/robzilla1738/slime/commit/0763d3a7e727025e797417bca10c59d09bbbd63a) combines 161 distinct proposals. [Full CI](https://github.com/robzilla1738/slime/actions/runs/53018273611) and [performance](https://github.com/robzilla1738/slime/actions/runs/53018276564) are pending. [Plan verification](https://github.com/robzilla1738/slime/actions/runs/53018279887) passed.
- Local Candidate 16 checks passed 67 verifier tests, 23 other focused Rust tests, 55 Node tests, 34 Python tooling tests, three PDB controls, five Metal collector tests, all five live Metal tests, 705 runtime contracts and strict workspace Clippy. The Metal report SHA-256 is `5bf018104fb953612f7acf4637b22e563aa1fcdc03e7f89bc3cd3e069b3c2d3c`. Spec generation now reflects all 29 explicitly listed workspace members. [H08](https://github.com/robzilla1738/slime/pull/471) brings both checker files under 1,500 lines.
- [C05 process reuse](https://github.com/robzilla1738/slime/pull/473) was returned twice during review. The candidate checks complete model-free solver replies and process status. The [witness search](https://github.com/robzilla1738/slime/pull/474) checks solver candidates against the executable contract. The valid map proved in 4,863 ms. All eight mutations produced replay-confirmed postcondition failures. [The evaluator fix](https://github.com/robzilla1738/slime/pull/477) distinguishes step exhaustion from a real trap. Hosted timing is outstanding.
- [The focused Linux job](https://github.com/robzilla1738/slime/actions/runs/53016343280/job/164158355423) passed eight provider audits and all six sanitizer executions on both newly listed C cases. [Host details](https://github.com/robzilla1738/slime/pull/475) retain the prior failing Windows trace. Native Windows ThreadSanitizer remains unresolved. No C01 requirement has been waived.
- [Intel Mac shard 1 on Candidate 10](https://github.com/robzilla1738/slime/actions/runs/52995336146/job/164087968566) reported a map timeout, a 389.87 ms Shop run, a one-slot native graph timeout and two simulator misses. W05 measured 596.2× on the two-hour soak and 835.4× across 150 seeds. Both still require at least 1,000×.

- Promotion requires green checks on the combined revision, performance and size evidence, and individual independent acceptance. Keep the 10,000,000-byte kit limit and the existing runtime ceiling.

### Reproduce the local checks

Start at the revision named above with LLVM 23 first on PATH and the locked dependencies available.

```sh
git diff --check 6788a5b2 HEAD
python3 -B docs/v0.1.0/swarm.py verify --against 6788a5b2
python3 -B tools/spec_facts.py --check
node --test --test-reporter=tap tools/tests/*.test.mjs
cargo clippy --locked --offline --keep-going --workspace --all-targets -- -D warnings
cargo test --locked --offline --no-fail-fast \
  -p slime-cli --test c7_review_archive_member --test c7_review_clap_init --test c7_audit_format_braces --test c7_coff_repro --test c7_vendor_cache_review --test c7_wasm_reuse_paths \
  -p slime-tasks --test c7_review_parked_bursts --test s04_scale_and_fairness \
  -p slime-llvm --test c7_win_slice_review --test win64_slice_roundtrip --test codegen_opt --test differential \
  -p slime-db --test c7_review_stack --test diagnostic_scopes \
  -p slime-check --test expression_stack \
  -p slime-lower --test c7_lock_cb_siblings \
  -p slime-replay --test c7_review_store_retention --test c7_snapshot_oracle --test w05_world_sim -- --test-threads=1
python3 -B runtime/contracts/check_contracts.py
python3 -B runtime/contracts/run_sanitizers.py --test s04_asymmetric_cache --test s04_review_tasks_adversarial --test test_slime_tasks_fiber_cache --test s04_proof_first
cargo test --locked --offline -p slime-gpu --test g06_metal_execution -- --test-threads=1
cargo test --locked --offline -p slime-cli --test ticket21_http twenty_line_http_server_holds_1000_open_conns_with_slow_client_isolation -- --exact --nocapture
python3 -B -m unittest discover -s conformance -p 'test_*.py'
cargo build --locked --offline -p slime-cli --bin slime
python3 -B conformance/verify.py --slime target/debug/slime --report-gates --jobs 2 --row sort_by_key --row builtin.Secret.
```

On Linux x86-64 with Clang 23, run the task runtime checks from the same verification branch.

```sh
python3 -B runtime/contracts/run_sanitizers.py --test slime-rt-tasks/test_slime_tasks --test slime-rt-tasks/tests/s07_worker_lifetime --test slime-rt-tasks/tests/s07_reduce_bench --sanitizers address,undefined
clang -std=c11 -Wall -Wextra -Werror -pedantic -O1 -g -fsanitize=address,undefined -fno-sanitize-recover=all -pthread runtime/slime-rt-tasks/tests/c8_nested_reduce.c runtime/slime-rt-tasks/slime_tasks.c -lm -o target/c8_nested
timeout 25 target/c8_nested
clang -std=c11 -O1 -Wall -Wextra -Werror -fsanitize=address,undefined -fno-sanitize-recover=all -pthread runtime/slime-rt-io/slime_io.c runtime/slime-rt-io/tests/c7_review_epoll.c -Wl,--wrap=epoll_wait,--wrap=clock_gettime -o target/c9_epoll
target/c9_epoll
```

Reproduce the 20 focused suites at `1e5fb730` with LLVM 23 on the path.

```sh
cargo test --offline --locked --no-fail-fast \
  -p slime-cli --test cli_build_inputs \
  -p slime-llvm --test c7_review_nan_branch --test c7_tuple_nan --test r18_bridge_independent --test r18_bridge_schedule \
  -p slime-lower --test c7_m02_budget --test c7_m02_triangular --test m02_fifty_backend_parity --test m02_saved_tape \
  -p slime-mir --test c7_review_m02_tape \
  -p slime-vm --test c7_review_m02_cost --test c7_review_mixed_tape --test c7_review_scalar_bits --test m02_autodiff --test m02_counted_tape \
  -p slime-hir --test c7_review_std_roots --test r18_import_bodies --test std_prune_review_adversarial \
  -p slime-pkg --test r18_std_second_root -- --test-threads=1
```


### Candidate 10 checks

All 66 tests in these 35 suites passed at `faed6d13`, including the complete 50-program derivative comparison.

```sh
cargo test --offline --locked --no-fail-fast \
  -p slime-cli --test cli_build_inputs \
  -p slime-llvm --test c7_review_nan_branch --test c7_tuple_nan --test r18_bridge_independent --test r18_bridge_schedule \
  -p slime-lower --test c7_m02_budget --test c7_m02_triangular --test m02_fifty_backend_parity --test m02_saved_tape \
  -p slime-mir --test c7_review_m02_tape \
  -p slime-vm --test c7_review_m02_cost --test c7_review_mixed_tape --test c7_review_scalar_bits --test m02_autodiff \
  --test m02_counted_tape \
  -p slime-db \
  -p slime-syntax --test c7_recovery_tail --test c7_recovery_fences --test c7_review_boundary_edits --test c7_review_compact_tape \
  --test m02_scalar_storage --test c7_review_extrema_seed --test c7_review_math_seed --test c7_review_scalar_control --test c7_review_scalar_seed \
  --test c7_review_trip_boundaries --test m02_constant_extrema --test m02_scalar_math --test m02_scalar_paths --test m02_short_loop \
  --test c7_review_field_versions --test c7_review_scalar_fields --test m02_scalar_fields --test c7_review_static_series --test m02_static_series \
  -p slime-verify --test c7_review_input_scope -- --test-threads=1
```

At `54302776` the solver passed 14 tests across four suites, including all seven adversarial closure tests. Several deliberately damaged maps timed out under the original budget. No such map was reported as proved.

```sh
cargo test --offline --locked \
  -p slime-verify --test c7_review_input_scope --test c7_review_quantified_path --test c05_closure_rev_adversarial --test c05_verification_suite --no-fail-fast -- --test-threads=1 --nocapture
```

All 10 cache and package tests passed at `0650ce9a`.

```sh
cargo test --locked --offline --no-fail-fast \
  -p slime-cli --test b02_reuse_soundness --test c7_review_units_lazy --test b04_test_cache --test b04_compile_identity \
  --test c7_review_package_planning -- --test-threads=1
```

On a physical M5 Max at `64e8f34b` all five Metal tests and both native task linkage checks passed. Two R09 deadlines expired in the same invocation. The JIT missed the six-second single-permit deadline with three children. The native all-receivers graph missed the deadline with four slots. The unchanged admission binary then passed all 16 tests in 17.97 seconds and the graph sweep passed in 23.81 seconds. All 128 isolated JIT calls returned 42, with a maximum of 130.5 ms. Keep both timing failures open for cross-host verification.

```sh
cargo test --offline --locked --no-fail-fast \
  -p slime-llvm --test c7_review_task_link --test r09_native_task_units \
  -p slime-cli --test r09_task_graphs --test r09_task_admission \
  -p slime-gpu --test g06_metal_execution -- --test-threads=1
```

### Candidate 11 checks

Three serial repeats of the original R09 suites on Candidate 10 passed all 16 tests each time. The first failures above remain part of the record. At `b74e5e33`, all seven checkpoint and worker tests passed.

```sh
cargo test --offline --locked --no-fail-fast -p slime-cli --test r09_task_graphs --test r09_task_admission -- --test-threads=1
export ASAN_SYMBOLIZER_PATH="$(command -v llvm-symbolizer)"
export UBSAN_SYMBOLIZER_PATH="$ASAN_SYMBOLIZER_PATH"
export LSAN_SYMBOLIZER_PATH="$ASAN_SYMBOLIZER_PATH"
export TSAN_OPTIONS="external_symbolizer_path=$ASAN_SYMBOLIZER_PATH"
cargo test --locked --offline --no-fail-fast -p slime-vm -p slime-lower --test c7_review_checkpoint_schedule --test m02_checkpoint_schedule -p slime-interop --test c7_review_worker_tls --test p05_worker_shutdown -- --test-threads=1
cargo test --locked --offline -p slime-db --test r13_repo_attack -- --nocapture --test-threads=1
```

At `563b8fb2` the combined tests included all 50 differentiation programs. At `ae10a880` the final two Python suites checked the evidence collectors and the debugger used a complete PDB record. The final Clang probe reproduces the Windows driver rejection.

```sh
cargo test --offline --locked --no-fail-fast \
  -p slime-syntax --test c7_review_cursor \
  -p slime-llvm --test c7_review_native_tls \
  -p slime-interop --test c7_review_jvm_paths \
  -p slime-mir \
  -p slime-vm --test c7_review_window_boundaries --test c7_review_repeated_references \
  -p slime-lower --test m02_checkpoint_lookup --test m02_fifty_backend_parity \
  -p slime-cranelift --test c03_frame_entry --test c7_review_nested_frames --test c03_review_cranelift_adversarial --test c03_limits_parity --test b04_review_tiered_adversarial -- --test-threads=1
python3 -B -m unittest discover -s docs/v0.1.0/evidence/orders/G06/tests
python3 -B crates/slime-cli/tests/test_t07_codeview_records.py -v
cargo test --locked --offline -p slime-cli --test t07_live_debugger -- --test-threads=1
printf 'int main(void){return 0;}\n' | clang --target=x86_64-pc-windows-msvc -fsanitize=address,undefined -x c -fsyntax-only -
printf 'int main(void){return 0;}\n' | clang --target=x86_64-pc-windows-msvc -fsanitize=thread -x c -fsyntax-only -
```

At `8f0476a7` repeat the strict, plan, contract, spec, debugger and tooling checks above along with these checks.

```sh
cargo test --locked --offline -p slime-hir -p slime-pkg -p slime-mir -p slime-vm -p slime-lower \
  --test c7_review_frame_fields --test c7_review_binding_union --test r18_std_binding \
  --test r18_std_late_package --test c7_review_ownership_flow --test r18_ownership_exits \
  --test m02_fifty_backend_parity --test m02_short_loop --test c7_m02_triangular \
  --test m02_borrow_schedule --test c7_std_diagnostic_sources -- --test-threads=1
python3 -B docs/v0.1.0/evidence/orders/G06/metal_report.py > target/c11-metal-proof.json
shasum -a 256 target/c11-metal-proof.json
gh run view 53002660939
gh run view 53002657418
```

### Candidate 16 reproduction

Use `0763d3a7` with the LLVM, Rust and Metal setup in the earlier checklists. Install the locked solver as shown below for Candidate 15. Run the shared tooling checks from the Candidate 14 section and the following commands.

```sh
python3 -B bench/v008/ci/test_audit.py
python3 -B tools/spec_facts.py --check
python3 -B runtime/contracts/check_contracts.py
python3 -B docs/v0.1.0/swarm.py verify --against 6788a5b2
cargo clippy --locked --offline --keep-going --workspace --all-targets -- -D warnings
cargo test --offline --locked --no-fail-fast -p slime-check --test h08_module_layout --test h08_review_split_guard --test c15_review_linear_patterns --test b04_type_path --test c7_def_path_review -p slime-lower --test m02_scale_replay --test c7_review_packed_seed --test c7_review_recomputed_scale --test m02_fifty_backend_parity -p slime-tasks --test s04_timer_queue --test c7_review_timer_lifecycle --test s04_proof_first -p slime-test-allocator --test reservation --test thread_isolation -- --nocapture --test-threads=1
SLIME_Z3_BIN="$PWD/target/c15-z3/bin/z3" cargo test --locked --offline --no-fail-fast -p slime-verify -- --nocapture --test-threads=1
gh run view 53018273611
gh run view 53018276564
gh run view 53018279887
```

### Candidate 15 reproduction

Use `594c262b` with the Candidate 14 toolchain. Reuse the plan, spec, contract, Clippy, Metal, Python, Node and PDB commands below. For C05 use the locked Z3 release. The local C05 timing above is from `f7c8a3d1`.

```sh
cargo test --locked --offline --no-fail-fast -p slime-check --test b04_type_path --test c7_def_path_review -p slime-llvm --test c14_review_alias_return --test win64_large_sret --test c7_review_msvc_exit --test g03_native_cpu_suite -p slime-lower --test c7_review_shared_callees --test r18_callee_fanout --test m02_fifty_backend_parity --test s07_early_pool_exit --test s07_pool_shutdown --test m02_sqrt_frame -p slime-vm --test c7_review_seeded_sqrt --test c7_pool_object --test trait_generics --test l05_cleanup_and_from -- --test-threads=1
cargo test --locked --offline --no-fail-fast -p slime-lower --test c03_task_stack --test c7_review_nested_task_frames --test s07_deadline_race --test s07_review_chan_stat_adversarial --test s07_select -p slime-cranelift --test c03_frame_entry --test c03_limits_parity --test c03_review_cranelift_adversarial -- --test-threads=1
python3 -B crates/slime-llvm/tests/c15_review_mask.py target/tmp/masked_g03/masked.ll
python3 -m pip install --disable-pip-version --no-deps --only-binary=:all: --require-hashes --target target/c15-z3 -r .github/actions/workspace-tools/z3.lock
SLIME_Z3_BIN="$PWD/target/c15-z3/bin/z3" cargo test --locked --offline --no-fail-fast -p slime-verify --lib --test c05_closure_rev_adversarial --test c05_verification_suite --test c7_review_wrapped_selection -- --nocapture --test-threads=1
gh run view 53014321953 --job 164151612368 --log
```

### Candidate 14 reproduction

Use `cb9873ae` and the toolchain setup below. The live Metal report requires a physical device. Put LLVM 23 and LLD 23 on the executable search path.

```sh
CARGO_BUILD_JOBS=1 cargo test --locked --offline -p slime-db --test editor_identity --test r13_repo_attack -- --nocapture --test-threads=1 >target/c14-final-replay-debug.log 2>&1
shasum -a 256 target/c14-final-replay-debug.log
git diff --check 6788a5b2..HEAD
python3 -B crates/slime-cli/tests/test_t07_codeview_records.py -v
python3 -B -m unittest discover -s docs/v0.1.0/evidence/orders/G06/tests
python3 -B -m unittest discover -s tools/tests -p 'test_*.py'
python3 -B docs/v0.1.0/swarm.py verify --against 6788a5b2
python3 -B tools/spec_facts.py --check
python3 -B runtime/contracts/check_contracts.py
node --test --test-reporter=tap tools/tests/*.test.mjs
cargo clippy --locked --offline --keep-going --workspace --all-targets -- -D warnings
mkdir -p target
python3 -B docs/v0.1.0/evidence/orders/G06/metal_report.py >target/c14-final-metal.json
shasum -a 256 target/c14-final-metal.json
cargo test --locked --offline --no-fail-fast \
  -p slime-check --test c7_review_sig_cache --test r18_signature_sharing \
  -p slime-hir --test r18_binding_ast --test c7_review_std_sources \
  -p slime-pkg --test c7_review_glob_alias \
  -p slime-db --test r13_split_method --test c7_recovery_tail \
  -p slime-syntax --test c7_review_early_eof --test r13_recovery_end --test c7_recovery_fences --test c7_review_boundary_edits --test incremental \
  -p slime-vm --test c7_review_owner_read --test c7_vm_place_read \
  -p slime-lower --test c7_review_active_header --test m02_checkpoint_latch --test m02_fifty_backend_parity --test m02_literal_abs --test c7_review_const_scale \
  -p slime-cli --test c7_review_vnode_replace --test coff_trap_link --test native_handles --test c7_coff_repro \
  -p slime-llvm --test c7_cross_export_abi -- --test-threads=1
python3 -B crates/slime-cli/tests/c7_review_coff_trap.py target/debug/slime
gh run view 53010901050
gh run view 53010905431
gh run view 53010909559
```

### Candidate 13 reproduction

Use `a076a1ef` and the toolchain setup below. The live report requires a physical Metal device.

```sh
git diff --check 6788a5b2..HEAD
python3 -B crates/slime-cli/tests/test_t07_codeview_records.py -v
python3 -B -m unittest discover -s docs/v0.1.0/evidence/orders/G06/tests
python3 -B docs/v0.1.0/swarm.py verify --against 6788a5b2
python3 -B tools/spec_facts.py --check
python3 -B runtime/contracts/check_contracts.py
node --test --test-reporter=tap tools/tests/*.test.mjs
cargo clippy --locked --offline --keep-going --workspace --all-targets -- -D warnings
python3 -B docs/v0.1.0/evidence/orders/G06/metal_report.py >target/c13-final-metal.json
shasum -a 256 target/c13-final-metal.json
cargo test --locked --offline --no-fail-fast \
  -p slime-gpu --test g06_contracts_and_features --test c7_review_probe --test metal_capabilities --test metal_readback \
  -p slime-check --test c7_review_nested_from --test r18_view_names --test r18_linear_types --test c7_review_repeat_linear \
  -p slime-lower --test c7_review_unsigned_windows --test m02_checkpoint_pinned --test c7_review_loop_join \
  --test m02_checkpoint_jumps --test m02_checkpoint_invariant --test m02_checkpoint_compaction \
  --test m02_fifty_backend_parity --test m02_replay_multi_overwrite --test c7_review_two_gains -- --test-threads=1
cargo test --locked --offline -p slime-mir --lib --test c7_review_live_edges --test passes -- --test-threads=1
gh run view 53007164314
gh run view 53007167812
gh run view 53007171074
```

### Candidate 12 reproduction

Run these commands on `9d9f13c7` with the pinned toolchain, LLVM 23, LLD and SDK prerequisites from the setup above. The workflow queries read the dispatched runs.

```sh
cargo test --locked --offline --no-fail-fast -p slime-cli -p slime-lower -p slime-mir -p slime-vm -p slime-syntax \
  --test r18_ast_parse --test c7_review_batch_ast --test c7_review_entry_scalar --test b04_image_metadata \
  --test c7_review_image_rebind --test b04_run_handoff --test b04_reachable_calls --test c7_review_tls_cycle \
  --test c7_review_post_loop_branch --test m02_checkpoint_invariant --test m02_checkpoint_compaction \
  --test c7_review_descending_checkpoint --test m02_fifty_backend_parity --test s07_select \
  --test ticket13_context_builtins -- --test-threads=1
git diff --check 6788a5b2..HEAD
python3 -B crates/slime-cli/tests/test_t07_codeview_records.py -v
python3 -B -m unittest discover -s docs/v0.1.0/evidence/orders/G06/tests
python3 -B docs/v0.1.0/swarm.py verify --against 6788a5b2
python3 -B tools/spec_facts.py --check
python3 -B runtime/contracts/check_contracts.py
node --test --test-reporter=tap tools/tests/*.test.mjs
cargo clippy --locked --offline --keep-going --workspace --all-targets -- -D warnings
gh run view 53002657418
gh run view 53004485246
gh run view 53004488812
gh run view 53004492689
```

The separate Apple Silicon kit check used a clean checkout of `8f0476a7` with prefetched dependencies. Its compressed archive SHA-256 was `2a620b6d7716607f4677ab5bae697fdf1d5a8b479d86530f2e041a3342875200`.

```bash
set -eo pipefail
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=1
mkdir -p target
(
  export CARGO_NET_OFFLINE=true CARGO_TARGET_DIR="$PWD/target/c11-sdk" SLIME_STANDALONE_TARGET_DIR="$PWD/target/standalone"
  bash tools/dist/package-kit.sh 2>target/kit-stderr.log | tee target/kit.log >/dev/null
  python3 -B bench/v06/w8/check-kit.py "$(tail -1 target/kit.log)" >target/kit-verified.json
  (cd dist && shasum -a 256 -c *.sha256 && cd symbols && shasum -a 256 -c *.sha256)
  bash tools/dist/check-examples.sh dist/slime-*.tar.xz >target/examples.log 2>&1
)
mkdir -p target/installed
tar -xJf dist/slime-*.tar.xz -C target/installed
bin=$(echo "$PWD"/target/installed/slime-*/bin/slime)
"$bin" --version
node tools/build_showcase.mjs --compiler "$bin" >target/showcase.log 2>&1
python3 -B bench/v06/selection/web-reuse.py "$bin" >target/web-reuse.log 2>&1
```

### Candidate #5 Final Scorecard (`ed61c669`, Superseded by Cand #6)
- **`Linux` (`163950853860`):** **FIRST-EVER `conformance` `100% SUCCESS` on `v0.1.0/integration` (`4,360` cells + `30/30` Python checks, `#2398`)** AND Step 16 dropped **`74 -> 62 -> 42 -> 28` FAILED (`#2426`; `7` already fixed in Cand #6: `#305` `no_owned_crate_file_exceeds_1500_lines` + `#310` `6` `aggregate_drop` -> heading toward `~21`!)**. Step 12 offline kit failed (`> 10 MB`, owner #3); cancelled post-Step 16 on Cand #6 supersede.
- **`Desktop packaging` (`163950854001`):** **`SUCCESS`** · **`Windows clean-machine` (`163958598258`):** **`SUCCESS`** · **`P05 nightly rustdoc JSON` (`163950853890`):** **`SUCCESS`** · **`Cross-compile` (`163950853944`):** **`SUCCESS`** · **`4/4 CI self-check`s (`linux`, `windows`, `macos-intel`, `macos-arm64`):** **`SUCCESS`** · **`v0.1.0 plan` [52954168381](https://github.com/robzilla1738/slime/actions/runs/52954168381):** **`SUCCESS`**.
- **`WinMSVC` (`163950853456`):** **`186 -> 152 -> 104` (`4,069 passed`, `49 FIXED`, `1` env-only `NEW`, `97.5%` pass rate; `clippy` + `slime-wasm` + `COFF` GREEN; `#2399`)** — `31+` of the `104` (`#306 R2`, `#307–#310`) land in Cand #6!
- **`R18` [52954168395](https://github.com/robzilla1738/slime/actions/runs/52954168395) (`163950852367`):** **`paired []` (0 misses)**, `compiler_bytes = 38,327,152 B (-5.88%)`, `dispatch.check_ms = 15.16 (< 15.34)`, `order_service -3.4% chk / -6.2% rel / 120,704 B cache / 335,280 B`; missed only `frozen shop.check_ms 21.01 -> 24.815 (+18.1%)` on a **`1.22x` slow runner** (`audit shop.check_ms 41.41` vs `33.775` on Cand #4 green `52939973523`).
- **`QL` [52954166438](https://github.com/robzilla1738/slime/actions/runs/52954166438) (`163950853159`, `AMD EPYC 7763`):** **`shop c=16 PASS`** (`PR #292`: `thr [0.9090, 0.9410]`, `p99 [1.0532, 1.0986]`), `c=1` `p99 [1.0520, 1.0927]` / `thr [0.8975, 0.9457]` (`-0.0025` shy), `c=4`/`c=32` close; `w5` `c=1` `1.0681` / `c=4` `1.0914` / `c=32` `1.0299` PASS (`c=16` `1.1212` jitter); **`record_growth passed: true`**; `tls-interop 6/6`; `validate_editor PASS`. Step 14 hit only `snapshot_capacity.c:27` missing `NULL` (fixed in Cand #6 `#311`); `L2867` also logged `Qualification failed in services`.
- **`MI-parent` (`163950853813`):** `perf gate`, `order_policy.wasm` (`734 B`), `slime-wasm`, `docs`, plain `host-check` **14/14** GREEN; 2 failures: `host-check --reuse-link` `'bypass'` (fixed in Cand #6 `#312`) and `apps/dispatch/desktop/build.sh:21` `exit 134` headless Intel Metal VM. `MI-s2` (`163950853995`, `48m`): `2,156 passed, 25 failed` (`14 FIXED`, incl. all `7` `p05 adv_*`). `MI-s1` & `MacARM64` cancelled on supersede; `macOS Intel (merged tests + build result)` finishing.

---

## 3. Candidate #6 Composition (10 Merged PRs `#303–#312` — 0 Conflicts, 0 Glue)

All `10/10` PRs merged `--no-ff` and show **`MERGED`** on GitHub (`0` open reviews, `0` C lines changed). *(Prior waves: Cand #2 `26` PRs, Cand #3 `46` PRs `#213–#258`, Cand #4 `27` PRs `#259–#285`, Cand #5 `17` PRs `#286–#302`.)*

| PR | Head SHA | Review | Track / Summary |
| --- | --- | --- | --- |
| **#303** | `6660bdcd` | `APPROVED` (`#2384`) | `R19`/`spec`: `python3 tools/spec_facts.py --write` (`00-overview.md` `1087->1090`, `cli-and-mcp.md`, `facts.json`: `3,984 works / 376 refused`) |
| **#304** | `8c8bdb5c` | `APPROVED` (`#2387`) | `G04`/`P07`: `ts_emit.rs:46` `/// <reference lib="esnext.disposable" />` in `.d.ts`/`.d.mts` only (fixes `TS2550`) |
| **#305** | `0a6b29b9` | `APPROVED` (`#2391`) | `H09`/`M02`: pure 6-way split of `crates/slime-mir/src/autodiff/reverse.rs` (`4,387L -> <= 1,123L`, `h09_split_guard 3/3`, `0` files `>1,500L` left!) |
| **#306 R2** | `ead228c6` | `APPROVED` (`#2394`) | **`P05`:** all **13** `p05_*` nightly probes check `rustup toolchain list` + `RUSTUP_AUTO_INSTALL=0` (`ci.yml:1774` still fails closed!) |
| **#307** | `35b9f50c` | `APPROVED` (`#2403`) | `D05`/`W01`/`Win`: `5` `WinMSVC` test-harness fixes (`d05_secret_closure` portable `memcmp` + `!cfg!(windows)` ASan, `w01_native_mcr` `-D_CRT_SECURE_NO_WARNINGS`, `llvm_p0_review_struct_array_blind`, `g11_review_host_abi_adversarial`) |
| **#308** | `8a4e6ce2` | `APPROVED` (`#2406`) | **`Win64`/`S05`/`Y02`:** `task_failure.rs:358-370` `worker_return_zero` respects `abi::return_abi`/`return_header` + `sroa_enum_rets` (**`8` `WinMSVC` E2E tests!**) |
| **#309** | `3d894cc3` | `APPROVED` (`#2409`) | `S07`/`Z01`/`Y01`/`Win`: `5` `.exe` suffix lookups (`SystemRoot` under `env_clear()`) + `3` `s07_*` `-D_CRT_SECURE_NO_WARNINGS` & `-I ../win32-compat` |
| **#310** | `a14c9b8a` | `APPROVED` (`#2412`) | **Cross-OS drop soundness:** `borrow/checks.rs:1262-1264` `Statement::Drop` `add_partial_move` (`6` `aggregate_drop` tests; `Branch(false)` `45->54`) + `5` `d03_full_parity` Win `.exe`/ASan guards |
| **#311** | `4b25abb7` | `APPROVED` (`#2416`) | `T02`/`QL`: `bench/v008/cases/snapshot_capacity.c:27` pass `NULL` (`record_scan_t *scan`) — unblocks `QL` Step 14! |
| **#312** | `66b8f76c` | `APPROVED` (`#2420`) | `MacIntel`/`CI`: `tools/native_link.py:42-45` accept `clang version` on `darwin` + `ld` (unblocks `host-check --reuse-link`!) |

*(Cand #6 E2B `cand6-verify` `i38a306f3731ykllipr0e`: `aggregate_drop 12/12`, `d03_full_parity 5/5`, `d05_secret_closure 7/7`, `w01_native_mcr 1/1`, `win64_abi_uwtable 9/9`, `m02_autodiff 9/9`, `m02_ad_alias_and_adj 1/1`, `s07_deadline_race 6/6`, `s07_select 7/7`, `z01_differential_parity 3/3`, `p05_* 91/91` across 18 suites, `h09_split_guard 3/3`, `h10_split_layout 1/1`, `check-snapshots PASS`.)*

---

## 4. Release decisions and constraints

| # | Topic | Evidence | Current handling |
| --- | --- | --- | --- |
| 1 | Compute | The existing restriction on `boat.dev` remains in place. | Use hosted checks, local machines and the approved sandbox option. |
| 2 | **`C01` `< 8,000` whole-runtime C vs `4,151L` core** | Core `runtime/slime-rt-c/` = **`4,151L` (`< 8,000` PASS)**; full counted `runtime/` = **`46,397L`** exact (OS/3P drivers alone ~35k–40kL). | Rule whether `< 8,000` applies strictly to core `slime-rt-c/` or requires rewriting all OS/subsystem drivers in Slime/Rust. |
| 3 | Offline kits | Both hosted SDK archives meet the decimal size limit on the revisions above. The standard Linux toolchain missed the separate 15 MiB limit. | Verify both formats and extraction on one exact revision. |
| 4 | R18 baseline | Candidate 4 passed both gates. Candidate 10 passed paired comparisons and missed frozen Dispatch and Shop. | Retain `8684357a` and the paired reference. Review the recorded source differences separately. |
| 5 | **`M01` `k19–k30` pure-`u32` GPU `< 1.3x` floor** | PR #199 R2 (`5d362dcb`) verified `0` diffs/`0` ULPs on M5 Max Metal 4 (`6B`+`4.29B`+`14.68M`), `-15.8%..-42.9%` on 7/12; `17/30` (`18/30` w/ `k13`) meet `< 1.3x`. | Authorize/supply 6-vendor GPU hardware runs for `ChipProofCertificate` native fast paths, or keep `k19–k30` honestly open as hardware-gated. |
| 6 | **`C06` `0.0.10 -> 0.1.0` version bump, signing key & security contact** | `Cargo.toml:35` stays `0.0.10` while `docs/security/advisories/index.json` marks `affected: "<0.0.11"`; `SECURITY.md:12-15` is `OPEN`; `SLIME_RELEASE_SIGNING_KEY` absent. | Authorize `0.0.10 -> 0.1.0` release bump, designate private security contact + address, and provision `SLIME_RELEASE_SIGNING_KEY`. |
| 7 | Linux control shards | Candidate 6 failed processor identity on shard 6. | Evaluate #332 with the existing 20 runs, 30 pairs and exact CPU identity. A dedicated pool remains an option if matching hosted capacity proves insufficient. |

---

## 5. Complete 44-Provisional-Order Matrix (Post-Candidate #6 `6788a5b2`)

The owner decision of `2026-12-30T18:24:19-06:00` covers these orders. The ledger stays at `25ee7605f7ac` while fixes and verification are in progress.

### 5A. `MISSED TARGET` Orders (28 Open)

| Order | Key Cand #2–#6 PR(s) | Remaining Gaps / Verification Post-Cand #6 (`6788a5b2`) | Bucket |
| --- | --- | --- | --- |
| **B05** | `#168,#227,#273,#309` | `-lm` gated, `hello 4,600 B / 93 B`, `b05 6/6`, Win `.exe` (`#309` `b01`/`b02`). Left: ICF/cold/shared/on-demand opts, PR cause-diff CI job, showcase HTML rebuild, stripped `.text`, first-run manifest, post-#227 `ci_perf.json`, cross-OS. | `ENG/VER/LED/EXT` |
| **C01** | `#191,#207,#211,#212,#220–#238,#261,#295` | `-948L` pure C cut, 42/42 C tests wired (`unlisted_tests: []`), `CORE=4,151`, `FULL=46,397`, `703` exports. Left: whole-runtime `< 8,000` (owner #2), `slime_safe_core.slime` standalone, cross-OS `runtime-contracts`, Win `c01_trusted_fence`/`c01_review_audit_trusted_adversarial` (Clang rejects ThreadSanitizer on the MSVC target). | `ENG/VER/LED/EXT` |
| **C05** | `#217,#242,#271,#392,#398` | Z3 4.8.12 passed 20/20 within 10 seconds. The combined map proof passed in 3,696 ms. The oversized ring witness, CLI and cross-platform results remain open. | `VER/LED/EXT` |
| **D06** | `#179,#186,#223` | Of 420 feature pairs, 413 built and 7 produced expected conflicts. Confirm transitive features, spans and stacked conditions on the combined revision. | `VER/LED` |
| **D09** | `#155,#256` | Pure-Slime PNG/DEFLATE/JPEG decode speedups & paired bench merged. Left: missing codecs (AV1/VP8/ANMF/MP3/Opus/video/OpenType), SVG `<style>/<text>`/gradients, unwired `gpu.slime` 8 kernels, `<= 1.2x`, `1B` fuzz, PNGSuite/Opus/FLAC, Win/Mac. | `ENG/VER/LED/EXT` |
| **G07** | `#188` | Left: "ordinary function calls build a graph", full Slime-emitted multi-stage `g07_native_bench`, write-never `0` transfer metrics, 256B alignment, `synthesize_fused_mir` skips, physical GPU/multi-GPU. | `ENG/VER/LED/EXT` |
| **L12** | `#202,#310` | Cross-OS `Statement::Drop` `add_partial_move` (`#310`: `aggregate_drop 12/12` + `d03_full_parity 5/5`!). Left: `slime fix --edition 0.5` auto-bump `slime.toml`, `{{`+`\` strings, inline `mod`/`@when` `pub fn`, standalone `tests/*.slime`, 77-manifest sweep, `lexer.rs:622-625` `\u{7b}`, `docs/spec/reference/08..11.md`, cross-OS CI. | `ENG/VER/LED` |
| **M01** | `#186,#199` | Left: `k19–k30` pure-`u32` GPU floor (`17/30` / `18/30` `< 1.3x`, owner #5), M5 Max R2 re-check of `5d362dcb`, runtime `GPUM` probe, `MinMax`/`Rounding`, `2^32` 14-transcendental sweeps, 5 non-Apple GPU families. | `ENG/VER/LED/EXT` |
| **M02** | `#219,#274,#293,#305,#317,#370,#371,#373,#374,#377,#390,#393,#394,#407,#411,#412,#416` | Tape accounting now covers saved values and control flow. All 50 parity cases pass. The [checkpoint report](https://github.com/robzilla1738/slime/pull/411) through #407 shows eight programs above 3×. The independently checked [#416 sweep](https://github.com/robzilla1738/slime/pull/422) leaves seven above 3×. Check warm VM medians separately. | `ENG/VER/LED` |
| **P05** | `#195,#200,#206,#225,#278,#306,#406,#408` | Three hosted rustdoc jobs and 88 Mac bridge tests passed. Verify all 13 nightly probes and both Mac architectures before closure. | `VER/LED` |
| **P07** | `#228,#282,#291,#299,#304,#414` | `bind --cpp`, Kotlin JNI hardening (`#291`), Go `cgocheck2` (`#282`), Win clang/DLL/JNI ASan (`#299`), TS `esnext.disposable` (`#304`). Left: vendored C compiler approval, `tinyxml2` zero-copy, Mac Seatbelt + R5b, `go`/`swiftc` on E2B, Windows Kotlin launcher replay after #414, scorecards. | `ENG/VER/LED/EXT` |
| **P08** | `#222,#259,#263,#273,#295,#312,#363,#369,#372,#389` | Both hosted SDK sizes meet the limit on separate builds. Confirm the standard Linux toolchain, bundled sysroots, graph execution, real targets and signing IDs. | `ENG/VER/LED/EXT` |
| **R18** | `#209,#230,#240,#259,#261,#375,#380,#382,#395,#410,#413,#421` | Candidate 9 passes the frozen limits and fails paired Hello build timing. Candidate 10 passes paired comparisons and fails frozen Dispatch (+19.2%) and Shop (+24.3%). Repeat both comparisons after changes. | `ENG/VER/LED` |
| **S04** | `#232,#268,#290,#298` | **Cand #5 `Linux` `conformance` `100% SUCCESS` (`4,360` cells + `30/30` Python checks!)** + freestanding wasm32 heap-frame coroutines + parked Wasm32 `bench/v008` parity! Left: LLVM/Cranelift growable frames, post-C03/C04 1M/`parked_readers`/perf, 100k live sockets multi-host, Win MSVC, scorecards. | `ENG/VER/LED/EXT` |
| **S05** | `#229,#308` | `TlsStream.poll_ready`, `TcpStream.peer_addr`, phased DNS, **Win64 `Sret`/`Coerced` `worker_return_zero` (`#308` — 8 `WinMSVC` E2E tests!)**. Left: HTTP/3+QUIC, bulk slice I/O (`/plaintext 0.88x`, `/json 0.87x`), C05 parser proofs, W05 matrix, `live_https_sites`, cross-OS/Wasm. | `ENG/VER/LED` |
| **S07** | `#210,#213,#216,#276,#289,#309,#368` | The native pool reuses workers. Linux sanitizer coverage and a local 3.79× speedup are preliminary. Verify cancellation wakeups, Wasm task parking and platform coverage. | `ENG/VER/LED` |
| **T02** | `#221,#249,#292,#311` | **Cand #5 `QL` (`#292`): `shop c=16 PASS` (`p99 1.0532–1.0986`), `record_growth passed: true`!** `snapshot_capacity.c:27` `NULL` fixed in Cand #6 (`#311`)! Left: Cand #6 `QL` Step 14 + `shop c=1/4/32` & `w5 c=16`, default-on `--record`, standalone game binary, quiet 30-pair `>= 98%`. | `ENG/VER/LED` |
| **T07** | `#198,#214,#285,#288,#419` | ELF64 `.rela.debug_*` (`t07_100` GREEN on `MacARM64`) + pure-Rust CodeView/PDB reader for WinMSVC `dap --dwarf` (`#288`). Left: confirm WinMSVC `t07_*`, `t07_100` rel final `1.74pp`, editor DAP, `Q08` 50 ms. | `VER/LED` |
| **V02** | `#205,#301` | Relaxed proved memory effects for `sret`/indirect ABI params (`#301`). Left: Mac M5 Max v4 60-kernel rerun, `bounds_hoist` `TrapOrder`, `private_layout`, `retain_filter` `nsw/nuw`, `R18 52966968203`. | `ENG/VER/LED` |
| **V04** | `#254,#275,#283` | `SLMRUN02` `target_triple`, `SLMRUN01` extraction, CGU `pgo.order` + `-Os` C-PGO, `PROFRAW_LEAKS=0`. Left: verify `>= 10%` speedup + `<= 2%` A16 size delta, `shop_workload` replays, `A07`/`A33`, cross-OS. | `ENG/VER/LED` |
| **W01** | `#270,#286,#307` | Native `SLMMCRR1` per-core sync logging + cross-pool/overflow guards (`#286`) + Win `w01_native_mcr` `-D_CRT_SECURE_NO_WARNINGS` (`#307`). Left: cross-OS (`#840`), quiet 64-core machine (`w01_multicore_replay`). | `VER/LED/EXT` |
| **X02** | `#184,#243` | `realpath`, `ScrollView` role + `1024 B` `SET_VALUE`/event buffer (`SLMD v2`). Left: `std/ui.slime` scalar cursor, macOS `offscreen` SDL3, Linux X11/Wayland + Win + LSan exec, physical keyboards/CJK IME/screen readers + 1 ms stream. | `ENG/VER/LED/EXT` |
| **X03** | `#185,#265` | **`Desktop pkg` + `Windows clean-machine` both `SUCCESS` on Cand #4 & Cand #5!** Left: `< 5 MB` Mac app (`7.44 MB` Homebrew dylibs), cold-start, Win `StateId` & NSIS exec, Linux `.AppImage` & `0.1.1` `.deb`, ad-hoc `spctl`, physical desktops. | `ENG/VER/LED/EXT` |
| **X04** | `#193` | Left: Android SDK/Gradle/NDK/emulator, in-tree `slime run --device`, full iOS sim `.app` link, remaining Android JNI bindings, physical iPhone + Android + developer accounts. | `ENG/VER/LED/EXT` |
| **X10** | `#197` | All 4 code defects closed (`93549375`). Left: physical browsers on `web_host/index.html`, macOS/Win C fallback exec, minor `makeImports` (`:656,691,819`) & export (`:838`). | `ENG/VER/LED` |
| **Y05** | `#245` | 20 real compiled profiler programs, GPU tie-break, `relay` verified. Left: quiet-host zero-code-change native `< 1%` (with `T02`), PMU/GPU timestamps (`G10`), live container/cloud host, cross-OS, `A23–A26`. | `ENG/VER/LED` |
| **Y08** | `#192,#269` | Unix-only imports & `pid_alive` gated. Left: Win `child_run_piped` (`NotSupported`) & `argv[0]`, Win/Mac/ARM64 exec, distinct-host replay, `check_contracts` clang check, `A23–A25`/`A01`/`A26`. | `ENG/VER/LED` |
| **Z01** | `#241,#309` | Zero `SLIME-26` `E01xx`, sound inference, sibling cycle breakers, Win `.exe` lookups (`#309` `z01_differential_parity`/`z01_review_adversarial`). Left: Wave 4 `SLIME-26`/`OPEN-100` M-clean & whole-pkg counts, gap to `>= 90%` (`E0211`/`E0208` traits), Mac ARM64 parity rerun. | `ENG/VER/LED` |

### 5B. `EXTERNAL/OTHER` Orders (16 Open — Post-Cand #6 Delta)

| Order | Key Cand #2–#6 PR | Remaining Non-External Gaps / Verification | External Owner-Only Requirement |
| --- | --- | --- | --- |
| **C06** | `#236` | Registry SQLite tx + counts merged. Left: `Cargo.toml:35` `0.0.10` vs `<0.0.11`, inherited C01/D05, Mac R2, paired perf, cross-OS, `A01/A26`. | Private security contact (`SECURITY.md:12-15`) + `SLIME_RELEASE_SIGNING_KEY`. |
| **D05** | `#231,#272,#287,#300,#307` | `expose_secret()` temps (`#287`), heap `Secret<String\|Vec>` volatile-zero (`#300`), AND Win `d05_secret_closure` portable `memcmp` live spy (`#307`)! Left: Linux 1M `x25519`, dudect/Wycheproof, cross-OS. | Funded third-party crypto audit (`std/crypto/AUDIT.md`). |
| **E01** | — | `run_experiment.sh` Metal+WebGPU only, M01 `k19–k30`, quiet thermal rerun, `A32`, reviewer note. | Physical NVIDIA/AMD/Intel/Qualcomm/ARM GPUs. |
| **E08** | — | `harness.m` Metal-only, no resident GPU, 9/30 stencils, `A11` negative result, quiet rerun, `plan.json` wording. | 2nd physical host & discrete/non-Apple GPU. |
| **G01** | `#252,#253` | `@gpu`/`@cpu_gpu` caps/IO/FFI/recursion + 4 storage guards merged. Left: `compile_to_mir` `@gpu`, full 55 `std` sweep, quiet perf, `A10–A14, A19`. | Non-Apple physical GPUs (Metal 4 already ran). |
| **G04** | `#233,#304` | Safari WebDriver, `slime_host.d.mts` parity, `web_compute` 4/4, **`ts_emit.rs:46` `esnext.disposable` (`#304` fixes `TS2550`!)**. Left: FF Nightly headless `null`, optional npm `webgpu`, Safari/FF WebGPU, `maps.wasm`. | Real macOS Safari + iPhone Safari. |
| **G06** | `#194` | Honest D3D12 `PROBE` + PTX `12/14`. Left: Win D3D12 `DISPATCH`/buffer/HLSL, Vulkan `storage_textures` & 16-slot cap, `v007_ops.toml` `Gpu.*`, FF Playwright, `radix_*`, `dxc` SM 6.0, quiet perf, Safari UI. | Discrete Metal, hardware Vulkan, Win D3D12, CUDA `sm_80`. |
| **G11** | `#307` | Win `g11_review_host_abi_adversarial` `.exe`/`-lm` (`#307`; minor `-pthread` watch `:99`). Left: OS RT scheduling unwired, `clap-validator`, Win/ARM64, `l06_*` R2, stale README `44,062`. | Hardware-clocked DAC/ADC 1M-block run. |
| **R02** | — | Dup analysis blocked on originals, Linux corpus run, `README:264` vs `"garnet"`. | Original 1,167 + 16 cases; move `holdout/` out of Git. |
| **R12** | `#234` | Headless clipboard/save parity + dead-PID orphan temp cleanup merged. Left: `PickedFile` name accessor, Linux/Win exec, `tools/ci.sh`. | Physical Mac kbd + 2nd IME + OS pickers + power-loss test. |
| **R19** | `#303,#311,#332,#366` | Candidate 6 passed primary Linux qualification but failed the control group. Candidate 7 failed conformance. Candidate 8 updates eight cells and generated facts. Verify full conformance, homogeneous controls, nine same-revision runs, Windows sanitizers and ledger evidence. | `VER/LED/EXT` |
| **S06** | — | W5 paired perf FAIL vs `rust_order`, `std/http.slime:2508` empty body, Shop serial accept, `live_postgres_*`, `A07/A08/A09/A19/A22`. | Physical switched-PDU DUT, 1,000 power cuts. |
| **V03** | `#239` | `tables.rs` & `v03_simd_matrix.rs` split under 1,500L + README refreshed. Left: `--strict-nan >=80%` miss (`znver5` `19/20`, M5 Max `13/20`), R2 M5 Max NEON, Win/ARM64. | Physical **SVE** & **RVV** silicon (`znver5` AVX-512F ran). |
| **X07** | `#247,#273` | `fx` golden parity, Wasm/f32 zero-array `memset`, `x07_audio_hosts_e2e 2/2`. Left: `SCHED_OTHER` glitches, `slime_audio_synth` size, `clap-validator`, Mac/Win/ARM64, real WebGPU, Win `dlfcn.h` (`x07_*`), wrong ledger commit `9ca44dc8`. | Physical DAC/ADC + real DAW @ 64 samples. |
| **Y01** | `#237,#309` | `examples.mjs`, `reference.md` (`56 std / 253 codes`), guide golden, Win `y01_review_onboarding_adversarial` `.exe`/`SystemRoot` (`#309`). Left: Linux R2 rerun, quiet `check_ms`, fresh-agent walkthrough, uncataloged `explain.rs` codes. | 20 first-time devs (`>=18/20` zero-hint, offline, `390px`). |
| **Y02** | `#201,#308` | `onSubmit()` vs `navigate()` race fixed (`0f7a2ba9`); Mac 3/3 PASS (`7,624 B` gz); **Win64 `y02_web_stack` `sret` fix (`#308`)!** Left: confirm Cand #6 Mac/Win CI. | Physical slow phone + iPhone Safari (`< 10 KB` island). |

---

## 6. Historical failures to check against the verification branches

- Candidate 6 passed primary Linux qualification including services. Control allocation remains open.
- **Remaining `WinMSVC` real failures (post-`#306..#310`):**
  - `0xC00000FD` `STATUS_STACK_OVERFLOW` vs trap `107` (`2`: `c03_limits_parity:352`, `c03_review_llvm_adversarial:426`)
  - `0xC0000005` AV (`2`: `codegen_opt:607`, `tests_b::ticket02_slice_abi_native64_vs_wasm32_and_nested_struct`)
  - POSIX-header C harnesses (`pthread.h`: `c01_trusted_fence`, `c01_review_audit_trusted_adversarial`, `l11_review_rt_adversarial`, `p05_closure2_traits_async`; `dlfcn.h`: `x07_review_audio_adversarial`, `x07_audio_hosts_e2e`; `zlib.h`: `p07_ecosystems_e2e:198`; plus `-lpthread -ldl -lm` + `lib*.a` in `p05_closure3_hit45`, `p05_substantive_45`, `p05_pr200_review_mono_ext`)
  - Singletons (`l07_*` ×3, `v03_*` ×3, `codegen_opt:1053,1432`, `shader_*` ×2, `c01_proof_first:137` CRLF, `native_handles:7` `__chkstk`, `b04_test_cache:213` `226ms` vs `200ms`, etc.).
- **`MacIntel` headless Metal VM:** `apps/dispatch/desktop/build.sh:21` `exit 134` (`+[MTLLoader sliceIDForDevice:...]`).
