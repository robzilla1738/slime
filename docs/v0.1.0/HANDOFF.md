# Slime 0.1.0 handoff · January 1, 2027

Work continues on [jan-progress](https://github.com/robzilla1738/slime/tree/v0.1.0/fix/jan-progress). 264 implementation follow-ups have been staged through 11a4596d. [Draft #609](https://github.com/robzilla1738/slime/pull/609) remains on hold at its previous snapshot. Keep the coordinator on development and use separate worktrees. Do not open another candidate or release.

## Paused transfer point

The coordinator paused after 264 independently checked staging merges. The combined implementation is on `v0.1.0/fix/jan-progress`; no final candidate, formal acceptance, integration merge or release has occurred. The official `v0.1.0/integration` remains the assigned base. Resume through `swarm.py`, keep implementation progress separate from qualification and use focused proof until a major milestone.

- Review before staging: `v0.1.0/fix/jan-tuple-structs` at `14099b42` (tuple HIR, incremental hash and four-engine cases); `v0.1.0/fix/jan-first-item-inference` at `efa06346` (chained text iterator `map_or`; independent failing control preserved on `v0.1.0/review/first-item-map-or` at `9ce6d5a5`); and `v0.1.0/fix/jan-port25` at `3dd7559d` (partial JSON-RPC, 231/235 production functions clean, 130 checker diagnostics). None of these three branches has independent acceptance.
- Fifteen of 20 pinned Blood packages have linked implementation proof after Merkle. JSON-RPC, JWT, KV, log and math remain open. The bundled crypto package's existing Ed25519/X25519 tests exceed the default VM step budget. S04 network waits and million-task qualification, Rust `OnceLock` storage and static slice lifetime/ownership gaps, cross-platform and release qualification remain open.
- The ledger had 94 accepted and 82 provisional orders at this pause. Q10 is unfinished. The next coordinator should claim it using the ledger after the current lease is released, review the three branches independently and continue the remaining functionality. No roadmap target was reduced.

## Current status

The [tracker](FEATURES.md) separates implementation from acceptance. The ledger has 94 accepted, 82 provisional and Q10 active. Nine provisional orders have identified implementation gaps. Further review may find more. No acceptance targets changed.

- Continue D09 media decoding, Q06 external trials and package coverage, Z01 Rust migration, Z02 other migrations and Z03 self-hosting. [January evidence](evidence/orders/Q10/january-progress.md) records staged changes and focused checks.
- S04 now parks nested JIT scopes. Network waits, discard paths and other backends remain. W03 now isolates steps and dispatches plain worlds and read-only slices in parallel. Owned state, column layout and GPU work remain. D09 now decodes Adobe YCCK JPEG scans with independent codec comparisons. S05 has encrypted HTTP/3 with Net grants on VM, JIT and native Slime. The installed SDK passed on macOS arm64. Other targets and qualification remain open. P07 stages Clang on macOS and still needs other platforms and SDK independence. See the [backlog](QUALIFICATION-BACKLOG.md).
- Run local equivalents when hosted CI would stall work. [Combined checks](evidence/orders/Q10/combined-checks.md) record which checks ran and on what revision. Recheck the consolidated candidate before qualification.
- Keep the [roadmap](ROADMAP.md), [scorecard](SCORECARD.md), [briefs](INDEX.md) and [review rules](../../AGENTS.md). Use the [start page](START-HERE.md) and swarm ledger to allocate work. Reserve broad testing for consolidated milestones. Get independent review and CI before landing anything on integration.

## Completed waves & milestones (all merged onto `c0506c6e7800`)

- **10 / 10 Wave 1 PRs merged:** `1A` (#565), `1B` (#566), `1C` (#561), `1D` (#559), `1E` (#560), `1F` (#558), `1G` (#564), `1H` (#574), `1I` (#563), `1J` (#562).
- **7 / 7 Wave 2 PRs merged:** `2A` (#570), `2B` (#568), `2C` (#567), `2D` (#572), `2E` (#573), `2F` (#571), `2G` (#576).
- **5 / 5 Wave 3 PRs merged:** `3A` (#579), `3B` (#578), `3C` (#583), `3D` (#580), `3E` (#581).
- **9 / 9 Wave 4 PRs merged:** `4A` `Z03` (#590 `fcd427de`), `4A-2` `Z03` (#597 `c0506c6e`), `4B` `Z01` (#596 `a527e79f`), `4C` `Z02` (#589 `261577a6`), `4D` `M04` (#594 `fae8121a`), `4E` `Y07+G07+G01` (#595 `a625d69c`), `4F` `X04` (#591 `262f50c5`), `4G` `D09` (#593 `6ec73d1f`), `4H` `Q06` (#592 `9b4a15e9`).
- **Stabilization & rehearsal merges:** `Z06` (#557), tracker refreshes (#569, #577, #588), lockfiles (#575), `Chan.bounded(1)` deadlock + runtime polish (#582), `wasm-ld` `--icf=safe` guard (#584), post-Wave-3E `spec_facts` sync (#585), Linux Vulkan 1.3 Lavapipe + GCC 12 `-Werror=sign-compare` + cross-OS DDC fixed point (#586), and **`Q09`** local release rehearsal (#587 `965616a1`).

## Check commands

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
