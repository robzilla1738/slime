# Slime 0.1.0 handoff · December 31, 2026

**Paused at the owner's request. No active claims.** See the [coordinator prompt](PROMPT.md) and [start page](START-HERE.md). Start with the [feature tracker](FEATURES.md), [qualification backlog](QUALIFICATION-BACKLOG.md), [briefs](INDEX.md) and [review rules](../../AGENTS.md). The [original roadmap](ROADMAP.md) and [scorecard](SCORECARD.md) still apply.

## Where to resume

Use [development](https://github.com/robzilla1738/slime/tree/v0.1.0/development) for the combined source, including the original 167 proposals at `5893eab7` and all seven subsequent reviewed merges through `722391af`. The [ledger](https://github.com/robzilla1738/slime/tree/v0.1.0/ledger) is authoritative. At `a937b1fb` it lists 90 accepted, 44 provisional, six in review, 37 unclaimed and zero active or held. Three of the 37 have checkpoints below. The six are reviewed on development only. None has new ledger acceptance. The combined source has **no release sign-off**.

Do not start another stabilization candidate or replay the 167 merges. Use focused tests while finishing features in parallel. Repair correctness, memory safety, data loss and architecture issues before work that depends on them. Audit provisional functionality separately. Keep hardware, cleanup and performance gaps on the backlog. Run full CI and performance qualification on major integration milestones and at final stabilization. Preserve every original gate. No release, tag, publication, main-branch changes or history rewriting.

From a clean checkout, fetch the order branches before using an existing checkpoint. A local worktree under an ignored directory is sufficient. Avoid creating sibling clones.

```fish
git fetch origin
git switch v0.1.0/development
git pull --ff-only
python3 -B docs/v0.1.0/swarm.py status
python3 -B docs/v0.1.0/feature_progress.py --check
git log --first-parent --oneline -9
```

### Local startup check

The workspace version still reads `0.0.10` while 0.1.0 is in development. On the arm64 macOS handoff checkout at `6d841b4b`, the locked offline build succeeded, all three introductory tests passed and the example ran successfully. Use the configured Rust and LLVM toolchain and a populated dependency cache for the offline build.

```fish
env CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo build --locked --offline -p slime-cli
target/debug/slime --version
target/debug/slime test examples/01_hello_math.slime
target/debug/slime run examples/01_hello_math.slime
```

### Resume these three in parallel

Claim each under a new worker's fixed identity using the existing order branch. Check the existing tip before editing. The original authors released the claims. Do not overwrite their checkpoints.

| Order | Branch and proof | Remaining implementation |
| --- | --- | --- |
| G08 | [e4be547d](https://github.com/robzilla1738/slime/blob/e4be547d/docs/v0.1.0/evidence/orders/G08/README.md) · `v0.1.0/work/G08-choose-the-cheapest-correct-execution-pl` | Synthetic placement and once-only dispatch passed. Wire real backends, memory, adaptation and replay. Measure resident Metal, held-out matrix and CPU. |
| Q07 | [e0ff2450](https://github.com/robzilla1738/slime/blob/e0ff2450/docs/v0.1.0/traceability/README.md) · `v0.1.0/work/Q07-reconcile-every-inherited-promise` | 2,015 inherited records. Bind evidence to a candidate and complete validation and tests. |
| Y03 | [070a28a9](https://github.com/robzilla1738/slime/blob/070a28a9/docs/v0.1.0/evidence/orders/Y03/README.md) · `v0.1.0/work/Y03-give-application-authors-a-shared-ui-cor` | Slime reducer, browser inventory, native Apple hosts and simulator launch. Finish reusable widgets, rich text, complete state replay, Android, seven apps and assistive checks. |

The six orders in review still reserve paths. At ledger `a937b1fb`, the default batch is empty because G08 overlaps G09 on compute benchmarks, Q07 overlaps P03 on upgrade benchmarks, and Y03 overlaps P09 under runtime. Releasing an order clears its specific write list. The narrower lists below were checked together against that ledger in memory and cover the checkpoint diffs under the normal submission rules.

**Only run a claim when its worker is ready.** Check the live ledger first and assign one fixed identity per worker. Run just the matching line for each worker. The commands change the shared ledger. If a claim conflicts, check current ownership before editing.

```fish
python3 -B docs/v0.1.0/swarm.py claim G08 --agent resume-g08 --writes crates/slime-mir/src/graph/placement.rs,crates/slime-vm/src/compute_placement.rs,docs/v0.1.0/evidence/orders/G08
python3 -B docs/v0.1.0/swarm.py claim Q07 --agent resume-q07 --writes docs/v0.1.0/traceability,tools/traceability
python3 -B docs/v0.1.0/swarm.py claim Y03 --agent resume-y03 --writes apps/ledger_ui,bench/ui_kit,packages/ui_kit
```

Use one worktree per claimed order. The following example assumes the existing local G08 branch and an ignored `.slime-local/` directory. Change the order and branch together for Q07 or Y03. If a worktree already exists, reuse its path. Check for local edits before pulling. On a fresh clone, track the existing remote work branch. Starting again from integration would omit the checkpoint.

```fish
set order G08
set branch v0.1.0/work/G08-choose-the-cheapest-correct-execution-pl
set workdir .slime-local/worktrees/$order
git worktree list
git check-ignore -q "$workdir" && git worktree add "$workdir" "$branch"
git -C "$workdir" status --short --branch
git -C "$workdir" pull --ff-only origin "$branch"
git -C "$workdir" rev-parse HEAD
```

After finishing, commit all changes and evidence, fetch and merge the latest assigned base into the work branch, check the combined change and push. Use `renew --writes` before expanding scope. Keep private recovery files out of commits and build directories. Never clean the entire working directory to discard compiler output.

### Native correctness issue

A separate correctness investigation is parked at [f25dbe29](https://github.com/robzilla1738/slime/commit/f25dbe29), branch `v0.1.0/fix/p09-borrow64`. The generated direct 64-bit native wrapper for a borrowed string result from multiple inputs reports E_BORROW_ESCAPE. Reproduced with both compiler revisions. The new regression has not been run and no repair is included. Inspect shared and mutable return loan masks and projected arguments. Preserve negative borrow checks. Also confirm M02 public struct gradient handling and D09 codec coverage against the combined source before scheduling more provisional work.

### Reviewed changes awaiting integration

| Order | PR | Development merge | Focused evidence |
| --- | --- | --- | --- |
| P06 | [485](https://github.com/robzilla1738/slime/pull/485) | `8c9922c3` | [Blood migration](https://github.com/robzilla1738/slime/blob/722391af/docs/v0.1.0/evidence/orders/P06/README.md), pinned v0.0.22 oracle |
| P03 | [489](https://github.com/robzilla1738/slime/pull/489) | `6129c3f7` | [Upgrade and restore](https://github.com/robzilla1738/slime/blob/722391af/docs/v0.1.0/evidence/orders/P03/README.md), reviewer `d3f501e1` verified per-record authorization |
| P10 | [487](https://github.com/robzilla1738/slime/pull/487) | `e31bdb24` | [Bootstrap tools](https://github.com/robzilla1738/slime/blob/722391af/docs/v0.1.0/evidence/orders/P10/README.md), reviewer `582ccae4` |
| P09 | [486](https://github.com/robzilla1738/slime/pull/486) | `fa90153a` | [Firmware](https://github.com/robzilla1738/slime/blob/722391af/docs/v0.1.0/evidence/orders/P09/README.md), reviewer `0698cd6f`. Carry the companion fix below with this work. |
| P09 companion | [490](https://github.com/robzilla1738/slime/pull/490) | `c6235cbd` | 32-bit slice descriptors and projected layouts, independent Cortex M4 and FE310 emulation `e17ad316` |
| G09 | [488](https://github.com/robzilla1738/slime/pull/488) | `4d474e6c` | [Recovery](https://github.com/robzilla1738/slime/blob/722391af/docs/v0.1.0/evidence/orders/G09/README.md), dynamic shape and device extent fixes re-reviewed, 12 checks |
| X05 | [491](https://github.com/robzilla1738/slime/pull/491) | `722391af` | [Scene pipeline](https://github.com/robzilla1738/slime/blob/722391af/docs/v0.1.0/evidence/orders/X05/README.md), opposite winding per shell fixed, nine checks, five GPU images, 260 replay ticks |

The official base is still `v0.1.0/integration` at `6788a5b2`. The earlier `next` line is at `c009ebe9`. Pull before review. Builders commit, fetch and merge the newest assigned base before submitting and include fenced evidence commands. Reviewers add only new files inside tests directories and return other changes to the author. At the next combined milestone, check ancestry and preserve the actual merge commits. Only accept after the work has reached the assigned base, using its own merge commit, with honest evidence for open checks or misses and the required independent review. Never count development merges as release qualification.

The [historical stabilization log](STABILIZATION.md) records older decisions and candidate-specific failures. The current working instructions are above. Future updates should refresh the feature and qualification pages together.
