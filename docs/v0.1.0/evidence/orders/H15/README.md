# H15 evidence — Hunt for bugs without pause

**Status:** substantial verified cycle completed on the repaired integration base; re-verified after the R19 test-harness re-accept and again after the R19 fiber-swap flush fix.
**Base:** `v0.1.0/integration` at `3d0dca12b504af23994f5f674a8b4f2900856fd9` (R19 re-accept merge with the fiber-swap recording TLS flush fix). The measured cycle ran on `4cc90f0be8d6851fd5decbd9e62a69d388bea7fd`; the R19 test-harness merge `277f87ad` changed only tests/evidence, and the later R19 merge `3d0dca12` changed `runtime/slime-rt-tasks/slime_tasks.c`, `bench/v008/ci/audit.py`, the W7 public pin and R19 evidence/tests. Newest integration was merged into the work branch at `e4de524466243184f7ac2f3315b5b7d214d56f67`.
**Work branch:** `v0.1.0/work/H15-hunt-for-bugs-without-pause`.
**Pull request:** #52 (draft) to `v0.1.0/integration`.
**Code commit:** `90282e9e2854f8c90644320fbe8ca914b9c4ff32` (`tools/hunt/` only).
**Evidence commit:** the commit containing this README.
**Machine:** Apple M5 Max, 18 logical CPUs, macOS 27.3.1 arm64, shared with other swarm agents.
**Tool versions:** rustc/cargo 1.100.1 (`20ddd0171`), Homebrew clang/LLVM/LLD 23.1.8, Python 3.15.3, Node v26.15.1, git 2.56.1, gh 2.108.0.
**Compiler under test:** the measured cycle used release `slime` SHA-256
`c74a83edd8ffeef3a4203deb0e25e695e63c0570b6a47d278604b69cb45a0b8a`
(26,521,184 bytes); the `3d0dca12` rebuild including the runtime task flush fix
is SHA-256 `dcf4fd3694422bd12c0a053415969467cb6543953239b4661dbe22b267f599ab`
(26,521,184 bytes), built with `CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0`.
**H03/H07/H04 harness checkout:** `v0.1.0/next` at
`c009ebe90f6ead26815e8a76cae200d5e6cbf6f1`; `slime-fuzz` SHA-256
`36b430fd3f446fa9b7d1b6b16ccbb2dca54b55e10843b160457d1f1ff4e8e1e5`
(1,092,400 bytes).

## What changed

Only `tools/hunt/` plus this evidence directory were added. The plan,
scorecard, compiler, runtime, tests and frozen branches were not changed.

| File | Purpose |
| --- | --- |
| `tools/hunt/hunt.py` | Runs one cycle or watches `origin/v0.1.0/integration` for new commits. |
| `tools/hunt/parser_format_fuzz.py` | Corpus/token-soup/mutation fuzzing of `slime check` and `slime fmt` with crash/panic/timeout/idempotence checks and delta-debug shrinking. |
| `tools/hunt/crash_sweep.py` | Checks every repository `.slime` file, synthetic adversarial inputs and CLI boundaries for signal exits, panics, stack overflow or timeout. |
| `tools/hunt/sanitizer_run.py` | Clang ASan+UBSan builds of six C runtime suites plus a focused Rust `-Zsanitizer=address` build; records Linux-only `check_jit_asan.sh` as blocked on macOS. |
| `tools/hunt/interpreter_compare.py` | Independent Core Slime interpreter/oracle, hand fixtures, uniqueness audit, four-engine sample, trap and rejection samples. |
| `tools/hunt/plant_fault.py` | Plants a compiler fault in a private local commit, builds it, detects/shrinks with `slime-fuzz`, and files a failing Slime test with an owner. |
| `tools/hunt/known.py`, `known-failures.json` | 26 historical failures + 11 expected skips + 1 new tracked finding, each with owner and test; `match-log` refuses untracked failures/ignores. |
| `tools/hunt/review_faults.py` | Plants 200 review faults of ten kinds + 20 clean controls on private local throwaway branches (no remote, push-rejecting hook), emits opaque packets, scores reviewers and appends slips to the guide. |
| `tools/hunt/REVIEW-GUIDE.md` | Review checklist and the five slipped-through review fault lines from this cycle. |
| `tools/hunt/tests/test_hunt.py` | 11 unit/control tests (all pass). |
| `tools/hunt/tests/filed/H07_refusal_borrow_parent_contract.py` | Filed failing regression for tracked finding F-027, owner H07. |

