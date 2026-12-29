# R01 · Freeze the candidate and wire CI

- **Author:** `hale`
- **Status:** submitted for independent review
- **Base branch:** `v0.1.0/integration` at `be386d0b9dade3ce6c16d885163c08ee14a66008`
- **Work branch:** `v0.1.0/work/R01-freeze-the-candidate-and-wire-ci`
- **Draft PR:** https://github.com/robzilla1738/slime/pull/9
- **Reproducible record:** [baseline.json](../../../baseline.json) and [BASELINE.md](../../../BASELINE.md)

## Commits

| Commit | Purpose |
| --- | --- |
| `be386d0b9dade3ce6c16d885163c08ee14a66008` | Actual v0.1.0/integration base |
| `fbc0aa4eb07354653ca23c0671a2d045df0ac2f2` | Failing-first regression tests for the result gate, wiring, baseline and worktree guard (14 tests, all failing before implementation) |
| `51144a245b3eeb787569707236efdb503eac10e3` | Candidate baseline, exact-commit job results, promotion gate, Linux/Intel macOS/Windows matrix, manual qualification pin, worktree guard |
| `1893806394b0d886aeccc0c333fdab03db15018c` | Normalize Windows CRLF for dependency hashes, log parsing and workflow tests |
| `2decea99eeaa8453fd5e7fe88e63ee8543a088ea` | Validate the manual Linux qualification candidate input against the checked-out commit; always produce a red result on invalid candidates |
| `5e804085c69bc481feb999784fd004292d0e28bb` | Temporary attack control: one deliberately broken test (`tools/tests/ci_attack_probe.test.mjs`) |
| `58be2887ab3b03e8a89a26b9bfde4691a6e977f6` | Revert of the temporary broken test |
| `866876d591bc13a41fbba7ecaa37f8982eccf7a8` | macOS Intel LLVM 23 setup from conda-forge because Homebrew no longer ships x86_64 macOS LLVM 23 bottles |

The final tree changes only `.github/workflows/ci.yml`,
`.github/workflows/qualify-linux.yml`, `tools/ci.sh`, `tools/ci_result.mjs`,
`tools/tests/ci_result.test.mjs`, `tools/tests/ci_wiring.test.mjs`,
`docs/v0.1.0/baseline.json`, `docs/v0.1.0/BASELINE.md` and this evidence file.
The temporary attack file is absent from the tree.

## Machine, tools and baseline

Local host: macOS 27.3 (26C60), arm64. Local tools: Rust/Cargo 1.99.1
(58cf8f9c3 / 5f94df478), Homebrew Clang/LLVM/LLD 23.1.8, Node 25.6.1,
Python 3.14.6, CMake 4.3.1, Git 2.53.0. Runner labels frozen in
`baseline.json`: `ubuntu-24.04`, `macos-latest` (macOS 15 ARM64),
`macos-15-intel`, `windows-latest`, `ubuntu-latest`. Actual per-run
`ImageOS`/`ImageVersion`, OS/arch and tool versions are recorded by every
`ci-job-*.json`.

Baseline commands on the clean base commit (exact commands, outputs, log
hashes, direct dependency checksums and lockfile hashes are in
`docs/v0.1.0/baseline.json`):

| Command | Exit | Observed |
| --- | ---: | --- |
| `git rev-parse HEAD` | 0 | `be386d0b9dade3ce6c16d885163c08ee14a66008` |
| `git status --short --branch` | 0 | Clean tree at start |
| `python3 docs/v0.1.0/swarm.py verify --source "$PWD"` | 0 | 177 orders, 45 gates, 28 inherited tickets |
| `cargo build --locked --release -p slime-cli` | 0 | 238 s; compiler SHA-256 `f963b42892e953d00f87da399231cf757da37e487e8b187495eef50245437284` |
| `python3 -B docs/v0.1.0/evidence/0.0.10/check.py "$PWD/target/release/slime" "$PWD"` | 1 (expected) | 7 PASS / 13 FAIL: ownership, HTTP, sort, decimal, JIT and clipboard failures reproduced |
| `SLIME_ENFORCE_TIMING=0 cargo test --locked --workspace --no-fail-fast` | 101 | 992 s; 1,336 passed, 21 failed, 10 ignored across 280 suites, matching the audit totals; every failed name and 11 ignored names/reasons (including Linux-only `cache_peak`) recorded |
| `cargo test --locked --manifest-path crates/slime-wasm/Cargo.toml` | 0 | 58 s; 10 passed, 0 failed, 0 ignored |
| `cargo clippy --locked --workspace --all-targets -- -D warnings` | 101 | 14 s; `slime-mir` reports 3 errors (needless lifetimes / needless range loop) |

