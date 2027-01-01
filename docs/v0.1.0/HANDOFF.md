# Slime v0.1.0 review handoff · January 1, 2027

**HOLD for owner review.** Start with the [review report](evidence/orders/Q10/README.md), [feature tracker](FEATURES.md), [qualification backlog](QUALIFICATION-BACKLOG.md) and [scorecard](SCORECARD.md). The review branch is `v0.1.0/work/Q10-decide-v0-1-0-on-one-immutable-candidate`. Integration and development remain separate from this draft until checks and reviews clear.

## What changed

- The checker tracks the selected platform branch when computing effects. GPU race analysis reuses matching states. Reduction and prefix scan identities now respect the operator and data type.
- The MIR verifier keeps the implicit Console grant for tests across tree shaking. The property replay test checks both parser failures and selects the requested witness by name.
- The package planner combines edition and dependency edits so preview, apply and restore use the same manifest.
- The runtime reports closed-scope deadlocks involving compact channel waiters. Timer and external waits remain eligible to wake up.
- Paired tests cover default recording and explicit opt-out. Nested gradient tests compare against exact derivatives, and cyclic graphs still require errors.

## Implementation and qualification

The [ledger](https://github.com/robzilla1738/slime/commit/9ad5a5901fcc98af33c584079f48318067ae077a) has 94 accepted orders, 82 provisional and Q10 active. The tracker lists **171 of 177 confirmed implementations**. The five outstanding feature areas are codecs (D09), package coverage (Q06), Rust migration (Z01), migration from other languages (Z02) and compiler self-hosting (Z03). Keep all five open. The other 77 provisional orders still need qualification.

The review draft carries focused fixes and independent tests. Do not count the draft or its audit as acceptance. The workspace version remains 0.0.10. No publication, tag or merge to main is authorized.

## Continue after review

1. Keep the coordinator on development. Use the existing Q10 worktree for the review and isolated worktrees for the individual repairs. Check the live ledger before changing anything.
2. Resolve outstanding review findings and check the merged result before landing any repair. Preserve the individual merge histories and new reviewer tests. Confirm source equality with the review report or collect new evidence on the changed source.
3. Use the [backlog](QUALIFICATION-BACKLOG.md) to distinguish missing functionality from platform and performance checks. Leave Q10 open until the roadmap proof is complete. Only an independent reviewer can accept an order.

## Completed waves & milestones (all merged onto `c0506c6e7800`)

- **10 / 10 Wave 1 PRs merged:** `1A` (#565), `1B` (#566), `1C` (#561), `1D` (#559), `1E` (#560), `1F` (#558), `1G` (#564), `1H` (#574), `1I` (#563), `1J` (#562).
- **7 / 7 Wave 2 PRs merged:** `2A` (#570), `2B` (#568), `2C` (#567), `2D` (#572), `2E` (#573), `2F` (#571), `2G` (#576).
- **5 / 5 Wave 3 PRs merged:** `3A` (#579), `3B` (#578), `3C` (#583), `3D` (#580), `3E` (#581).
- **9 / 9 Wave 4 PRs merged:** `4A` `Z03` (#590 `fcd427de`), `4A-2` `Z03` (#597 `c0506c6e`), `4B` `Z01` (#596 `a527e79f`), `4C` `Z02` (#589 `261577a6`), `4D` `M04` (#594 `fae8121a`), `4E` `Y07+G07+G01` (#595 `a625d69c`), `4F` `X04` (#591 `262f50c5`), `4G` `D09` (#593 `6ec73d1f`), `4H` `Q06` (#592 `9b4a15e9`).
- **Stabilization & rehearsal merges:** `Z06` (#557), tracker refreshes (#569, #577, #588), lockfiles (#575), `Chan.bounded(1)` deadlock + runtime polish (#582), `wasm-ld` `--icf=safe` guard (#584), post-Wave-3E `spec_facts` sync (#585), Linux Vulkan 1.3 Lavapipe + GCC 12 `-Werror=sign-compare` + cross-OS DDC fixed point (#586), and **`Q09`** local release rehearsal (#587 `965616a1`).

## Check the review checkout

```sh
git fetch origin
python3 -B docs/v0.1.0/swarm.py status
python3 -B docs/v0.1.0/feature_progress.py --check
python3 -B runtime/contracts/check_contracts.py
```

## Rules & continuity

- Never merge to `main`, tag, publish, release, force-push, or weaken `plan.json` / `SCORECARD.md` / `FULL_RUNTIME_RATCHET_LINES = 46_397`.
- Keep one isolated worktree and `CARGO_TARGET_DIR` per order under `.slime-local/`; set `CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2`.
- Always update `feature-evidence.json`, `FEATURES.md` (via `feature_progress.py`), `QUALIFICATION-BACKLOG.md`, and `HANDOFF.md` together.
- Historical stabilization notes remain in [STABILIZATION.md](STABILIZATION.md).
