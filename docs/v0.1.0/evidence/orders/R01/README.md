# R01 · Freeze the candidate and wire CI (review return round)

- **Authors** — `hale`, then `cypress`
- **Status** — revised after the TAP skip report from `elmwood`
- **Base branch:** `v0.1.0/integration` at `be386d0b9dade3ce6c16d885163c08ee14a66008`
- **Work branch:** `v0.1.0/work/R01-freeze-the-candidate-and-wire-ci`
- **Draft PR:** https://github.com/robzilla1738/slime/pull/9
- **Reproducible record:** [baseline.json](../../../baseline.json) and [BASELINE.md](../../../BASELINE.md)

## Commits

| Commit | Purpose |
| --- | --- |
| `be386d0b9dade3ce6c16d885163c08ee14a66008` | Actual v0.1.0/integration base |
| `fbc0aa4eb07354653ca23c0671a2d045df0ac2f2` | First failing-first regression tests (14 tests, all failing before implementation) |
| `51144a245b3eeb787569707236efdb503eac10e3` | Starting baseline, exact-commit job results, promotion gate, macOS Intel/Windows matrix, manual qualification pin, worktree guard |
| `1893806394b0d886aeccc0c333fdab03db15018c` | Normalize Windows CRLF for dependency hashes, log parsing and workflow tests |
| `2decea99eeaa8453fd5e7fe88e63ee8543a088ea` | Validate manual Linux qualification candidate against checked-out commit; always produce red result on invalid candidate |
| `5e804085c69bc481feb999784fd004292d0e28bb` | First attack control (temporary broken test; later reverted) |
| `58be2887ab3b03e8a89a26b9bfde4691a6e977f6` | First revert of temporary broken test |
| `866876d591bc13a41fbba7ecaa37f8982eccf7a8` | macOS Intel LLVM 23 setup from conda-forge (Homebrew no longer ships x86_64 macOS LLVM 23 bottles) |
| `5185131907782448dfe39849a013fa8f0231c6d8` | First evidence record (returned by reviewer) |
| `8963db9b077841ec8d939354b2bff43728764c39` | Failing-first tests for the reviewer findings (20 tests: 4 failed, 16 passed) |
| `47a1cb80a02fe3a66f260801c5d8417ee2504f8d` | Fix gate activity enforcement, indented gate-summary parsing, run cancellation, dependent-job recording, mingw C++ package and baseline/evidence inaccuracies |
| `a7985b99630861b04803fdcf2d7d8a7b9ddb6462` | Second attack control: temporary deliberately broken test for the full run proof |
| `fe48884189ece2de48c5e9c89988f14def7b565c` | Revert of the temporary broken test plus corrected baseline/evidence docs |
| `c583c735` | Adds exact run IDs/results and external-limit evidence; code/test tree is identical to `fe48884189ece2de48c5e9c89988f14def7b565c` except this file |

The submitted tree changes only `.github/workflows/ci.yml`,
`.github/workflows/qualify-linux.yml`, `tools/ci.sh`, `tools/ci_result.mjs`,
`tools/tests/ci_result.test.mjs`, `tools/tests/ci_wiring.test.mjs`,
`docs/v0.1.0/baseline.json`, `docs/v0.1.0/BASELINE.md` and this evidence file.
The temporary attack file is absent.

## Second review return, December 29

After merging integration `93de8585` into the work branch (`7ce1db94`),
I replayed the 12 job files from run 52469990622. With failed counts
credited as passes and steps marked successful in a **synthetic control**
the gate returned 0. It still returned 0 after I set the Linux test and
gate counts to zero and cleared its skips. The single `ci-suite` step
still exited 0. An invalid `NEEDS_JSON` also allowed promotion.

- `8366b9ba` adds three regression tests. On Node 26.15.1 the original
  20 passed and all three new tests failed.
- `eb9898f6` checks per-job minimums, verifies the two macOS steps,
  checks GitHub matrix parents and rejects missing or malformed job
  results while writing a red report. It also fixes the default output
  path when the caller omits `--out`.