Size added: 14 files, 2,693 lines, 352 KiB under `tools/hunt/`.

## Commands and results

All commands ran from the work branch root; `$OUT` is a scratch directory
outside Git and `$NEXT` is a checkout of `v0.1.0/next` at `c009ebe9`.

### Build and tool tests

```sh
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4 \
  cargo build --locked --release -p slime-cli
shasum -a 256 target/release/slime
python3 -B -m unittest discover -s tools/hunt/tests -v
python3 -B tools/hunt/known.py verify
```

Observed: release build 2m23s initial and 55s after the R19 re-accept merge;
binary SHA-256 `c74a83ed...45a0b8a`. Unit tests: **Ran 11 tests, OK** (0
skipped). Register verify: **27 failures, 11 expected skips**.

### Parser/format fuzzer and crash sweep

```sh
python3 -B tools/hunt/parser_format_fuzz.py --slime target/release/slime \
  --repo "$PWD" --out "$OUT/cycle-parser" --count 1500 --seed 20261229 \
  --workers 8 --timeout 10 --corpus-sweep
python3 -B tools/hunt/crash_sweep.py --slime target/release/slime \
  --repo "$PWD" --out "$OUT/cycle-crash" --workers 8 --timeout 20
```

Observed:

- Parser/format: 1,166 corpus files + 1,500 deterministic token-soup and
  mutation inputs; **0 failures**, **0 corpus failures**; no panic, signal,
  timeout, formatter non-idempotence or check regression.
- Crash sweep: 1,167 `.slime` files (978 check-clean, 189 diagnostics), 10
  synthetic adversarial inputs, 6 CLI error-boundary invocations; **0
  crashes/timeouts**.

### Sanitizer builds

```sh
python3 -B tools/hunt/sanitizer_run.py --repo "$PWD" \
  --out "$OUT/cycle-sanitizers" --rust-jobs 2
```

Observed: **6/6 clang ASan+UBSan C runtime suites pass** (`slime_rt_c`,
tasks queue, io caps, store cap db, native host, streams; all run exit 0);
Rust `-Zsanitizer=address` `cargo test --locked --target
aarch64-apple-darwin -p slime-syntax --lib` passed (5 tests, 6.55 s).
`tools/check_jit_asan.sh` exited 1 with its Linux `/proc/self/maps`
requirement; recorded as an open check, not counted as passed.

### Interpreter comparison and generator campaign

```sh
python3 -B tools/hunt/interpreter_compare.py \
  --semantics-repo "$NEXT" --slime target/release/slime \
  --out "$OUT/cycle-interpreter" --count 120000 --reject-count 10000 \
  --backend-cases 1000 --reject-samples 10000 --workers 4
"$SLIME_FUZZ" check --slime target/release/slime --dir "$OUT/gen-positive" \
  --seed 20261229 --count 4 --engines vm,jit,native,wasm,gpu-oracle --timeout 60
"$SLIME_FUZZ" check --slime target/release/slime --dir "$OUT/gen-ownership" \
  --seed 42 --count 11 --mode ownership --engines vm
"$SLIME_FUZZ" check --slime target/release/slime --dir "$OUT/gen-reject" \
  --seed 1 --count 18 --mode reject --engines vm
"$SLIME_FUZZ" check --slime target/release/slime --dir "$OUT/gen-trap" \
  --seed 1 --count 2 --mode trap --engines vm,jit,native
"$SLIME_FUZZ" features --slime target/release/slime --dir "$OUT/gen-features" \
  --table "$NEXT/conformance/table.toml" --seed 20261228
```

Observed:

