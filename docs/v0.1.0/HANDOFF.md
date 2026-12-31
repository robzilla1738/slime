# Slime 0.1.0 handoff · December 31, 2026

Active swarm execution on `v0.1.0/integration` (`4f53d7fa530b`), fast-forwarded onto `v0.1.0/development`. See the [feature tracker](FEATURES.md), [qualification backlog](QUALIFICATION-BACKLOG.md), [briefs](INDEX.md), [start page](START-HERE.md), and [review rules](../../AGENTS.md). The [original roadmap](ROADMAP.md) and [scorecard](SCORECARD.md) still apply.

## Current status

Authoritative ledger [`51efb92ab54e`](https://github.com/robzilla1738/slime/commit/51efb92ab54e9ecfef27b6a6225148d8f07c2f28) (`origin/v0.1.0/ledger`):

- **94 accepted**
- **67 provisional** (`43` marked **Implemented** awaiting hardware/people/money/signing/cross-OS/perf qualification; `24` kept honestly **Missing functionality** in [FEATURES.md](FEATURES.md) and [QUALIFICATION-BACKLOG.md](QUALIFICATION-BACKLOG.md))
- **4 building** (`F03`, `Q03`, `X06`, `X09`)
- **2 in review** (`M03` PR [#537](https://github.com/robzilla1738/slime/pull/537), `Y06` PR [#538](https://github.com/robzilla1738/slime/pull/538))
- **0 held**, **10 unclaimed**
- **137 of 177 orders** have confirmed implementations (`94` accepted + `43` implemented provisional; no release sign-off).

## Recent milestone merges on `v0.1.0/integration`

All 21 Tier-A/B provisional fix PRs (`B05` #532, `C05` #505, `D05` #496, `D09` #527, `G06` #529, `G07` #516, `L12` #513, `M01` #524, `M02` #503, `P07` #519, `S04` #531, `S05` #528, `S06` #520, `S07` #523, `T07` #518, `V02` #530, `W01` #509, `X02` #517, `X03` #522, `X04` #525, `Y05` #533) plus roadmap orders `G08` (#495), `G10` (#512), `G12` (#535), `K01` (#498), `K02` (#499), `K03` (#506), `P03` (#489), `P06` (#485), `P09` (#486 + #490), `P10` (#487), `Q02` (#514), `Q06` (#511), `Q07` (#493), `T05` (#534), `T09` (#502), `W03` (#508), `X05` (#491), `X08` (#497), `Y03` (#494), `Y07` (#500), `Y09` (#507), `Y10` (#526), `Z02` (#501), `Z03` (#504), `Z04` (#521), `Z05` (#510), and companion fixes `#492` (`borrow64`) and `#515` (`E_BOUND_*`) are merged on `v0.1.0/integration`.

## Active wave

| Work | Branch / PR | Scope |
| --- | --- | --- |
| Y06 review | PR [#538](https://github.com/robzilla1738/slime/pull/538) | `packages/dataframe` (typed columnar frame, pushdown plans, Arrow/Parquet/CSV/NDJSON, streaming, SVG charts, notebook, Python `ctypes`) |
| M03 Round 2 | PR [#537](https://github.com/robzilla1738/slime/pull/537) | `packages/ml` + `packages/model_import` |
| Q03 Round 2 | PR [#536](https://github.com/robzilla1738/slime/pull/536) | `bench/v010/speed_lab` |
| G01 fix | PR [#539](https://github.com/robzilla1738/slime/pull/539) | `check_gpu_for_target` wiring + 57/57 `std` GPU sweep |
| Z01 Wave 5 | PR [#540](https://github.com/robzilla1738/slime/pull/540) | `crates/slime-migrate` (`72.61%`/`67.77%` M-clean) |
| F03 / X06 / X09 | Active roadmap orders | One-source execution, offline browser apps, on-device inference & science |
| Y10+G10 / P08+D06 / Z04+clippy | Active missing-functionality PRs | `slime catalog` + `Gpu.readback`, `slime.graph.json` execution + solver `>12` + `linked_bytes`, `--target c` `E0611` + `slime-stdlib` `FORKS_*` clippy |

## Check commands

```sh
git fetch origin
git switch v0.1.0/development
git pull --ff-only
python3 -B docs/v0.1.0/swarm.py status
python3 -B docs/v0.1.0/feature_progress.py --check
python3 -B runtime/contracts/check_contracts.py
```

## Rules & continuity

- Never merge to `main`, tag, publish, release, force-push, or weaken `plan.json` / `SCORECARD.md` / `FULL_RUNTIME_RATCHET_LINES = 46_397`.
- Keep one isolated worktree and `CARGO_TARGET_DIR` per order under `.slime-local/`; set `CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2`.
- Always update `feature-evidence.json`, `FEATURES.md` (via `feature_progress.py`), `QUALIFICATION-BACKLOG.md`, and `HANDOFF.md` together.
- Historical stabilization notes remain in [STABILIZATION.md](STABILIZATION.md).
