# Q01 evidence: Register independent evaluation

**Status:** returned again by reviewer harbor; measurement-container bypass fixed and resubmitted for independent review.

**Work branch:** `v0.1.0/work/Q01-register-independent-evaluation` (base `v0.1.0/next`).

**Commits:**

- `6830f313a379207610218ef3f929c03c083df93e` — failing proof tests (red control).
- `6c4a392a450db8b08806287b0d9e554647527f0e` — register, scorer, custody and exam binding implementation.
- `c476f3f572e1f0ff808947c718c16e39084892fe` — test fixture reuse for the same proof.
- `20048b72e635d012ada2a4bbd523648f72060099` — pin the frozen 0.0.9 comparison build in the register.
- `a2f0bd151eebbdee427538df6a33b05c18a17678` — first submission evidence (returned by reviewer harbor).
- `310a3f8ea5ea7c562d525cddddd3ea85384a7c12` — failing tests for the three review findings (red control).
- `a76e6eeed21284bd02192ca3e6c342e972b60664` — enforce exam schema, measurement limits and workload timeouts.
- `ddd5cd6f54f587b1939d8e955662a7c70db16d34` — second submission evidence (returned by reviewer harbor).
- `226b5b1614b334ef63ef317f626df668c3fbd088` — failing test for nested-limits/undocumented-container bypass (red control).
- `ae3f8b553326af854d620ab835c6a3dbf6eb6f44` — accept only documented `measurements` records with explicit top-level values.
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
- Timeout and missing-data policy: every workload has an explicit positive
  `timeout_ms` value in the register (W1 900000; W2/W3/W4/W5/W10 120000; W6
  300000), every attempt is retained, and failures/timeouts are counted with
  no exclusion or imputation. Register verification rejects a workload with a
  missing timeout (`MISSING_TIMEOUT`).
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
# 11 scorer tests passed (exit 0; ~2.1 s user time on the shared host)

python3 -B bench/evaluation/test_custody.py
# 5 custody tests passed (exit 0; ~0.11 s user time)

# First review round red control at 310a3f8e:
#   test_workload_timeouts_are_frozen -> AssertionError: W4_order_policy
#   test_exam_schema_is_enforced -> expected CustodyError INVALID_EXAM_MANIFEST
#   test_exam_missing_and_over_limit_measurements_fail_closed -> got accepted=true 200/200
# After a76e6eee all 15 tests pass, including the three new proof controls.

# Second review round red control at 226b5b16:
#   test_exam_only_documented_measurement_shape_is_accepted -> nested
#   limits-only measurements returned accepted=true 200/200.
# After ae3f8b55 all 16 tests pass: only the documented measurements container
# with explicit top-level time_ms/memory_bytes/max_size_bytes is accepted.

python3 -B bench/evaluation/scorer.py verify-register
# verdict pass; register_sha256
# bb26ac72050b47a93e83f7631fb29cee49947efd13ffd13e8ebd5771c517db3b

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
  200/200 answer with in-limit measurements is accepted; a binding created
  after the frozen rules passes verification; a hidden test in a private
  directory outside the workspace is readable only by the evaluator.
- `test_exam_missing_and_over_limit_measurements_fail_closed`: valid in-limit
  per-task measurements pass; missing measurements fail closed with score 0
  and `missing_measurement`; all-over-limit measurements fail with score 0 and
  `limit_exceeded`; one task over its time limit scores 199/200 with that task
  rejected.
- `test_exam_only_documented_measurement_shape_is_accepted`: the documented
  in-limit `measurements` mapping scores 200/200; nested `limits` records,
  missing/empty top-level fields with `limits` supplied, and undocumented
  containers (`metrics`, `tasks`, `results`, `task_measurements`) all fail
  closed with score 0 and `missing_measurement`.
- `test_workload_timeouts_are_frozen`: every registered workload has a positive
  `timeout_ms`, and removing one raises `MISSING_TIMEOUT`.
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
- Reviewer harbor findings, now failing controls: a manifest with schema
  `"not-slime-exam"` is rejected with `INVALID_EXAM_MANIFEST` and writes no
  binding; an attempt with outputs but no measurements yields `accepted=false`,
  score `0/200`, reason `missing_measurement`; an attempt with every task over
  time/memory/size limits yields `accepted=false`, score `0/200`, reason
  `limit_exceeded`; one task at `time_ms=1001` over a `1000` limit yields
  `accepted=false`, score `199/200`, reason `limit_exceeded`; a register
  workload missing `timeout_ms` raises `MISSING_TIMEOUT`.
- Second-round adversarial control: a `measurements` record containing only
  `{"limits": {...}}`, records with missing/empty top-level fields plus nested
  limits, and measurements hidden under `metrics`, `tasks`, `results` or
  `task_measurements` all return `accepted=false`, score `0/200`, reason
  `missing_measurement`.

## Cost

- New repository bytes: about 121 KiB under `bench/evaluation/` (register
  29.6 KiB, scorer 41.5 KiB, custody 17.4 KiB, README 7.3 KiB, history claim
  2.3 KiB, tests about 25.5 KiB).
- Runtime: scorer proof tests ~2.1 s user / ~13.6 s wall on the shared host
  (wall includes contention), custody tests ~0.11 s user / ~0.95 s wall. No
  Rust build, no external network, no paid trials.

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