- On macOS 27.3.1 arm64, `node --test --test-reporter=tap tools/tests/*.test.mjs`
  passed 23/23 in 2.19 s under Node 24.24.0. The TAP log SHA-256 was
  `4325cf0f7bbc0c1398817ee9fd42e14b79c01230c0997ba753b2884e3d40bac1`.
  Node 26.15.1 also passed 23/23. These changes affect CI only and ship
  no runtime code.
- With the four synthetic self-check totals updated from 20 to 23, the
  normalized control returned 0. Emptying Linux alone returned 1. Its
  report named both missed minimums. The committed test reproduces this
  independently of artifact expiry, including the command-only controls.

## Reviewer findings fixed in this round

1. **Required raised-bar / workflow dependencies.**
   - `desktop-package` installs `g++-mingw-w64-x86-64`; the previous SDL3
     MinGW configure failure (`x86_64-w64-mingw32-g++-posix` missing) is fixed.
     Verified by run `52460827858`: `Desktop packaging` **success**,
     `Windows clean-machine install, launch, and uninstall` **success**.
   - CI concurrency now uses `group: ci-${{ github.workflow }}-${{ github.sha }}`
     and `cancel-in-progress: false`. New commits no longer cancel earlier runs.
   - Dependent jobs (`wasm-determinism`, `windows-installer-verify`) use
     `if: always()`, tolerate missing downloaded artifacts with
     `continue-on-error: true`, and still record/upload their own result. The
     artifact check step in `windows-installer-verify` is itself wrapped in
     `ci_result.mjs run`, so successful jobs have a recorded step.
2. **Adversarial gate hole.** `tools/ci_result.mjs gate` now rejects any job
   whose result has no recorded steps, empty `steps`, invalid steps, step
   counts that do not match the recorded step list, or a success job with no
   passed step. A complete 12-job fixture with one success job carrying zero
   counts and `steps_recorded: 0`, `steps: []` is now red. The failing test
   that reproduced the hole is in `tools/tests/ci_result.test.mjs`.
3. **Adversarial count bug.** `parseLogs` now accepts indented gate summary
   lines (`^[ \t]*\[(PASS|FAIL)\][ \t]+...`) as emitted by real `tools/ci.sh`.
   The new test feeds the real `  [PASS]` / `  [FAIL]` format and checks
   `gates_passed == 1`, `gates_failed == 1`, and the failed gate name. The real
   Linux artifact from run `52460827858` records `gates_passed: 20`,
   `gates_failed: 5` and these failed gate names:
   `rust workspace: cargo test --workspace --no-fail-fast`,
   `rust workspace: cargo clippy --workspace --all-targets -- -D warnings`,
   `streaming JSON: WebAssembly split inputs`,
   `ci: exact-commit result gate and workflow wiring`,
   `runtime-native-x11: tools/measure_native_ladder.sh`.
   It also lists all 11 expected skipped tests by name and reason.
4. **Evidence/baseline inaccuracies.** The frozen `0.0.9` provenance date is
   corrected to the actual commit date **2026-12-28** (`git show -s --format=%cs
   4df2efce`). The `check.py` baseline is corrected everywhere to **7 PASS,
   12 FAIL** (the baseline generator already had `local_check_summary: {passed:
   7, failed: 12}`). A wiring test now asserts both values against
   `baseline.json`, `BASELINE.md` and this evidence file.

### Failing-first proof for this round

`node --test tools/tests/ci_result.test.mjs tools/tests/ci_wiring.test.mjs`
- Before fixes (`8963db9b`): **20 tests, 16 passed, 4 failed** (the four new
  tests fail), log SHA-256
  `0a5aa7768c06120591014f328cd1eb9dc199f19a73dc996dff00a59f9bbedd4d`.
- After fixes (`47a1cb80` tree): **20 tests, 20 passed, 0 failed**, log
  SHA-256 `68421710038685fb5aab16e0625289a2e3b032ef0674b115d0c09ff51baf8860`.