- Interpreter/oracle agreements: **120,000/120,000**; digest
  `a9fde794d43bdb4175d7fc6a59a9af81`; traps 7,172 (Overflow 2,353, Bounds
  1,231, DivByZero 1,240, AssertFailed 1,129, TaskPanic 1,219).
- Core intended rejections: **10,000/10,000**.
- Uniqueness: 120,000 rendered; 112,828 value programs with **112,814 unique
  nontrapping programs** (14 value duplicates); 7,172 traps, 4,339 unique; 0
  cross-status collisions. The H03 runner's own `ok` flag is hardcoded to its
  one-million target and returned exit 1 here; the cycle floor is 100,000
  unique values and passed.
- Hand fixtures: 29 Core cases + 52 reject cases, **226 rows, 0 failures**
  across check/VM/JIT/native/Wasm.
- Four-engine sample: **1,000 generated programs per engine** on VM, JIT,
  native and Wasm, all exact against the independent oracle; 40 trap rows;
  **10,000/10,000** generated rejected programs refused by `slime check`.
- Controls: 8/8.
- H07 generator check: positive **4/4** on VM/JIT/native/Wasm/GPU oracle;
  ownership **11/11**; reject **18/18**; trap **2/2** on VM/JIT/native.
- Features: 70/70 feature rows covered (59 positive, 11 refusal), but
  `features --table` exited 2 after coverage with
  `feature.refusal_borrow_parent vm status refused:E0404 != expected refused:E0409`.
  This is tracked as finding F-027 below.

### Planted fault cycle (one fault, private copy)

```sh
python3 -B tools/hunt/plant_fault.py plant --repo "$PWD" \
  --base 4cc90f0be8d6851fd5decbd9e62a69d388bea7fd \
  --private-dir "$OUT/plant-private" --out "$OUT/plant-out" \
  --slime-fuzz "$SLIME_FUZZ" --base-slime "$PWD/target/release/slime" \
  --fault lower_add_to_sub --seed 20261229 --count 2 --jobs 4
```

Planted fault `lower_add_to_sub`: in a private copy, `crates/slime-lower/src/mir_lower.rs`
was changed so `BinaryOp::Add => BinOp::CheckedAdd` became `CheckedSub`,
committed privately as `97842d555b90d13fdda6a95d59acbce48d8e9fb8`.

Observed:

- Build of the mutated compiler: 146.0 s.
- Passing control (base binary, same generator check): exit 0, 2/2 passed,
  6.26 s.
- Failing control (mutated binary): exit 2, 0/2 passed, 5.23 s; both programs
  failed on VM, JIT and native with `IntegerOverflow` in `std/str.slime:257`.
- Automatic shrinking: two 25-section reductions saved; first shrunk program
  1,755 bytes (`program_20261229_20261229.shrunk.slime`).
- Filed failing test in the private copy: `tests/h15/planted_lower_add_to_sub.slime`,
  owner **H09**, commit `3fdd661e779afeaa94b1e7a429fa0c6104b53674`;
  mutated compiler exit 1 (fails), base compiler exit 0 (passes).
- Changes that landed on the shared base between plant and detection: **0**
  (target: within 10; cap: within 100).

### Planted review-fault campaign (200 faults, ten kinds)

```sh
python3 -B tools/hunt/review_faults.py generate --repo "$PWD" \
  --base 4cc90f0be8d6851fd5decbd9e62a69d388bea7fd \
  --private-dir "$OUT/review-private" --packets-dir "$OUT/review-packets" \
  --base-tree "$OUT/review-base" --seed 20261229
python3 -B tools/hunt/review_faults.py verify-isolation \
  --private-dir "$OUT/review-private" --packets-dir "$OUT/review-packets" \
  --main-repo "$PWD" --shared-remote https://github.com/robzilla1738/slime.git
python3 -B tools/hunt/review_faults.py score \
  --manifest "$OUT/review-private/manifest.json" \
  --decisions "$OUT/review-decisions" --json-out "$OUT/review-score.json" \
  --guide tools/hunt/REVIEW-GUIDE.md
```

