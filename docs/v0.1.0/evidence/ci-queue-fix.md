# CI Queue Root-Cause Fix

Base: `origin/v0.1.0/integration` at `376ced7f` (with live queue cleanup run against `origin/v0.1.0/integration` at `f60105e5`).

## Live queue diagnosis

Because the repository has `0` self-hosted runners, every workflow shares GitHub's hosted runner concurrency pool. Paginating all active GitHub Actions runs (`queued`, `in_progress`, `waiting`, `pending`, `requested`) before cleanup showed **124** active runs (`120` queued, `3` in progress, `1` pending), then **117** active runs at cancel time:

| Workflow | Active (initial 124) | Primary root cause |
| :--- | ---: | :--- |
| `.github/workflows/ci.yml` | 89 | 12-job fan-out per PR/push; no draft skip or non-code docs PR skip; 34 superseded `v0.1.0/integration` runs pre-dating concurrency guards (`9fdadf8e` / `80c6c390`) plus dead closed/merged PR runs |
| `.github/workflows/r18-performance.yml` | 12 | No `paths` exclusion on `pull_request` for markdown/non-R18 evidence; no draft skip |
| `.github/workflows/v010-plan.yml` | 10 | Unfiltered `pull_request:` trigger ran on every code PR even when `docs/v0.1.0/**`, `AGENTS.md`, and `v010-plan.yml` were untouched; no draft skip |
| `.github/workflows/e06-windows.yml` | 7 | `push:` lacked `branches:`, firing `windows-latest` on every feature branch merging `integration` history touching `experiments/v010/e06/**` or `e06-windows.yml` |
| `.github/workflows/r10-progress.yml` | 2 | Still triggered on `pull_request` even though `R10` is accepted in `origin/v0.1.0/ledger:ledger.json` (`e6aa28da`) |
| `.github/workflows/r08-progress.yml` | 2 | Still triggered on `pull_request` even though `R08` is accepted in `origin/v0.1.0/ledger:ledger.json` (`7c1b20db`) |
| `.github/workflows/qualify-linux.yml` | 1 | Protected manual dispatch `52780264472` (`6fea81c6`), untouched |
| `.github/workflows/d08-windows-lifecycle.yml` | 1 | Held by D08, untouched |

Ledger check (`origin/v0.1.0/ledger:ledger.json`):
- `E06`: accepted (`2026-12-29T06:02:31Z`, `e4be9eb978dfaeea442b5866f49fc7cd406d0b00`)
- `R08`: accepted (`2026-12-29T12:27:44Z`, `7c1b20dbc344bcf83938d05952d3c832dd69fb87`)
- `R10`: accepted (`2026-12-29T15:36:07Z`, `e6aa28da1ab930967912f6e752060f8e2babdcb9`)
- `R18`: provisional (kept active on `push: v0.1.0/integration`, `workflow_dispatch`, and code/R18 PRs)

## Changes

No tests, gates, platforms on integration/release/dispatch, or thresholds were weakened or removed. `.github/workflows/release.yml`, `.github/workflows/d08-windows-lifecycle.yml`, and `tools/ci_perf_baseline.json` were not touched.

