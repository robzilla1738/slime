# Slime v0.1.0 frozen starting baseline

[Start here](START-HERE.md) · [Scorecard](SCORECARD.md) · [R01 order](work/R01.md) · [Machine-readable record](baseline.json) · [R01 evidence](evidence/orders/R01/README.md)

This is the immutable starting point for R01. It records what exists at the v0.1.0
base; it does not declare the candidate qualified or authorize a release or
publication. Later repairs replace failures with evidence on their own commits;
R19 decides whether the repaired base is all green.

## Candidate identity

| Item | Value |
| --- | --- |
| Actual v0.1.0/integration base | `be386d0b9dade3ce6c16d885163c08ee14a66008` (2026-12-29, "Say which order measures the time from save to running") |
| v0.1.0 source snapshot | `cdc18ee3c36aed33e01f7665327025b71faa9d04` (`v0.0.10/integration`) |
| Frozen 0.0.9 comparison build | `4df2efce6a3bf2460334b7be55e4fafe5d6c7248` (`v0.0.9/integration`, untouched) |
| Local baseline compiler | `target/release/slime`, SHA-256 `f963b42892e953d00f87da399231cf757da37e487e8b187495eef50245437284` |
| Baseline host | macOS 27.3 (26C60), arm64 |
| Local toolchain | rustc/cargo 1.99.1; Clang/LLVM/LLD 23.1.8; Node 25.6.1; Python 3.14.6; CMake 4.3.1; Git 2.53.0 |

The exact machine-readable tool versions, all direct crates.io dependency
versions and checksums from `Cargo.lock`, lockfile SHA-256 hashes, budgets and
command results are in [baseline.json](baseline.json). Every CI job also records
its own runner image, tool versions, dependency hashes, commit and exit status
in its `ci-job-*.json` artifact; the promotion gate combines them into
`ci-result-<commit>`.

## Provenance of previous fixes

| Commit | Role |
| --- | --- |
| `4df2efce6a3bf2460334b7be55e4fafe5d6c7248` | Frozen 0.0.9 comparison snapshot; must not change |
| `aaa8c0a7ab58b37430a651a8f1fcd15991f80634` | 0.0.10 scheduler and network-wait scaling |
| `ce3e5b732d225f8097e89c7b11e369e923cd082f` | 0.0.10 development toolchain baseline |
| `8a355dd6a4b15ddf00e624c189879a71a59dd175` | 0.0.10 desktop, ownership and everyday workflows |
| `cdc18ee3c36aed33e01f7665327025b71faa9d04` | 0.0.10 stored-view ownership fix; v0.1.0 reference snapshot |
| `b3fee0b9bc607ede1394233a4f6fd5f518bcc5fc` | v0.1.0 plan, scorecard, evidence, swarm tool and CI trigger |
| `b61558b0b638538e83df37c3837b5e9ac82e73bf` | v0.1.0 plan review fixes |
| `be386d0b9dade3ce6c16d885163c08ee14a66008` | Actual R01 base |

## Selected scorecard rows and exact build

All rows below are linked to the exact starting build
(`be386d0b9dade3ce6c16d885163c08ee14a66008` and compiler SHA-256
`f963b42892e953d00f87da399231cf757da37e487e8b187495eef50245437284`). The
exact required and moonshot text is stored verbatim in `baseline.json`.

| Row | Measure | Starting evidence link |
| --- | --- | --- |
| A01 | Correctness | Local baseline commands below; 0.0.10 audit `workspace.txt`, `recheck.txt` |
| A02 | Ownership | `cargo test --workspace` on base; audit `recheck.txt` and 0.0.10 audit |
| A04 | Everyday use | 0.0.10 audit `everyday.txt` (30/40 unchanged; 31 checking); R02 owns corpus |
| A05 | Task progress | 0.0.10 audit README; R08/R10/S01 repairs |
| A06 | High fan-out | `bench/v010/README.md`; audit README; R16 open 4,095-reader timeout |
| A08 | Shop and storage | 0.0.10 audit README and workspace results |
| A13 | Interactive applications | 0.0.10 audit README and workspace results |
| A16 | Installation and growth | 0.0.10 audit README; `tools/ci_perf_baseline.json`; measured Mac SDK 10,361,714 B vs 10,000,000 B limit |
| A17 | Compiler feedback | Local baseline workspace and audit results; ownership scaling failure in base workspace |

Stricter inherited limits are preserved in `baseline.json` under
`release_budgets`: no guarded program may slow by more than 2%, no guarded
binary may grow by more than 1% (stricter than the existing 15% / 25 ms
`ci_perf_guard.py`), the specification size targets, the A16 per-host kit,
growth and download limits, the A08 latency/RSS limits, the A17 latency/RSS/
ownership limits, and earlier Ticket 07 local qualification evidence.

## Original baseline results

