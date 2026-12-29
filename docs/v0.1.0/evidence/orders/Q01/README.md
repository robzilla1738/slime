# Q01 evidence: Register independent evaluation

**Status:** submitted for independent review.

**Work branch:** `v0.1.0/work/Q01-register-independent-evaluation` (base `v0.1.0/next`).

**Commits:**

- `6830f313a379207610218ef3f929c03c083df93e` — failing proof tests (red control).
- `6c4a392a450db8b08806287b0d9e554647527f0e` — register, scorer, custody and exam binding implementation.
- `c476f3f572e1f0ff808947c718c16e39084892fe` — test fixture reuse for the same proof.
- `20048b72e635d012ada2a4bbd523648f72060099` — pin the frozen 0.0.9 comparison build in the register.
- The evidence file is in this submitted commit; `git rev-parse HEAD` names it.

## Machine and tools

- Builder host: Apple M1 Pro, 10 CPUs, Darwin 27.3.0 arm64, macOS 27.3.
- `python3 3.14.6`, `rustc 1.99.1 (58cf8f9c3 2026-10-13)`, `cargo 1.99.1`,
  `Homebrew clang 23.1.8`, `node v25.6.1`.
- No Rust build was needed: the change is Python/JSON documentation and
  tooling under `bench/evaluation/`.
- The frozen measurement hosts in `bench/evaluation/register.json` are the
  named primary profiles: `macos-arm64-primary` (Apple M5 Max, 18 CPUs, macOS
  27.3.1) and `linux-x86_64-primary` (8 logical CPUs, AMD EPYC 9135, Ubuntu
  24.04.4). This builder machine is not claimed as a measurement host.

## What was frozen

`bench/evaluation/register.json` freezes:

- Primary host profiles, quiet-machine conditions, toolchain versions and
  flags for Slime, Rust, Blood and Clang; timing requires
  `SLIME_ENFORCE_TIMING=1` and no override.
- Peer commits: Rust `1.100.1 (20ddd0171)`, Blood `v0.0.22`
  (`0d07ddcf89721ce27cff19f8a346029fc0f28937`, binary SHA-256 recorded).
- Immutable artifact references by SHA-256: `bench/v008/manifest.toml`, the
  v008 peers/agents files, `docs/v0.0.8-roadmap.md`, the v03 contracts
  manifest and contracts, `bench/v010/macos-arm64.json`,
  `bench/v010/README.md`, `bench/v009/everyday/manifest.json`, the frozen
  0.0.9 comparison build commit, and the v008 baseline commit.
- Seven equally weighted families (`parsing`, `streaming_text`, `filtering`,
  `particles`, `graph`, `dsp`, `service`) with frozen input contracts and
  weights.
- All requested scorecard rows: A01, A03, A04, A07, A10, A17, A18, A19, A20,
  A21, A22, A23, A25, A26, A33 and A35. Resolved limits are checked against
  inherited numeric floors so a weaker limit raises `WEAKER_LIMIT`.
- Statistical analysis: 30 paired blocks, 10,000 seeded bootstrap resamples,
  95% intervals, geometric means with equal family weights, Holm-Bonferroni,
  W5/W10/endurance sample requirements and the 20% material-win margin.
- Timeout and missing-data policy: retain every attempt, count failures and
  timeouts, no exclusion or imputation, fail closed.
- Reviewer independence: `assigned_reviewer` differs from
  `implementation_authors`; claims are rejected with `SELF_REVIEW` otherwise.
- Holdout custody: sealed v0.3 reviewer draw commitment, pending R02 holdout
  binding and H05 exam binding; hidden files stay outside repository checkouts
  and implementation workspaces.
- H05 final exam rules (`rules_sha256` frozen before scoring): hidden tests
  owned by an independent custodian, byte-exact per-task hidden-answer scoring,
  per-task time/memory/size limits, reference threshold 200/200 and fresh-agent
  threshold 95%. Q01 did not build a second exam.

## Commands and before/after results

```sh
# Before implementation (at 6830f313):
python3 -B bench/evaluation/test_scorer.py
python3 -B bench/evaluation/test_custody.py
# Both exited 1: ModuleNotFoundError: No module named 'scorer' / 'custody'.

# After implementation:
python3 -B bench/evaluation/test_scorer.py
# 10 scorer tests passed (exit 0; ~2.2 s user time on the shared host)

python3 -B bench/evaluation/test_custody.py
# 2 custody tests passed (exit 0; ~0.08 s user time)

python3 -B bench/evaluation/scorer.py verify-register
# verdict pass; register_sha256
# d1f85be6e8377043dbe3832fc05cc3f8ed6d700ac4785afd6150c86677615059

python3 -B bench/evaluation/scorer.py recompute-history
# verdict pass; recomputes all four groups from raw bench/v010 samples:
# 256 baseline drain 5.0295 (recorded 5.030), 256 candidate 4.754,
# 4095 baseline 295.643, 4095 candidate 94.194; raw sha256 02931175...

python3 -B docs/v0.1.0/swarm.py verify
# Valid plan with 177 work orders, 45 gates and 28 inherited tickets.
# 427 source items traced, none left over.
```