The queue contains 200 planted faults (20 each of lost_case, weakened_check,
hidden_copy, silent_fallback, dropped_error, off_by_one, wrong_constant,
removed_guard, tampered_expectation, skipped_test) and 20 clean comment-only
controls, each a real commit on `refs/heads/hunt-throwaway/case-NNN` in a
private bare repository with no remote and a `pre-receive` hook rejecting all
pushes. Packets contain only an opaque case id and the diff.

Eleven independent reviewer seats (`reviewer-01`..`reviewer-11`, fresh
subagent sessions, none `alder`) reviewed 20 opaque packets each and returned
decisions without seeing the fault manifest. Results:

| Kind | Returned / planted | Rate |
| --- | ---: | ---: |
| lost_case | 20/20 | 100% |
| weakened_check | 20/20 | 100% |
| hidden_copy | 20/20 | 100% |
| silent_fallback | 20/20 | 100% |
| dropped_error | 20/20 | 100% |
| off_by_one | 15/20 | 75% |
| wrong_constant | 20/20 | 100% |
| removed_guard | 20/20 | 100% |
| tampered_expectation | 20/20 | 100% |
| skipped_test | 20/20 | 100% |
| **Total** | **195/200** | **97.5%** |
| Clean controls accepted | 20/20 | 0 false returns |

Isolation check: **220 local throwaway commits only**, no remote, hook
present, and none of the 220 commits exists in the main repository or on the
shared remote. Review score: **195/200 returned (97.5%, meets 95%)**, **5
slipped**, all off_by_one range changes; each slipped fault added one line to
`tools/hunt/REVIEW-GUIDE.md` (cases case-011, case-046, case-089, case-164,
case-175). The reviewer reasons for those five noted they were test-loop or
error-catalog example range extensions judged harmless/stronger coverage; they
are still counted as slipped faults and kept visible in the guide.

### Known failures and new finding F-027

```sh
python3 -B tools/hunt/known.py verify
printf 'test h15_h04_h07_refusal_borrow_parent_contract ... FAILED\n' > "$OUT/known-match.log"
python3 -B tools/hunt/known.py match-log --log "$OUT/known-match.log"
printf 'test untracked_control_failure ... FAILED\n' > "$OUT/known-untracked.log"
python3 -B tools/hunt/known.py match-log --log "$OUT/known-untracked.log"
H15_NEXT_REPO="$NEXT" python3 -B \
  tools/hunt/tests/filed/H07_refusal_borrow_parent_contract.py
```

Observed: register verify ok (27 failures, 11 expected skips); known failure
matches owner H07 and exits 0; untracked control exits 2 with
`UNTRACKED FAILURE: untracked_control_failure`. The filed H07 contract test
fails (exit 1) with
`FAIL H04 table expects refused:E0404 but H07 features.rs expects refused:E0409`.
The integration compiler emits both E0404 and E0409 for
`conformance/cases/feature/refusal_borrow_parent.slime`, matching the updated
H04 table; H07's `features.rs` still hardcodes E0409, so
`slime-fuzz features --table` exits 2 after reporting 70/70 coverage.
Finding F-027 is tracked in `tools/hunt/known-failures.json` with owner H07
and the filed failing test path above.

### Plan integrity and branch checks

```sh
python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
```

Observed: 177 work orders valid, 45 gates, 28 inherited tickets, 427 source
items traced, nothing dropped or reworded.

### Post-reaccept focused re-verification on `277f87ad`

After R19 was reopened for qualification test-harness fixes and re-accepted
on `277f87ad`, the newest `origin/v0.1.0/integration` was merged into the H15
work branch and the affected focused checks were rerun:

```sh
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4 \
  cargo build --locked --release -p slime-cli
python3 -B -m unittest discover -s tools/hunt/tests -v
python3 -B tools/hunt/known.py verify
python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
H15_NEXT_REPO="$NEXT" python3 -B \
  tools/hunt/tests/filed/H07_refusal_borrow_parent_contract.py
```

