# Slime 0.1.0 qualification backlog

[Feature progress](FEATURES.md) · [Acceptance targets](SCORECARD.md) · [Previous measurements](STABILIZATION.md)

The owner prioritized functionality on December 31, 2026. Keep one [development branch](https://github.com/robzilla1738/slime/tree/v0.1.0/development). Use focused correctness and regression checks before combining changes. Keep unsafe, incorrect or data-losing paths out of dependent work. Schedule full CI and performance qualification at major integration milestones and after all functionality is in place.

## New focused observations

See the [handoff](HANDOFF.md) for the branch and exact review commits. These are development checks and leave the scorecard intact.

| Area | Observed | Remaining |
| --- | --- | --- |
| Y03 | Chrome 159 headless, 16.7 ms median and p95 for both viewport probes. [Proof](https://github.com/robzilla1738/slime/blob/070a28a9/docs/v0.1.0/evidence/orders/Y03/README.md) | Verify 120 fps and one-frame typing on capable displays, high DPI, screen readers, Android and iPhone. |
| P09 and G09 | Firmware emulation and real Metal readback passed, including negative controls | Physical board, radio, Xtensa and real device loss. Track the separate 64-bit borrowed return bug as correctness work. |
| X05 | Five WebGPU references and fixed replay passed | Midrange hardware measurements and the remaining platform matrix. |
| P03, P06, P10 | Upgrade replay, Blood comparison and bootstrap tool checks passed | Complete original corpus, clean bootstrap, cross-platform and performance requirements at the applicable milestone. |

## Current measurements

The [combined revision](https://github.com/robzilla1738/slime/commit/5893eab7adb9c56c078339e11149e63ca2187ce3) preserves 167 proposals. It has no release sign-off. Earlier results below apply only to their linked revisions.

| Area | Evidence | Remaining work |
| --- | --- | --- |
| C05 proof budget | [Linux](https://github.com/robzilla1738/slime/actions/runs/53019690621/job/164169543630) proved the map in 6,894 ms, confirmed all eight mutations and passed 69/69. [Windows](https://github.com/robzilla1738/slime/actions/runs/53019690621/job/164169543923) passed 66/67. | Keep the 9,000 ms limit. Windows timed out at 9,226 ms. Preserve guarded-store soundness and replay checks. |
| R18 time and size | [Last paired run](https://github.com/robzilla1738/slime/actions/runs/53018276564) passed frozen limits and failed the paired Hello check at 1.30 → 1.34 ms. | Trace cold startup. Repeat original protocol at next major milestone, keeping 2% time and 1% size limits. |
| B04 compiler identity | [#484](https://github.com/robzilla1738/slime/pull/484) recorded a 200.26 ms edit. Combined local tests passed 13/13 including Shop comment, body and bug edits in 81.61, 85.05 and 86.94 ms. | Verify the unchanged 200 ms limit under hosted load. |
| R09 scheduling | [#482](https://github.com/robzilla1738/slime/pull/482) and independent ABI cases passed 20/20 locally, with 48 graph invocations in 20.62 s. | Check hosted deadlines and retain full public linkage. |
| W05 simulation | [#479](https://github.com/robzilla1738/slime/pull/479) passed 295 isolated replay tests and 36 combined focused tests. | Verify both original 1,000× targets on hosted Intel. |
| M02 checkpoint cost | [#480](https://github.com/robzilla1738/slime/pull/480) and [#481](https://github.com/robzilla1738/slime/pull/481) retain bounds, trap spans and alias checks. | LP02 median 3.044× remains above 3×. Qualify every loop. Preserve zero-trip and shortage behavior. |
| C01 portability and size | Two native Windows ThreadSanitizer cases and whole-runtime line target remain unresolved. | Keep original coverage and limits. Record owner decision if scope changes. |
| Hardware and people | Physical GPU and device matrices, power loss, real audio, clean installs, external audit, usability and security contact are outstanding where specified. | Attach exact hardware, signed evidence and human decisions to each original brief. Keep public distribution disabled. |
| Maintenance | Previous run history is in the stabilization dashboard. | Reconcile stale provisional notes against source and independent tests. Retire obsolete probes only with permission. |

## Open orders

These groups preserve every provisional order at the start of feature work. Some have outstanding implementation work. [Feature progress](FEATURES.md) tracks that separately. The order briefs, ledger entries and evidence stay authoritative.

| Group | Orders |
| --- | --- |
| Compiler, verification and tooling | B05, C01, C05, D06, D09, L12, R18, T02, T07, Z01 |
| GPU, differentiation and vector execution | E01, E08, G01, G04, G06, G07, G11, M01, M02, V02, V03, V04 |
| Delivery, execution and reliability | C06, D05, P05, P07, P08, R02, R12, R19, S04, S05, S06, S07, W01 |
| Applications and authoring | X02, X03, X04, X07, X10, Y01, Y02, Y05, Y08 |

## Reproduce focused checks

The following commands reproduce the two local results recorded on the combined revision with the documented native toolchain.

```sh
git rev-parse HEAD
cargo test --locked --offline -p slime-cli --test c16_review_image_cursor --test b04_image_prefixes --test b04_compile_identity --test b04_test_cache --test b04_review_cache_adversarial --no-fail-fast -- --nocapture
cargo test --locked --offline -p slime-llvm -p slime-cli --test c16_review_indirect_tasks --test r09_private_runtime --test r09_task_graphs --test r09_task_admission --no-fail-fast -- --nocapture
```