## Machine, tools and baseline

Local host: macOS 27.3 (26C60), arm64. Local tools: Rust/Cargo 1.99.1,
Homebrew Clang/LLVM/LLD 23.1.8, Node 25.6.1, Python 3.14.6, CMake 4.3.1, Git
2.53.0. Runner labels: `ubuntu-24.04`, `macos-latest` (macOS 15 ARM64),
`macos-15-intel`, `windows-latest`, `ubuntu-latest`. Each job records its
actual `ImageOS`/`ImageVersion`, OS/arch and tool versions in its JSON result.

Baseline commands on the clean base commit are recorded with exact commands,
outputs and log SHA-256 in `docs/v0.1.0/baseline.json`:

| Command | Exit | Observed |
| --- | ---: | --- |
| `git rev-parse HEAD` | 0 | `be386d0b9dade3ce6c16d885163c08ee14a66008` |
| `git status --short --branch` | 0 | Clean tree at start |
| `python3 docs/v0.1.0/swarm.py verify --source "$PWD"` | 0 | 177 orders, 45 gates, 28 inherited tickets |
| `cargo build --locked --release -p slime-cli` | 0 | 238 s; compiler SHA-256 `f963b42892e953d00f87da399231cf757da37e487e8b187495eef50245437284` |
| `python3 -B docs/v0.1.0/evidence/0.0.10/check.py "$PWD/target/release/slime" "$PWD"` | 1 (expected) | **7 PASS, 12 FAIL**: ownership, HTTP, sort, decimal, JIT and clipboard failures reproduced |
| `SLIME_ENFORCE_TIMING=0 cargo test --locked --workspace --no-fail-fast` | 101 | 992 s; 1,336 passed, 21 failed, 10 ignored across 280 suites; every failed and 11 ignored names/reasons (including Linux-only `cache_peak`) recorded |
| `cargo test --locked --manifest-path crates/slime-wasm/Cargo.toml` | 0 | 58 s; 10 passed, 0 failed, 0 ignored |
| `cargo clippy --locked --workspace --all-targets -- -D warnings` | 101 | 14 s; `slime-mir` reports 3 errors |

Selected scorecard rows A01, A02, A04, A05, A06, A08, A13, A16, A17 are kept
verbatim from `docs/v0.1.0/plan.json` with `build_commit` and
`build_compiler_sha256` links. Stricter inherited limits are kept in
`release_budgets` (AGENTS 2%/1% limits beating the legacy 15%/25 ms perf guard,
specification size targets, A16 kit/growth/download limits, A08 RSS/latency,
A17 feedback/RSS/ownership, Ticket 07 local qualification evidence). The
0.0.10 audit files are preserved separately from the new local run.

## Proof

### Gate controls

All gate tests pass (12/12 in `ci_result.test.mjs`): clean exact-commit control
passes; failed job, missing result, stale commit, unexpected skip, skipped job,
missing counts, dependency hash mismatch, a success job with no recorded steps
and the indented real-format gate summary all behave as required. The promotion
gate also fails on inconsistent step totals and failed steps; the result file
lists every job, counts, red reasons, missing/stale jobs and every skipped test
by name.

### Completed GitHub runs

I downloaded the final `ci-result-<commit>/ci-result.json` artifact for each
run. All three correctly blocked promotion. Each row has zero stale results.

