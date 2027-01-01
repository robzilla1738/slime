# Slime 0.1.0 handoff · December 31, 2026

Active swarm execution on `v0.1.0/integration` (`008f06d712e3`), fast-forwarded onto `v0.1.0/development`. See the [feature tracker](FEATURES.md), [qualification backlog](QUALIFICATION-BACKLOG.md), [briefs](INDEX.md), [start page](START-HERE.md), and [review rules](../../AGENTS.md). The [original roadmap](ROADMAP.md) and [scorecard](SCORECARD.md) still apply.

## Current status

Authoritative ledger [`59bdbfed339a`](https://github.com/robzilla1738/slime/commit/59bdbfed339a) (`origin/v0.1.0/ledger`):

- **94 accepted**
- **81 provisional** (`41` marked **Implemented** awaiting hardware/people/money/signing/cross-OS/perf qualification; `40` kept honestly **Missing functionality** in [FEATURES.md](FEATURES.md) and [QUALIFICATION-BACKLOG.md](QUALIFICATION-BACKLOG.md))
- **0 building**, **0 in review**, **0 held**
- **2 unclaimed** (`Q09`, `Q10` — held until Wave 1 + Wave 2 feature completion lands)
- **135 of 177 orders** have confirmed implementations (`94` accepted + `41` implemented provisional; no release sign-off).

## Recent milestone merges on `v0.1.0/integration`

- **`Z06`** ([#557](https://github.com/robzilla1738/slime/pull/557), `9d753c4b`): moonshot protocol, macOS ARM64 results, `OWNER-DECISION-DOSSIER.md`.
- **8 of 10 Wave 1 feature-completion PRs merged:**
  - **1J** `Z01+Z02+Z03` ([#562](https://github.com/robzilla1738/slime/pull/562), `e51be7f2`)
  - **1F** `Y06+D09+X05` ([#558](https://github.com/robzilla1738/slime/pull/558), `b4511a93`)
  - **1D** `M02+V04+T07+V02+B05` ([#559](https://github.com/robzilla1738/slime/pull/559), `893c32c7`)
  - **1I** `Q06+Q02` ([#563](https://github.com/robzilla1738/slime/pull/563), `da1b269d`)
  - **1A** `Q03+D06+L12` ([#565](https://github.com/robzilla1738/slime/pull/565), `2942671a`)
  - **1G** `S05+P05+P07+K03` ([#564](https://github.com/robzilla1738/slime/pull/564), `e6c9c7f6`)
  - **1E** `M03+G12+M04+X09` ([#560](https://github.com/robzilla1738/slime/pull/560), `c30a8be7`)
  - **1B** `T09+T02+C05+G01+T05 CLI` ([#566](https://github.com/robzilla1738/slime/pull/566), `008f06d7`, `cli=51`, `Y11 verify OK`)
- Plus pre-Wave-1 merges (`Y12` #556, precon hygiene #555, `Q08` #554, `Q04` #553, `Y11` #552, `Q05` #551, `F04` #550, `Y10+G10` #549, `Y07+T02+Y08` #548, `P08+D06` #547, `X06` #546, `Q03` #536) and the 21 Tier-A/B fix PRs (`#496`–`#534`).

## Active waves

| Wave | Status | Scope |
| --- | --- | --- |
| **1C** | In flight | `G06, G11, X07, E01, E08` (Vulkan storage textures/bindings, RT audio, `@gpu` worklet, portable harnesses) |
| **1H** | In flight | `X03, X08, X10, Y05, Y07, F04, Q08, Z04, Z05` (+ `Q05` `tools/ci.sh` hook) |
| **2A** | In flight | `S04, S07, V03, W01` (Cranelift JIT coroutines, non-`@copy` `par for`, CPUID/HWCAP SIMD, auto-MCR) |
| **2B** | PR [#568](https://github.com/robzilla1738/slime/pull/568) in review | `Y11` (`draft S03` `1,080/1,090`), `G07` (`Filter`/`Reduce`/`PrefixScan`/`Scatter` fusion), `F03` (`@cpu_gpu` `dispatch_live` + parallel Metal top-8 + Chrome WebGPU) |
| **2C** | PR [#567](https://github.com/robzilla1738/slime/pull/567) Round 2 | `W03` (pure-`u32` WebGPU + Vulkan), `B05` (download manifest), `Q04` (Linux/Windows receipts + `gui_walk.py`); `S05` `peer_addr`/`resolve_host` blocked on Layer 1 `std/io.slime` + runtime symbol |
| **2D** | In flight | `D09` (lossy WebP `VP8`/`ANMF`, OpenType `GPOS`/raster), `Y06` (`MemoryLimit` edge + parallel chunks), `Q06` (`dataframe`/`media`/`scene_3d`) |
| **2E** | In flight | `V03` (`@lanes` wiring), `W03` (`forks(...)` syntax), `C01` (`slime_safe_core.slime` wiring) |
| **2F** | In flight | `Q06` (final 5 packages -> 66/66), `M03` (CoreML/ANE probe), `G12` (compiled native/Metal tensor dispatch) |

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