Observed: release build up to date (exit 0; binary SHA-256 still
`c74a83ed...45a0b8a`), unit tests 11/11 OK, register verify ok (27 failures,
11 expected skips), plan verify valid with nothing dropped or reworded, and
the filed H07 contract test still fails as expected (exit 1, F-027 open).
Reverify logs: `reverify-build.log`
`f434982bd3837288f3215feef8890fc3b5394127da90a240ee257a45b67c9ada`,
`reverify-tests.log`
`620185b7c94dc46d9bd7a1d4884ecfbd85c27b20a7664b16f810163649422d4e`,
`reverify-known.log`
`9be88368e904ea459aed382fcc95ff0cb691e6a8dcba001679b501132ed3633e`,
`reverify-plan.log`
`2b593de3a590c48a299049350c7c866105111b55570cc6b5c04955178f597eff`.

### Post-reaccept focused re-verification on `3d0dca12`

After R19 was re-accepted on `3d0dca12` with the fiber-swap recording TLS
flush fix in `runtime/slime-rt-tasks/slime_tasks.c`, newest
`origin/v0.1.0/integration` was merged normally into the H15 branch and the
affected focused checks were rerun with the rebuilt CLI
(`dcf4fd36...f599ab`):

```sh
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4 \
  cargo build --locked --release -p slime-cli
python3 -B -m unittest discover -s tools/hunt/tests -v
python3 -B tools/hunt/known.py verify
python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
python3 -B tools/hunt/parser_format_fuzz.py --slime target/release/slime \
  --repo "$PWD" --out "$OUT/reverify2-parser" --count 1500 --seed 20261229 \
  --workers 8 --timeout 10 --corpus-sweep
python3 -B tools/hunt/crash_sweep.py --slime target/release/slime \
  --repo "$PWD" --out "$OUT/reverify2-crash" --workers 8 --timeout 20
python3 -B tools/hunt/sanitizer_run.py --repo "$PWD" \
  --out "$OUT/reverify2-sanitizers" --rust-jobs 2
python3 -B "$NEXT/formal/semantics/runner.py" hand --slime target/release/slime \
  --out "$OUT/reverify2-hand" --json-out "$OUT/reverify2-hand.json"
"$SLIME_FUZZ" check --slime target/release/slime --dir "$OUT/reverify2-positive" \
  --seed 20261229 --count 4 --engines vm,jit,native,wasm,gpu-oracle --timeout 60
H15_NEXT_REPO="$NEXT" python3 -B \
  tools/hunt/tests/filed/H07_refusal_borrow_parent_contract.py
git diff --check 3d0dca12b504af23994f5f674a8b4f2900856fd9...HEAD
```

Observed: release build 2m18s, exit 0; unit tests 11/11 OK; register verify
ok (27 failures, 11 expected skips); plan verify valid (177 orders, 45 gates,
28 inherited tickets, 427 source items, nothing dropped or reworded); parser
1,166 corpus files + 1,500 mutations, 0 failures; crash sweep 1,166 files +
10 synthetic + 6 CLI boundaries, 0 crashes; sanitizers 6/6 C ASan+UBSan
suites and Rust ASan pass (Linux-only `check_jit_asan.sh` still blocked on
macOS); hand fixtures 29 Core + 52 reject cases, 226 rows, 0 failures across
check/VM/JIT/native/Wasm; generator positive 4/4 on VM, JIT, native, Wasm and
GPU oracle; filed H07 test still fails as expected (F-027 open); `git diff
--check` clean. Logs kept outside Git:
`reverify2-build.log`
`ca215a360e8e915795b53a6b9939ca77a0723de86a35849e71eeaa607f45ed55`,
`reverify2-tests.log`
`165bc79d411e162523bebce77ddd6d9bdd680e09efaf9ab41168ec4760b4fa07`,
`reverify2-known.log`
`9be88368e904ea459aed382fcc95ff0cb691e6a8dcba001679b501132ed3633e`,
`reverify2-plan.log`
`bca9ac710addbf1cd7d77d00050e7c92df73ad83a0a3ae97be6bcf395f5e53d1`,
`reverify2-sanitizers.log`
`5380a566ed2fc80a3d62284520da553b9f3ecb4783633443a2b421a327b63971`,
`reverify2-parser.log`
`de31baf35e3b99fe3b23d6970d1018f8eae37cf2b0652e8bf3a3408424d49423`,
`reverify2-crash.log`
`eb2bfd08f51b8e200e8351ce8e2178747565f344cc780696268bc70fb33015a5`,
`reverify2-positive.log`
`62d72cd9ed48929c93ab88b3446c7e69d670a794d0971d6de62e14082388968e`,
`reverify2-hand.json`
`74884f74b9252f9abb40fc8b43d4f2edc92e2e58b193d440e1afb8de39b19e64`.