Commands were run from the repository root on the clean base commit before any
implementation change. Raw logs stayed outside Git; their SHA-256 and byte
lengths are recorded in `baseline.json`.

| Command | Exit | Result |
| --- | ---: | --- |
| `git rev-parse HEAD` | 0 | `be386d0b9dade3ce6c16d885163c08ee14a66008` |
| `git status --short --branch` | 0 | Clean tree at start |
| `python3 docs/v0.1.0/swarm.py verify --source "$PWD"` | 0 | Valid plan: 177 orders, 45 gates, 28 inherited tickets |
| `cargo build --locked --release -p slime-cli` | 0 | Release compiler built in 238 s |
| `python3 -B docs/v0.1.0/evidence/0.0.10/check.py "$PWD/target/release/slime" "$PWD"` | 1 (expected) | 7 PASS, 12 FAIL: known ownership, HTTP, sort, decimal, JIT, and clipboard failures reproduced |
| `SLIME_ENFORCE_TIMING=0 cargo test --locked --workspace --no-fail-fast` | 101 | 1,336 passed, 21 failed, 10 ignored across 280 suites (exact same totals as the audit); 21 failed test names and 11 named ignored reasons recorded in `baseline.json` |
| `cargo test --locked --manifest-path crates/slime-wasm/Cargo.toml` | 0 | 10 passed, 0 failed, 0 ignored |
| `cargo clippy --locked --workspace --all-targets -- -D warnings` | 101 | Strict clippy remains red: `slime-mir` reports 3 errors (needless lifetimes / needless range loop); owned by R18 |

The 0.0.10 audit original results are preserved separately and are not mixed
with the new local run: macOS ARM64 workspace at `cdc18ee3` had 1,336 passed,
21 failed and 10 ignored across 24 crates; the everyday exam scored 30/40
unchanged across VM, JIT and native; the Linux review counted 16/28 plan
tickets passing, 10 unfinished, 2 failed, and 12/257 test programs failing.
Known failures are owned by R03–R17; all green is the exit condition of R19.

## CI wiring and promotion gate

- `.github/workflows/ci.yml` runs on every push to `v*/integration` and
  `release/**` (plus existing branches, pull requests and manual dispatch), on
  Linux `ubuntu-24.04`, macOS ARM64 `macos-latest`, macOS Intel
  `macos-15-intel` and Windows `windows-latest`. Pushes to integration/release
  lines run the full campaign. Every commit gets its own concurrency group
  with `cancel-in-progress: false`, so no run is cancelled mid-flight and every
  job reports on the exact commit. Jobs with dependencies run with
  `if: always()` and record their own red result if a prerequisite failed.
- Every job checks out `TESTED_COMMIT` (the PR head on pull requests, otherwise
  the pushed commit), verifies the checked-out commit, records its result with
  `tools/ci_result.mjs record` and uploads `ci-job-<id>`. A job result names
  the commit, checked-out commit, runner/image, tool versions, dependency
  hashes, exit status, counts and every skipped test by name and reason.
- The `promotion` job (`CI result (promotion gate)`) always runs after every
  job, downloads all job results, and writes one `ci-result` JSON and Markdown
  summary. It fails on any failed, skipped, cancelled or missing job, any
  failed test/gate, missing counts, stale commit or stale run identifier,
  mismatched dependency hashes, a job with no recorded steps or step-count
  mismatch, or any unexpected/unnamed skipped test. The single result file is
  attached as artifact `ci-result-<commit>`.
- The CI job minimums in `baseline.json` use the passing plus failing test
  counts from run `52469990622` on each host. Self-checks require the 23
  tests after the second review. Linux requires the 23 explicit top-level
  work and standalone checks in `tools/ci.sh`. The log can also contain
  nested summaries. Both macOS jobs require the workspace and Wasm steps.
  The comparison and installer jobs run commands without test summaries,
  so they require successful recorded steps. The GitHub dependency results
  must cover all jobs, including matrix parents. Only offline replays may
  omit the dependency context.
- `.github/workflows/qualify-linux.yml` provides manual Linux qualification
  through `workflow_dispatch` with a required `candidate` SHA. It checks out
  and verifies that exact commit, records every qualify/control/finalize job
  result, and publishes only the `linux-qualification-result-<commit>`
  artifact. It never creates a release, tag or package publication.
- Repository rulesets require the promotion gate (and the v0.1.0 plan check on
  integration) before promotion. The repository owner is an explicit bypass
  actor while the starting base has known red checks; all four injected gate
  failures (failed job, missing result, stale commit, unexpected skip) still
  make the promotion check red and can be reproduced locally.
- `tools/ci.sh` snapshots every tracked/untracked worktree change before a
  check and verifies it is byte-identical at exit, so normal worktree checks
  preserve existing changes and fail loudly if anything modifies them.
