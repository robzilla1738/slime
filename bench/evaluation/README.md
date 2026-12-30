# Slime v0.1.0 independent evaluation register

[register.json](register.json) freezes the experiment rules before results are
scored. It is the machine-readable source of truth; this page summarizes it and
shows how to check and use it. The prior baseline and artifact references are
kept immutable by SHA-256 in `reference_artifacts`.

## Frozen decisions

- **Hosts.** `macos-arm64-primary` (Darwin arm64, Apple M5 Max, 18 logical CPUs,
  macOS 27.3.1, 128 GiB, AC power) and `linux-x86_64-primary` (Ubuntu 24.04.4,
  x86-64, AMD EPYC 9135, 8 logical CPUs, 16 GiB, AC power). Each host records an
  exclusive quiet-machine requirement (`load_avg <= 0.5` per CPU, nominal
  thermals), toolchain versions and exact flags. A measurement whose recorded
  host does not match a frozen profile is rejected (`MISMATCHED_HOST`).
- **Peers.** Rust `1.100.1 (20ddd0171 2026-11-25)` and Blood `v0.0.22`
  (`0d07ddcf89721ce27cff19f8a346029fc0f28937`, binary SHA-256
  `ebe937ef…d551c4`). Both are compared separately on each primary host.
  Missing Blood measurements stay blocked and are never counted as passes.
- **Toolchain flags.** Slime is built with `cargo build --locked --release -p
  slime-cli` (Rust 1.99.1, LLVM/Clang/LLD 23.1.8, Node 24). Peer flags include
  checked integer overflow, strict FP contract off, `apple-m1` on Apple and
  `x86-64-v3` on Linux. Timing measurements run with `SLIME_ENFORCE_TIMING=1`
  and no override.
- **Input distributions and weights.** The seven equally weighted families are
  `parsing`, `streaming_text`, `filtering`, `particles`, `graph`, `dsp` and
  `service`. Each family has registered frozen contracts under
  `bench/v03/contracts`, pinned by SHA-256 in `workloads.*.input_sha256`.
  Workload weights within each family are equal and family weights are equal.
  A changed input distribution or workload identity is rejected
  (`CHANGED_WORKLOAD`).
- **Budgets and stricter inherited limits.** `scorecard_rows` covers A01, A03,
  A04, A07, A10, A17, A18, A19, A20, A21, A22, A23, A25, A26, A33 and the A35
  final-exam row. Every row records its inherited references and resolved
  numeric limits. Resolved limits may only be equal to or stricter than the
  inherited floor; `scorer.py verify-register` rejects a weaker limit
  (`WEAKER_LIMIT`). The global no-nerfs guard (2% slowdown, 1% binary growth,
  5% investigation, 20% material-win margin) is preserved.
- **Statistical analysis.** At least 30 randomized paired blocks; balanced
  alternating/permutation order; ratio is `elapsed_slime / elapsed_peer` and is
  inverted for throughput; geometric mean within family then equal-weight
  geometric mean of family log ratios; 10,000 deterministic whole-block
  bootstrap resamples (seed `0x511AEB0070003`), 95% intervals, alpha 0.05,
  Holm-Bonferroni; 1,000 observations for a p99 claim; 100 interactive
  observations per stratum/host, 100 cold starts and 1,000 warm operations;
  W5 five 30-second runs after 5-second warmup per load, extended to 30 blocks
  for comparative claims; 7,200-second endurance run with 20,000 receipts and
  <10% retained RSS growth.
- **Timeout and missing-data policy.** Every scheduled attempt is retained in
  raw records. Each workload freezes its own `timeout_ms` value (for example
  W1 900000, W2/W3/W4/W5/W10 120000, W6 300000). Timeouts and failures remain
  in the denominator and cannot be dropped or counted as successes. Missing
  observations, unpaired blocks, missing families or unverified failures
  invalidate the affected claim. No imputation and no extrapolation.
- **Reviewer independence.** `implementation_authors` and `assigned_reviewer`
  are distinct. Every claim names an author and an independent reviewer; the
  scorer and `swarm.py accept` reject self-review (`SELF_REVIEW`).
- **Holdouts.** Hidden seeds (existing v0.3 reviewer draw `35b72202…`), private
  failure-corpus holdouts (R02) and H05 final-exam hidden tests live outside
  every implementation workspace and repository checkout. Only commitments
  and tree hashes enter the register. Copying or linking a hidden file into an
  implementation workspace is detected (`HOLDOUT_LEAKED`), and the evaluation
  tooling refuses reads on behalf of an implementation workspace
  (`HOLDOUT_INACCESSIBLE`).
- **Final exam from H05.** Q01 never builds a second exam. The rules for who
  keeps hidden tests, how answers are scored and which limits count are frozen
  in `exam_registration.rules` (digest in `rules_sha256`) before any answer is
  scored. When H05 freezes `exam/v010/`, its manifest hash and hidden-tree
  hash join the register through the immutable binding
  `bench/evaluation/bindings/exam-v010.json`. Scoring before that binding is
  refused (`EXAM_NOT_FROZEN`); rewriting a bound exam hash is refused
  (`EXAM_ALREADY_BOUND`). A planted wrong answer fails (`wrong_answer`) and
  cannot be accepted.

## H05 binding contract

`custody.py bind_exam` accepts H05's frozen manifest when it has:

- `schema: "slime-exam-1"`, a non-empty `exam_id`, and exactly 200 `tasks`;
- unique task `id` values and per-task `limits` with positive `time_ms`,
  `memory_bytes` and `max_size_bytes`;
- hidden tests and expected answers in a directory outside the repository
  checkout and every implementation workspace, containing `hidden_answers.json`
  with `schema: 1` and an `answers` mapping of every task ID to its exact
  expected stdout text.

The manifest schema `"slime-exam-1"` is enforced: another schema is rejected
with `INVALID_EXAM_MANIFEST` before any binding is written.

The binding stores only hashes, never hidden test contents. H05 or the
coordinator calls `custody.bind_exam(...)` once with the frozen manifest and
hidden directory, writes `bench/evaluation/bindings/exam-v010.json`, and commits
the binding. The register's exam slot then holds the exam hash. No answer may
be scored before that step.

An answer attempt supplies `outputs` (task ID to stdout text) and per-task
measurements under the single documented `measurements` container: either a
mapping from task ID to a record, or a list of records each with `task_id`.
Each record must have explicit top-level `time_ms`, `memory_bytes` and
`max_size_bytes` values; nested `limits` or other container names (`metrics`,
`tasks`, `results`, `task_measurements`) are not measurements. A task passes
only when its output matches the hidden expected text and all three
measurements are present, non-negative finite numbers within the frozen
per-task limits. Missing measurements fail closed with `missing_measurement`;
values above a frozen limit fail with `limit_exceeded`. An attempt without
top-level measurements can never be accepted.

## Commands

Run from the repository root:

```sh
python3 -B bench/evaluation/scorer.py verify-register
python3 -B bench/evaluation/scorer.py recompute-history
python3 -B bench/evaluation/test_scorer.py
python3 -B bench/evaluation/test_custody.py
```

The historical check recomputes the old `bench/v010/macos-arm64.json` parked
reader medians from raw pairs and compares them with the frozen table in
`bench/v010/README.md`; a changed expected number or host is rejected.

`score_claim(claim, register, root)` validates one comparison claim and returns
`valid`, `claim_upheld`, `errors` and recomputed `computed` statistics. The
proof tests feed it a valid claim and five corruptions: a dropped failure, a
changed workload, a missing family, a double-counted sample and a mismatched
host. Each produces an invalidation code and no upheld claim.