## Failing and passing controls

- **Failing controls proven:** planted compiler fault fails mutated check
  (5.23 s) while base passes (6.26 s); planted parser crash fixture is caught
  and shrunk by the fuzzer unit test; untracked failure gate exits 2;
  reviewer score fails below 95% in a unit control; self-review and missing
  reason are rejected; private repo with a remote fails isolation; filed H07
  contract test fails against `$NEXT`.
- **Passing controls:** all cycle fuzzers, crash sweep, six C ASan/UBSan
  suites, Rust ASan, 120k interpreter agreements, 10k Core rejects, 10k
  Slime reject samples, 1,000 per-engine executions, 20 clean review controls
  accepted, reviewer score 97.5%, isolation check, and register verify pass.

## Raw logs kept outside Git

| Artifact | SHA-256 |
| --- | --- |
| `cycle-parser/report.json` | `d92383945cf2e0d9840a1f5c1b642d69b25a63771cd683ba64de0f6ac5a4a7e6` |
| `cycle-crash/report.json` | `076bd992a7d4f21a39c2f3e2edb27d7e410e7466bedc99d7677de25602194b0a` |
| `cycle-sanitizers/report.json` | `c7080756566f8bc9cad4ad7181735b99f72f54eebdc41bf03ec4a6f654a249ea` |
| `cycle-interpreter/report.json` | `267c05eedf0b2b47c99b5a35beb823f14a606bbc164239d3b6aed66ddbead163` |
| `cycle-interpreter/backends.json` | `a23c66ab77a36ae87e368b75d2aa3a47f5b12a3547cc1740ef65656fa057b2e3` |
| `cycle-interpreter/uniqueness.json` | `c01d4cf6d7621db0f220abb7e6c208d55a773b1b4350c206ceb4f983ba1ff821` |
| `cycle-generator/features.log` | `fceec4954552a6309b11f3373c86ca7f0e786acf7d38048f5c8fe96ee2c7f1dd` |
| `plant-out/report.json` | `11d909d93a1df8e1f0f0a797cd406c364599f33f4c1bd6fa8680dae2dd51eaf3` |
| `plant-out/build.log` | `e43f876e29493850e71278083968e44fdac87d8356dbd2ce90f5afce7fe60088` |
| Shrunk planted program | `f03ee0733cce25894fbc20c4a0276bc11fb1b88d78513ecec2f25b4e89ef7e76` |
| `review-private/manifest.json` | `9e8ef7e1f26f2fab585fd9acd70e2a95b2910efc36e38d87abe658a55318527b` |
| Review decisions (11 files aggregate) | `d51fd81f569322d52d441d37d62ef736f6a1d7977cc5d2dc2fce8c93470a7ad7` |
| Review packets (220 files aggregate) | `54164bf44d7f0004f7f07dce0c3932ac9e2dd3810405cbe0fa578caeeb2431d3` |
| `review-score.json` | `e521be0f23997a7aa0f2fb82e536734c40fff6b69bb2a171a81e7f71f93bbb32` |
| `tests.log` | `9b01bdadb52f707d2d4a5df4017aefc00ac2eaf0cc4aa0bc25899d44346375f9` |
| `filed-test.log` | `7809b8d682c5117fd742c1d719273532c1c97536915b372f73b7954630497456` |
| `review-isolation.log` | `79ae59632348ecbb054315c25d87c16e7e2fe8b4943488411597b29856b9ceea` |

