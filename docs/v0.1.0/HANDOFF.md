# Slime 0.1.0 handoff · December 31, 2026

Active swarm execution on `v0.1.0/integration` (`c49bd662bb50`), fast-forwarded onto `v0.1.0/development`. See the [feature tracker](FEATURES.md), [qualification backlog](QUALIFICATION-BACKLOG.md), [briefs](INDEX.md), [start page](START-HERE.md), and [review rules](../../AGENTS.md). The [original roadmap](ROADMAP.md) and [scorecard](SCORECARD.md) still apply.

## Current status

Authoritative ledger [`59bdbfed339a`](https://github.com/robzilla1738/slime/commit/59bdbfed339a) (`origin/v0.1.0/ledger`):

- **94 accepted**
- **81 provisional** (`71` marked **Implemented** awaiting perf/scale, hardware/devices, people/money/signing, or cross-OS CI; `10` kept honestly **Missing functionality** for real unimplemented software or raised-bar scope in [FEATURES.md](FEATURES.md) and [QUALIFICATION-BACKLOG.md](QUALIFICATION-BACKLOG.md))
- **0 building**, **0 in review**, **0 held**
- **2 unclaimed** (`Q09` release rehearsal, `Q10` final hold — next unlocked after pre-Q09 stabilization!)
- **165 of 177 orders** have confirmed implementations (`94` accepted + `71` implemented provisional; no release sign-off).

## Completed Waves (all merged onto `c49bd662bb50`)

- **10 / 10 Wave 1 PRs merged:** `1A` (#565 `2942671a`), `1B` (#566 `008f06d7`), `1C` (#561 `45b6f6f6`), `1D` (#559 `893c32c7`), `1E` (#560 `c30a8be7`), `1F` (#558 `b4511a93`), `1G` (#564 `e6c9c7f6`), `1H` (#574 `9a01f942`), `1I` (#563 `da1b269d`), `1J` (#562 `e51be7f2`).
- **7 / 7 Wave 2 PRs merged:** `2A` (#570 `e770635f`), `2B` (#568 `e4265d5b`), `2C` (#567 `9c1a5765`), `2D` (#572 `6c3cbb23`), `2E` (#573 `125a3800`), `2F` (#571 `8a888027`), `2G` (#576 `c49bd662`).
- **Companion merges:** `Z06` (#557 `9d753c4b`), Wave 1 tracker refresh (#569 `343c15d3`), lockfile stabilization (#575 `c7b3cfcc`, `ecosystem_audit --strict-trusted` **66/66 PASS**, `121` tests).

## Active / Next steps

1. **Pre-Q09 stabilization & hang-fix PR** (in flight): fix `contracts_v007_sync::chan_v007_wait_progress_and_non_scalar_payloads` hang, audit `07_http_requests_heap.inc` coalesced `101`+WS frame & `slime_net_v1_resolve_host` mutex inside `FULL_RUNTIME_RATCHET_LINES = 46_397`, re-check `packages/stream_parser/slime.lock`, and run full repo-wide fast gates (`clippy --workspace --all-targets -- -D warnings`, `slime-wasm`, `check_contracts.py`, `gen_v007_api_docs.py --check`, `spec_facts.py --check`, `build_offline_help.py --check`, `validate_editor.mjs`, `verify_y11.py`, `ecosystem_audit.py --strict-trusted`).
2. **`Q09` (rehearse complete release locally) -> `Q10` (final hold & `AGENTS FINISHED`):** only after pre-Q09 stabilization merges green.
3. **Remaining honest gaps (10 orders):** `D09`, `K03`, `M04`, `Q06`, `X04`, `X08`, `Y07`, `Z01`, `Z02`, `Z03` (detailed in [QUALIFICATION-BACKLOG.md](QUALIFICATION-BACKLOG.md#section-a--remaining-software--raised-bar-gaps-10-provisional-orders)).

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