1. **`.github/workflows/e06-windows.yml`**: Restricted `push:` to `branches: [main, 'v0.1.0/integration', 'release/**']` (retaining `paths:` and `workflow_dispatch:`).
2. **`.github/workflows/r08-progress.yml`** and **`.github/workflows/r10-progress.yml`**: Switched to `workflow_dispatch:` only with per-SHA non-cancelling concurrency (`cancel-in-progress: false`) and `ref: ${{ github.sha }}`, preserving full manual re-runnability.
3. **`.github/workflows/r18-performance.yml`**: Preserved full `push: ['v0.1.0/integration']` (unfiltered) and `workflow_dispatch:`. Added `pull_request.types: [opened, synchronize, reopened, ready_for_review]`, `pull_request.paths` excluding `**.md` and `docs/v0.1.0/evidence/**` while re-including `skills/slime/SKILL.md` (embedded via `include_str!` in `crates/slime-cli/src/guide.rs:6`) and `docs/v0.1.0/evidence/orders/R18/**` (excluding `R18/**.md`), and draft-PR job skipping (`if: github.event_name != 'pull_request' || !github.event.pull_request.draft`).
4. **`.github/workflows/offline-kits.yml`**: Preserved narrow `pull_request.paths` and `workflow_dispatch:`. Added `types: [opened, synchronize, reopened, ready_for_review]` and draft-PR job skipping on `linux` and `macos`.
5. **`.github/workflows/v010-plan.yml`**: Preserved unfiltered `push:` on `['v0.1.0/integration', 'v0.1.0/next', 'claude/project-thread-e4uoym']` and `workflow_dispatch:`. Added `pull_request.types: [opened, synchronize, reopened, ready_for_review]`, `pull_request.paths: ['docs/v0.1.0/**', '!docs/v0.1.0/evidence/**', 'AGENTS.md', '.github/workflows/v010-plan.yml']` (`AGENTS.md` is checked by `swarm.py check_rules`), draft-PR job skipping, and `workflow_dispatch` concurrency protection (`github.sha`, `cancel-in-progress: ${{ github.event_name != 'workflow_dispatch' }}`).
6. **`.github/workflows/ci.yml`** and **`bench/v008/ci/audit.py`**:
   - Preserved `push:` branches, `SLIME_SOURCE_CAMPAIGN`, `concurrency:` (exact expressions checked by `tools/tests/ci_wiring.test.mjs`), all 8 platform/packaging/self-check jobs, and `promotion`.
   - Added `pull_request.types: [opened, synchronize, reopened, ready_for_review]`.
   - Added a `changes` job (`timeout-minutes: 5`, `ubuntu-24.04`, `permissions: { contents: read, pull-requests: read }`) that runs only on non-draft `pull_request` events (0 runner seconds on `push`, `workflow_dispatch`, and draft PRs). It fetches PR files via `gh api --paginate` (handling concatenated JSON arrays, renames via `previous_filename`, and failing safe to `docs_only=false` on error, empty result, count mismatch, or GitHub's 3000-file cap).
   - Uses a strict allowlist so only non-packaged v0.1.0 planning/evidence markdown skips heavy jobs and `promotion` cleanly (`conclusion: skipped`): `docs/v0.1.0/evidence/**/*.md` (excluding `docs/v0.1.0/evidence/orders/R01/README.md`), `docs/v0.1.0/work/**/*.md`, and `docs/v0.1.0/{CHANGES,COVERAGE,INDEX,OWNER-LIST,PROMPT,VISION}.md` (rejecting leading `/` and `..` segments). All other `.md` files (including every file packaged/SHA-pinned by `package-kit.sh`, `stage-runtime.sh`, `package-lens.mjs`, `std/`, `packages/`, `apps/`, `bench/`, `runtime/`, `docs/spec/`, `docs/book/`, `skills/`, `docs/errors.md`, `docs/v0.3-*.md`, `docs/v0.0.7-api-reference.md`, and `docs/v0.1.0/{SCORECARD,ROADMAP,BASELINE}.md`) run full CI.
   - Kept `if: always() && !cancelled() && ...` on `wasm-determinism` and `windows-installer-verify`, and `if: always() && ...` on `promotion`.
   - Updated `bench/v008/ci/audit.py` to add `"changes"` to `NON_SHADOW_JOBS` and update `REVIEWED_WORKFLOW` to `9134ee9172a05fbac4a7dd0673d2789ec1de22527ca4698d80c70b20751a07ad` (required by `tools/tests/h14_cedar_workflow_pin.test.mjs`, `tools/tests/r19_review_audit_and_eol.test.mjs`, and `bench/v008/ci/test_audit.py`).

## Ruleset note

Repository ruleset `30767639` (`R01 integration promotion gate`) requires `CI result (promotion gate)` and `Plan, no nerfs and claims` on `refs/heads/v0.1.0/integration` and `refs/heads/v*/integration` (`strict_required_status_checks_policy: false`; owner actor `135086771` has `bypass_mode: always`).
- `ci.yml` uses job-level `if:` so draft and non-code markdown PRs still emit a skipped `CI result (promotion gate)` check rather than leaving it unreported.
- `v010-plan.yml` uses `pull_request.paths` as requested; PRs not touching `docs/v0.1.0/**` (outside `evidence/`), `AGENTS.md`, or `v010-plan.yml` will not run it at PR time (it still runs unconditionally on every `push` to `v0.1.0/integration`).

## Obsolete queue cancellation

From the 117 active runs checked against `origin/v0.1.0/integration` (`f60105e5`) and open PRs:
- Attempted `POST /actions/runs/{id}/cancel` on **84** obsolete/superseded runs: `45` closed/merged PRs, `34` superseded `v0.1.0/integration` pushes, `3` closed-branch `e06-windows.yml` pushes, `2` superseded PR SHAs (`c4611cbc` on PR #129).
- **83** accepted (`202`), **1** already completed (`52774521706`, HTTP 409).
- Left untouched: `52780264472` (`qualify-linux.yml` `6fea81c6`), `52778993345` (`ci.yml` `6fea81c6`), latest `v0.1.0/integration` (`f60105e5`: `52794127690`, `52794127562`, `52794127610`), and all current-SHA runs on open PRs.

## Validation

No local `cargo`/`rustc`/`clang`/browser builds were run (`#840`).

- `actionlint -shellcheck=` on all 7 edited workflows: exit `0` (only 3 pre-existing `shellcheck` notices on untouched `cross-targets` lines appeared without `-shellcheck=`).
- PyYAML `yaml.safe_load` + LF-only check across all `.github/workflows/*.yml`: exit `0`.
- `node --test tools/tests/*.test.mjs`: `43/43` pass.
- `python3 -B bench/v008/ci/test_audit.py -v`: `8/8` pass.
- Unit test of the extracted `ci.yml` `changes` classifier Python snippet: `35/35` pass (allowlisted evidence/work/v0.1.0 prose `.md`, multi-page concatenated JSON arrays, rename `crates/foo.rs -> docs/v0.1.0/evidence/a.md`, traversal `docs/v0.1.0/evidence/../../docs/errors.md`, leading `/`, top-level `README.md`, all 13 Round 1 packaged/SHA-pinned `.md` files from `package-kit.sh`/`stage-runtime.sh`/`package-lens.mjs`/`std/`, `skills/slime/SKILL.md`, `docs/spec/`, `docs/book/`, `docs/v0.0.7-api-reference.md`, `docs/v0.3-wasm-memory.md`, `R01/README.md`, `BASELINE.md`, `SCORECARD.md`, `ROADMAP.md`, `runtime/tests/gpu/README.md`, mixed evidence `.md` + `.rs`, empty, count mismatch, 3000-file cap, and API failure).
