# Slime 0.1.0 handoff · December 31, 2026

Active swarm execution on `v0.1.0/integration` (`965616a16f9c`), fast-forwarded onto `v0.1.0/development`. See the [feature tracker](FEATURES.md), [qualification backlog](QUALIFICATION-BACKLOG.md), [briefs](INDEX.md), [start page](START-HERE.md), and [review rules](../../AGENTS.md). The [original roadmap](ROADMAP.md) and [scorecard](SCORECARD.md) still apply.

## Current status

Authoritative ledger [`d9d6ec594691`](https://github.com/robzilla1738/slime/commit/d9d6ec594691b52a2db75d30d795bc09468ca588) (`origin/v0.1.0/ledger`):

- **94 accepted**
- **82 provisional** (`76` marked **Implemented** awaiting perf/scale, hardware/devices, people/money/signing, or cross-OS CI; `6` kept honestly **Missing functionality** for multi-year moonshot or missing-SDK scope in [FEATURES.md](FEATURES.md) and [QUALIFICATION-BACKLOG.md](QUALIFICATION-BACKLOG.md))
- **0 building**, **0 in review**, **0 held**
- **1 unclaimed** (`Q10` — *Decide v0.1.0 on one immutable candidate*, final 177th order!)
- **170 of 177 orders** have confirmed implementations (`94` accepted + `76` implemented provisional; no release sign-off).

## Completed waves & milestones (all merged onto `965616a16f9c`)

- **10 / 10 Wave 1 PRs merged:** `1A` (#565), `1B` (#566), `1C` (#561), `1D` (#559), `1E` (#560), `1F` (#558), `1G` (#564), `1H` (#574), `1I` (#563), `1J` (#562).
- **7 / 7 Wave 2 PRs merged:** `2A` (#570), `2B` (#568), `2C` (#567), `2D` (#572), `2E` (#573), `2F` (#571), `2G` (#576).
- **5 / 5 Wave 3 PRs merged:** `3A` `K03+G07` (#579 `7ce5995f`), `3B` `D09+Y06` (#578 `11059136`), `3C` `X08` (#583 `ac476b8d`), `3D` `Y07` (#580 `a3323f7d`), `3E` `M04` (#581 `17ddb5c3`).
- **Stabilization & rehearsal merges:** `Z06` (#557), tracker refreshes (#569, #577), lockfiles (#575), pre-Q09 `Chan.bounded(1)` deadlock + runtime polish (#582 `7c9ef02d`), `wasm-ld` `--icf=safe` guard (#584 `5bb01b9a`), post-Wave-3E `spec_facts` sync (#585 `fb8341fa`), Linux Vulkan 1.3 Lavapipe + GCC 12 `-Werror=sign-compare` + cross-OS DDC fixed point `851643af...` (#586 `f6637b84`), and **`Q09`** local release rehearsal (#587 `965616a1`).

## Final steps

1. **Final pre-`Q10` workspace verification sweep** (in flight on `965616a16f9c`): full 33-crate `cargo test --workspace`, `slime-wasm`, `clippy --workspace --all-targets -- -D warnings`, `check_contracts.py`, `gen_v007_api_docs.py --check`, `spec_facts.py --check`, `build_offline_help.py --check`, `verify_y11.py`, `check_docs_codeblocks.sh`, `validate_editor.mjs`, `ecosystem_audit.py --strict-trusted`, `bench/v010/q09/tests`, and `swarm.py verify --against cdc18ee3`.
2. **`Q10` (`Decide v0.1.0 on one immutable candidate`):** lock the final candidate SHA, complete independent review/decision hold (`AGENTS FINISHED`), and open ONE draft PR from `v0.1.0/integration` -> `main` (never merge to `main`, tag, publish, or release without the owner).
3. **Remaining honest gaps (6 orders):** `D09`, `Q06`, `X04`, `Z01`, `Z02`, `Z03` (detailed in [QUALIFICATION-BACKLOG.md](QUALIFICATION-BACKLOG.md#section-a--remaining-multi-year--missing-sdk-gaps-6-provisional-orders)).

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