| Run and commit | Passed | Red | Missing | Self-check result |
| --- | ---: | ---: | --- | --- |
| [Injected failure](https://github.com/robzilla1738/slime/actions/runs/52460827858) `a7985b99` | 4 | 7 | `macos-arm64` | All four platforms named the deliberately broken system probe, each with 20 passes and one failure |
| [Probe reverted](https://github.com/robzilla1738/slime/actions/runs/52466223584) `fe488841` | 7 | 4 | `ci-self-check-macos-arm64` | Linux, Intel macOS and Windows passed 20/20 |
| [Complete result](https://github.com/robzilla1738/slime/actions/runs/52469990622) `c583c735` | 8 | 4 | None | All four passed 20/20, including Apple silicon |

GitHub cancelled [the first missing job](https://github.com/robzilla1738/slime/actions/runs/52460827858/job/162289053521)
and [the second](https://github.com/robzilla1738/slime/actions/runs/52466223584/job/162306774413)
when hosted runners failed to acquire them. The third run supplies the
Apple silicon revert control. `git diff --name-only fe488841 c583c735`
shows only this README. In `ci-result-c583c735a2890044e2ef05175b2a1c6a0b03c96f`
all 12 jobs reported on that revision. Linux and both macOS jobs failed
tests. [Wasm comparison](https://github.com/robzilla1738/slime/actions/runs/52469990622/job/162454395905)
failed to open `wasm-linux/preview.log` because the failed Linux job did
not supply the artifact. The report lists 4,180 passes, 69 failures, 31
expected skips by name and zero unexpected skips.

The three result files had these SHA-256 hashes in table order.

```text
9cfe6bedc8175f8198978292fbfb97101c88665bee658ac2ea0b2f90c1fc0658
3ef98b092a3ace5162aa50b793d68c6a5a0e1980c273fb29635a0d1a2fb27512
5e9f048c50620c8c06a209354e638da71569127479a38e6c2d45c44a5239f99e
```

- Local macOS ARM64 control on the same trees: the attack tree failed
  `node --test tools/tests/*.test.mjs` (21 tests, 1 failed: deliberately broken
  system probe; log SHA-256
  `c231854175708d2c89c89aa8042dbd8d96fc50ac0c96f6412f6e213963a6fbdd`);
  the reverted tree passed 20/20 (`node --test tools/tests/ci_result.test.mjs
  tools/tests/ci_wiring.test.mjs`, log SHA-256
  `68421710038685fb5aab16e0625289a2e3b032ef0674b115d0c09ff51baf8860`).
- Earlier completed GitHub evidence on macOS Intel self-check (`58be2887`, run
  https://github.com/robzilla1738/slime/actions/runs/52455522284) showed
  `CI self-check (macos-intel)` success; the same test suite failed on attack
  runs on Linux/Windows and passes locally on macOS ARM64.

### Result file, promotion gate, and manual qualification

`tools/ci_result.mjs` per job records commit/checked-out commit/PR head,
`commit_matches`, run id/attempt, status/exit status, runner/image/tool
versions, dependency hashes, counts, steps, red steps, failed test/gate names
and named skips with reasons. `gate` writes one JSON + Markdown summary naming
the commit, every job, counts, red/missing/stale jobs, reasons and every
skipped test; it fails on failed/skipped/cancelled/missing jobs, stale commit
or run id, failed tests/gates, missing/inconsistent counts/steps, no recorded
steps, dependency mismatch, and unexpected/unnamed skips.

Manual Linux qualification negative control (wrong candidate `be386d0b` on
`58be2887`, run https://github.com/robzilla1738/slime/actions/runs/52455543786):
`qualify` failed at `Verify the pinned candidate` and still recorded its failed
job result; `finalize` failed at the gate and uploaded
`linux-qualification-result-be386d0b...` (SHA-256
`ec0d2f58d37b7b49590723259df2809566b4290da02d6c1dafb175bb019719c9`)
with `result: fail`, stale `qualify` and 8 missing controls. No publication,
release, tag or deploy was invoked.

### Branch checks

Active repository rulesets `30767639` (integration: requires
`CI result (promotion gate)` and `Plan, no nerfs and claims`) and `30767648`
(release/** : requires `CI result (promotion gate)`). `gh api
repos/robzilla1738/slime/rules/branches/v0.1.0/integration` confirms the rules
apply. Owner `robzilla1738` (user id 135086771) is an explicit bypass actor
while the starting base is known red; non-bypass promotion is blocked when the
gate is red.

### Worktree preservation

With pre-existing tracked edits and an untracked sentinel, `bash tools/ci.sh
--runtime-only` preserved every byte (pre/post snapshot SHA-256
`c9a059d80b86695689c0678bd6cf39bc520e2675db0a403a07958d575ef17c4e`,
`WORKTREE_PRESERVED=yes`); exit 1 with 8 passed and only the local-Mac
`runtime-native-x11` failure due to missing `xvfb-run` (log SHA-256
`56880999a8ed2e0a2a30bc2c609f1f3254fe59b3bd26153245cb30d0ba8996f2`).
`tools/ci.sh` also runs the 21st gate for the result/wiring tests.

## What is still not true / remaining risks

- **Base is intentionally red:** 12 reduced-check failures (of 19 checks), 21
  workspace test failures and 3 strict-clippy errors remain; R03–R17 own them,
  all green is the exit condition of R19.
- **macOS Intel toolchain:** uses conda-forge LLVM/Clang/LLD 23.1.7 because
  Homebrew no longer ships x86_64 macOS LLVM 23 bottles; ARM64 keeps Homebrew
  23.1.8. ARM64-only retire microbench scripts explicitly log not-applicable
  on Intel; ARM64 coverage is preserved.
- **No direct push to `v*/integration` or `release/**` was made by the
  builder;** filters are tested and PR runs demonstrate GitHub triggering.
- **Rulesets have owner bypass** while the base is red; remove/enforce when
  R19 is green. Windows job retains existing COFF/installer scope. Full
  manual 180-minute Linux qualification is R19. No publication/tag/release.

## Reproduce

```sh
python3 -B docs/v0.1.0/swarm.py verify --source "$PWD"
node --test --test-reporter=tap tools/tests/*.test.mjs
python3 -c 'import yaml; [yaml.safe_load(open(f)) for f in [".github/workflows/ci.yml",".github/workflows/qualify-linux.yml"]]'
bash -n tools/ci.sh
node --check tools/ci_result.mjs
bash tools/ci.sh --runtime-only   # on a dirty worktree; verify preservation
gh run download 52469990622 --pattern 'ci-job-*' --dir target/r01/jobs
node tools/ci_result.mjs gate --dir target/r01/jobs --baseline docs/v0.1.0/baseline.json --commit c583c735a2890044e2ef05175b2a1c6a0b03c96f --run-id 52469990622 --run-attempt 1 --out target/r01/replay.json
```

## Nested and reasonless skips

Independent test `062d8529a56211fe7d295e9e4e1ea347cc29d7d7` exercises the actual
Node TAP producer, recorder and promotion gate. Running
`node --test --test-reporter=tap tools/tests/ci_tap_skips.test.mjs` failed
because neither of the two ignored tests was named. The gate stayed red.

At `f3a770eb14123d4bf3025dee6d08f5c0cfbe1a54` both names and the one reason
survive. The gate still rejects both skips. Each TAP occurrence is recorded,
including repeated names in different suites. All four self-check job floors
increase to 24. Replayed the normalized 12-job control above with 24 self-checks.
All 12 passed. Zeroing only Linux's counts rejected it for both thresholds.

On Apple silicon macOS, `node --test --test-reporter=tap tools/tests/*.test.mjs`
passed 24 of 24 with no skips on both versions. The script grew 14 bytes.
The earlier full local gate on `eb9898f6` exposed the inherited R06 executable
fixture failure and specialization, database and benchmark failures.
These results cover CI reporting only. Full qualification remains with R19.

| Node | Elapsed | TAP SHA-256 |
| --- | ---: | --- |
| 24.24.0 | 2.444 s | 145fb29466ddb43b4a2c4b7060716555098e25360ae976b1f2e59f09f2f43bb1 |
| 26.15.1 | 2.779 s | 20be3d2d3af8f91b3ff175e4d6bdb2a9e0acdb28af8f6b38be1d184493336b84 |