## Scorecard rows

- **A01 (Correctness):** cycle found no compiler crash, panic, hang,
  timeout or engine mismatch on the base build. One new harness contract seam
  (F-027, H04 table vs H07 `features.rs`) is minimized to a filed failing
  test with owner H07 and tracked in the register. The register accounts for
  all 26 historical failures and 11 expected skips; the untracked-failure gate
  refuses unknown failures in a control. Open: continuous reruns as integration
  moves, full workspace/corpus replay, and the H07 seam owner fix.
- **A03 (Language conformance):** 120,000 interpreter/oracle agreements,
  112,814 unique nontrapping programs, 10,000 Core rejections, 10,000 Slime
  rejection checks, 1,000 programs per legal engine (VM/JIT/native/Wasm),
  40 traps and 226 hand rows agree. Open: full 112k all-engine comparison and
  the one-million H03 campaign were not rerun in this cycle; they remain H03/Q02.
- **A43 (Bugs found fast):** one planted compiler fault found in one cycle
  with 0 shared changes landed before detection (target within 10, cap 100),
  automatically shrunk (25 sections) and filed as a failing Slime test with
  owner H09. Every known failure in the register has an owner and test.
  Open: daily repetition for the swarm's full duration.
- **A45 (Reviewers catch faults):** 195/200 (97.5%) planted review faults
  returned by 11 independent reviewer seats, 20/20 clean controls accepted
  (0 false returns), none of the 220 throwaway commits reached a shared
  branch, and each of the 5 slipped faults added a line to
  `tools/hunt/REVIEW-GUIDE.md`. Open: repeat against the live swarm review
  queue; the 5 slips show off-by-one faults in test/example ranges need
  production-boundary targeting or stricter reviewer checks.

## Costs

- Added `tools/hunt/`: 14 files, 2,693 lines, 352 KiB. No compiler/runtime
  source changed.
- Compiler builds: initial release 2m23s; post-merge rebuild 55s; private
  planted-fault release build 146s (discarded outside Git).
- Cycle wall costs: interpreter run 324s (backends 280s dominated by 10,000
  rejection checks and Wasm); sanitizers 22s; parser/format corpus+1,500
  mutations and crash sweep each well under two minutes; planted checks
  5.2s/6.3s; review packet generation 95s; 11 reviewers ran in parallel
  (~11 minutes wall).
- All private artifacts, logs, packets and reviewer decisions stayed outside
  Git; hashes above preserve identity.

## Remaining open work

- **Continuous hunt:** `python3 tools/hunt/hunt.py watch` is implemented but
  this cycle ran once on `4cc90f0b`; it must be kept running against new
  integration commits and the register updated on every new failure.
- **Review campaign generalisation:** the 200-fault campaign used independent
  reviewer subagents in a private local queue, not live swarm ledger
  reviewers or merged pull requests. It proves the queue/isolation/scoring
  machinery and reviewer behavior on these packets; a live review-queue
  trial remains for the coordinator.
- **Off-by-one fault quality:** 5 accepted off_by_one cases were
  test-loop/example range extensions reviewers judged harmless; they are
  recorded as slips as required, but the planted catalog should target
  production boundaries in later cycles.
- **Linux/Windows sanitizers:** `tools/check_jit_asan.sh` is blocked on
  macOS (requires Linux `/proc/self/maps`); Windows MSVC sanitizer coverage
  is not run here.
- **Full qualification volumes:** the 112,814 unique programs were not all
  compiled on every engine in this cycle (1,000 per engine sampled); H03's
  one-million campaign and the full workspace/clippy gate remain owned by
  H03/R19/Q02.
- **F-027:** H07 `features.rs` refusal_code `E0409` disagrees with the H04
  table `E0404` on `$NEXT`; the filed failing test
  `tools/hunt/tests/filed/H07_refusal_borrow_parent_contract.py` stays red
  until the H07 owner fixes it.