Selected scorecard rows A01, A02, A04, A05, A06, A08, A13, A16 and A17 are
recorded verbatim from `docs/v0.1.0/plan.json` with `build_commit` and
`build_compiler_sha256` links to the exact starting build. Stricter inherited
limits are kept in `release_budgets`: AGENTS 2% program slowdown / 1% binary
growth (stricter than the legacy 15% / 25 ms perf guard), specification size
targets, A16 kit/growth/download limits, A08 latency/RSS, A17 feedback/RSS/
ownership limits, and Ticket 07 local qualification evidence. The 0.0.10 audit
source files and hashes are recorded separately and not mixed with the new
local run.

Cost: no compiler/runtime code changed; baseline local build 238 s, workspace
test 992 s, Wasm tests 58 s, clippy 14 s; Linux/macOS Intel conda-forge tool
environment is ~154 MB download (~917 MB on disk) for LLVM/Clang/LLD 23.1.7.

## Proof

### 1. Failing-first regression suite

`node --test tools/tests/ci_result.test.mjs tools/tests/ci_wiring.test.mjs`
- Before implementation (`fbc0aa4e`): **14 tests, 14 failed, 0 passed**, exit 1
  (log SHA-256 `b454d4fb3cf3bb288e0c0b04e8bd079e358118f6c18e0fc3225fc9bde0204938`).
- After implementation (`866876d5` tree): **16 tests, 16 passed, 0 failed**,
  exit 0 (log SHA-256 `e0ee3bd38c9000ac0621e4bd239aa2dbbd37a988f9f2e529490f01263166f2d5`).

### 2. Every injected failure blocks promotion (passing and failing controls)

`tools/ci_result.mjs gate` is tested with a complete exact-commit clean control
(exit 0, result `pass`, all jobs/counts/expected skip listed) and four required
injections (exit 1, result `fail`):

| Injection | Evidence |
| --- | --- |
| One failed job | `gate blocks a failed job and names it with its failed counts`: red job named with its failure reason and failed test name/count |
| One missing result | `gate blocks a missing job result`: missing job named, exit 1 |
| Stale commit | `gate blocks a stale commit reported by one job`: stale list and red job reason include the mismatching commit |
| Unexpected skip | `gate blocks an unexpected skipped test and lists it by name`: `unexpected_skips` names job/test/reason and the summary lists it |

Additional negative controls pass: skipped job (even if its result file says
success, via `needs` context), missing counts, dependency hash mismatch,
unaccounted ignored tests, and result summary/file writing. A Node TAP
pass/skip test verifies test counts and named skips are parsed.

### 3. Real CI triggers and the intentional red/green control

YAML parses for both workflows, `node --check tools/ci_result.mjs` passes,
`bash -n tools/ci.sh` passes, and the branch-filter test checks that the CI
push filter matches `v0.1.0/integration`, `v9.9/integration`, `release/0.1.0`
and `release/v1/candidate` and does not match the R01 work branch.

Observed real GitHub Actions runs on the PR head commits:

- **Reverted clean tree `58be2887`**, run
  https://github.com/robzilla1738/slime/actions/runs/52455522284:
  `CI self-check (linux)` success (05:20:10–05:20:20 UTC),
  `CI self-check (windows)` success (05:20:10–05:20:45),
  `CI self-check (macos-intel)` success (05:23:16–05:23:37);
  `CI self-check (macos-arm64)` remained queued on GitHub's shared macOS
  runner capacity when the run was superseded. Big OS jobs were in progress.
- **Attack commit `5e804085`** (one deliberately broken test), run
  https://github.com/robzilla1738/slime/actions/runs/52455258593:
  `CI self-check (linux)` **failure** and `CI self-check (windows)` **failure**;
  both result artifacts name `deliberately broken system probe` with 1 failed
  test (artifact JSON SHA-256 `07cdb904cd02391d861bf3032d49991686c8f83ef382e2321fb8a8e398513b4d`
  and `c5cb15e9cf8c589dcda11fbbf7df9d1d927a42e334dce5bcd703582e0e86dc90`).
  Local macOS ARM64 `node --test tools/tests/*.test.mjs` also exited 1 with
  the same failed probe (log SHA-256
  `6d25c0ca4c2f5581d92e6d74108f145cdc2ae95a836177f30d122ca8dc9092dd`).
  macOS GitHub self-check jobs were queued on runner capacity when captured.