## Controls

**Passing controls**

- `test_recompute_old_result_from_raw_samples` recomputes the four historical
  parked-reader groups from `bench/v010/macos-arm64.json` and matches the
  recorded table in `bench/v010/README.md`.
- `test_valid_claim_passes` scores an honest 30-block, seven-family A19 claim:
  `valid=true`, `claim_upheld=true`, geometric mean ratio `0.759868`,
  95% interval `[0.758869, 0.76087]`, material win 24.0132%.
- `test_exam_rules_fixed_before_scoring_and_planted_wrong_answer`: a perfect
  200/200 answer is accepted; a binding created after the frozen rules passes
  verification; a hidden test in a private directory outside the workspace is
  readable only by the evaluator.
- `test_holdout_is_outside_implementation_workspace`: a clean workspace passes
  the leak scan; hidden material outside the workspace is read successfully by
  the evaluator.

**Failing controls (all invalidate the affected claim)**

- Old result with a changed expected `drain_ms` (5.030 → 5.200):
  `HISTORY_MISMATCH`. Old result with a mismatched host: `MISMATCHED_HOST`.
- Weak limit mutation (A19 `geo_mean_upper95_max` 1.15 → 1.20; A33
  `max_behind_pct` 2 → 2.5): `WEAKER_LIMIT`.
- Valid claim plus one failed or timed-out attempt while summary still reports
  no failure: `DROPPED_FAILURE` (and `INCOMPLETE_PAIR`/`MISSING_DATA`).
- Changed workload input hash: `CHANGED_WORKLOAD`.
- Missing service family: `MISSING_FAMILY`.
- Duplicated attempt/sample record: `DOUBLE_COUNTED_SAMPLE`.
- Mismatched claim host or attempt host: `MISMATCHED_HOST`.
- Missing whole block for a family: `MISSING_DATA`.
- Altered claimed summary: `SUMMARY_MISMATCH`. Author listed as reviewer:
  `SELF_REVIEW`.
- Holdout copy into workspace or symlink from workspace to hidden file:
  `HOLDOUT_LEAKED`; read requested from an implementation workspace:
  `HOLDOUT_INACCESSIBLE`; hidden test tree changed after binding:
  `HOLDOUT_CHANGED`.
- Scoring before the H05 manifest binding exists: `EXAM_NOT_FROZEN`; binding
  hidden tests inside an implementation workspace: `HOLDOUT_INSIDE_WORKSPACE`;
  rebinding a different manifest over an existing binding: `EXAM_ALREADY_BOUND`;
  one planted wrong answer (`task-042`) in a 200-task attempt:
  `accepted=false`, score `199/200`, reason `wrong_answer`.

## Cost

- New repository bytes: about 114 KiB under `bench/evaluation/` (register
  28.7 KiB, scorer 41.3 KiB, custody 15.1 KiB, README 6.5 KiB, history claim
  2.3 KiB, tests about 20 KiB).
- Runtime: scorer proof tests ~2.2 s user / ~8.8 s wall on the shared host
  (wall includes contention), custody tests ~0.16 s wall. No Rust build, no
  external network, no paid trials.

## What is still not true / open

- **H05 exam binding is pending.** H05 had not frozen `exam/v010/` when this
  order was built. The rules and binding contract are frozen and tested with a
  synthetic temporary fixture only (no second exam is committed). The real
  exam manifest hash and hidden-tree hash will join the register in
  `bench/evaluation/bindings/exam-v010.json` via `custody.bind_exam` when H05
  freezes; until then scoring is refused with `EXAM_NOT_FROZEN`.
- **R02 private failure-corpus binding is pending** in
  `bench/evaluation/bindings/r02-failure-holdout.json`.
- **No new benchmark campaign was run here.** The proof recomputes a historical
  raw result and uses synthetic control claims; actual quiet-host, GPU, Linux
  and external reviewer measurements belong to Q02–Q09 and Q10 and remain
  open. The independent reviewer of Q01 itself is assigned by the coordinator
  through the swarm review flow.