- **Revert commit `58be2887`** local macOS ARM64 `node --test` exited 0 with
  **16/16 passed** (log SHA-256
  `59af4a2ef8efaa7d8dbcb39f11e743a5103ed42f906b93e2fd958a4a392c7b2d`).
- **Earlier CRLF fix validation `18938063`**, run
  https://github.com/robzilla1738/slime/actions/runs/52454590917:
  `CI self-check (linux)` success and `CI self-check (windows)` success after
  normalizing CRLF; the first Windows run on `51144a24` had failed only the
  workflow-wiring assertions because of CRLF in checked-out YAML (run
  https://github.com/robzilla1738/slime/actions/runs/52454250193).

Full CI on the final code commit `866876d5` was triggered as run
https://github.com/robzilla1738/slime/actions/runs/52457461393, but all its
jobs were still queued behind other agents' active runs on the shared
repository account at the time of writing (GitHub Actions concurrency limit).
That run will execute the full job set: `linux`, `macos-arm64`, `macos-intel`,
`wasm-determinism`, `windows-msvc`, `cross-targets`, `desktop-package`,
`windows-installer-verify`, the four `ci-self-check` jobs and the `promotion`
gate. The promotion job downloads all `ci-job-*` artifacts and writes one
attached `ci-result-<commit>` artifact.

### 4. Result file, missing/skip accounting, and manual Linux qualification

`tools/ci_result.mjs` records per-job JSON with `commit`, `head_commit`,
`github_sha`, `pr_head_sha`, `commit_matches`, `status`, `exit_status`,
runner/image and tool versions, dependency hashes, `counts` (tests passed/
failed/ignored/measured/filtered, node tests, gates, steps, red steps), named
`skipped` tests with reasons, failed test names, failed gates and red steps.
The promotion gate writes `ci-result.json` (JSON + Markdown step summary) naming
the commit, every expected job, its result/counts, red jobs and reasons,
missing jobs, stale jobs, expected/unexpected skips and every skipped test by
name. It fails on failed/skipped/cancelled/missing jobs, stale commit and run
id/attempt, failed tests/gates, missing counts, dependency hash mismatch, and
unexpected/unnamed skips.

Observed real red result artifact from the manual Linux qualification negative
control (wrong candidate `be386d0b` on run
https://github.com/robzilla1738/slime/actions/runs/52455543786):

- `qualify` failed at `Verify the pinned candidate`, then still recorded and
  uploaded its failed job result.
- `finalize` failed at `Gate Linux qualification on every exact-commit job
  result` and uploaded `linux-qualification-result-be386d0b...` (SHA-256
  `ec0d2f58d37b7b49590723259df2809566b4290da02d6c1dafb175bb019719c9`)
  with `result: fail`, stale `qualify` (checked-out `58be2887` != expected
  `be386d0b`) and 8 missing `controls-*` jobs; `qualify.json` SHA-256
  `c9c6f0f920fbffc2723fcf5ec44297e52d9cb831316d888f563c6aeead4bf0d4`.
- No release, tag, publication or deploy was invoked by either workflow.

### 5. Branch checks

Two active repository rulesets require promotion status checks:
`30767639` "R01 integration promotion gate" targets `refs/heads/v0.1.0/integration`
and `refs/heads/v*/integration`, requiring `CI result (promotion gate)` and
`Plan, no nerfs and claims`; `30767648` "R01 release promotion gate" targets
`refs/heads/release/**`, requiring `CI result (promotion gate)`.
`gh api repos/robzilla1738/slime/rules/branches/v0.1.0/integration` confirms the
required status checks apply. Because the starting base is known red, the
repository owner (`robzilla1738`, user id 135086771) is an explicit bypass
actor; non-bypass promotion remains blocked while the gate is red.

### 6. Normal worktree checks preserve existing changes

With pre-existing tracked modifications (the implementation files) and an
untracked sentinel file in the worktree, `bash tools/ci.sh --runtime-only`
ran the normal runtime gates. Pre/post snapshots of all changed files and
`git status` are byte-identical (both snapshot SHA-256
`c9a059d80b86695689c0678bd6cf39bc520e2675db0a403a07958d575ef17c4e`,
`WORKTREE_PRESERVED=yes`). The run exited 1 with 8 passed, 1 failed
(`runtime-native-x11` because the local Mac has no `xvfb-run`; log SHA-256
`56880999a8ed2e0a2a30bc2c609f1f3254fe59b3bd26153245cb30d0ba8996f2`),
and the guard reported no worktree error. `tools/ci.sh` also runs the 21st
gate: the exact-commit result/wiring tests.

## What is still not true / remaining risks

- **Base is intentionally still red:** local baseline has 13 reduced-check
  failures, 21 workspace test failures and 3 strict-clippy errors. Repairs
  R03–R17 own them; all green is the exit condition of R19, not R01.
- **Final full CI result artifact was not yet attached:** run `52457461393`
  on `866876d5` was fully queued by shared GitHub Actions concurrency while
  other agents' runs were active. The trigger, exact-commit checkout, every
  job's recording step and the promotion gate are in that workflow and proven
  by unit tests and the completed self-check/qualification runs; the reviewer
  should let that run finish or rerun it when runner capacity is free.
- **macOS ARM64 full job / self-check on GitHub was queued:** GitHub's shared
  macOS capacity queued those jobs during the observed runs. The exact same
  test files passed on local macOS ARM64 (16/16), and macOS Intel self-check
  passed on GitHub (`58be2887`). The final `macos-15-intel` setup uses
  conda-forge LLVM/Clang/LLD 23.1.7 (Homebrew dropped Intel macOS bottles for
  LLVM 23); ARM64 keeps Homebrew 23.1.8. Tool versions differ slightly by
  host and are recorded per job.
- **ARM64-only retire microbench scripts are not run on macOS Intel:** those
  scripts assert `process.arch == "arm64"`; the Intel job logs the explicit
  not-applicable message for those three checks while running the rest of the
  macOS job. This adds Intel coverage; ARM64 coverage is preserved.
- **No direct push to `v*/integration` or `release/**` was made:** builder
  policy only permits pushing the work branch. The branch filters were tested
  against those refs; existing integration runs and the PR run demonstrate
  GitHub triggering. A reviewer/coordinator merge will confirm the push
  trigger on the integration line.
- **Windows retains the existing job scope:** COFF cartridge/ledger and
  installer verification, not the full Rust workspace suite (unchanged from
  the base). Full job set on Windows means all existing Windows jobs report
  their commit/exit status and the promotion gate covers them.
- **Branch rulesets have an explicit owner bypass** while the starting base
  has known red checks. The four injected gate cases still make the promotion
  check red locally and in tests; promotion blocks non-bypass callers now and
  the bypass should be removed/enforced when R19 is green.
- **Manual full 180-minute Linux qualification campaign was not run:** only
  its pinned-candidate negative control and result artifact were exercised;
  R19 owns full Linux qualification. No publication, release, tag or deploy
  was performed.

## Reproduce

```sh
python3 -B docs/v0.1.0/swarm.py verify --source "$PWD"
node --test --test-reporter=tap tools/tests/*.test.mjs
python3 -c 'import yaml; [yaml.safe_load(open(f)) for f in [".github/workflows/ci.yml",".github/workflows/qualify-linux.yml"]]'
bash -n tools/ci.sh
node --check tools/ci_result.mjs

# Failing-first suite before implementation: 14 tests, 14 fail (see hashes above).
# On a dirty worktree, run a normal check and verify preservation:
bash tools/ci.sh --runtime-only

# Manual Linux qualification pin/result control (wrong candidate is red, no publication):
gh workflow run qualify-linux.yml \
  --ref v0.1.0/work/R01-freeze-the-candidate-and-wire-ci \
  -f candidate=be386d0b9dade3ce6c16d885163c08ee14a66008
```

## Remaining reviewer checks

Run the full CI run for the merged commit on Linux, macOS ARM64, macOS Intel
and Windows; verify the attached `ci-result-<commit>` artifact lists the
commit, every job, every count and every skip; verify the promotion rulesets
block a non-bypass red result; and validate the four injected gate controls
and worktree preservation from a clean clone.
