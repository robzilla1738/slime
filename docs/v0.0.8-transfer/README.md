# Slime 0.0.8 · Local agent handoff

**Keep the release on hold.** Continue on `codex/v0.0.8` in [draft PR #4](https://github.com/robzilla1738/slime/pull/4). The last code change is [f88c76d](https://github.com/robzilla1738/slime/commit/f88c76d73626eae541b02035bd25f92937e8e281). This handoff adds documentation and measurement summaries. No merge, tag or publication has occurred.

Read the [Linux results](SLIME-0.0.8-FIX-LIST-VERIFICATION.md), [issue verification](SLIME-0.0.8-ISSUE-VERIFICATION.md) and [evidence index](evidence/README.md). The [approved plan](SLIME-v0.0.8-PLAN.md) records the earlier starting point. The follow-up fix list narrows the immediate qualification target to Linux x86-64. Use the [roadmap](../v0.0.8-roadmap.md) for sign-off. The two-hour endurance run, paid trials and publication remain deferred.

## Start here

1. **Read the [latest CI run](https://github.com/robzilla1738/slime/actions/runs/52198726211) and [Linux candidate run](https://github.com/robzilla1738/slime/actions/runs/52198721706).** Both target the last code commit. At handoff the candidate run was queued, the macOS job had been cancelled before testing, Windows had passed and Linux CI was running. A later PR job can supersede a run. Inspect the actual revision and job conclusions. The [prior hosted run](https://github.com/robzilla1738/slime/actions/runs/52190369789) failed the editor step before the interrupted-write fix. Confirm the staggered caller checks on macOS when a runner is available.
2. **Resolve recording overhead and measurement repeatability first.** On `dd99826`, 2 of 8 strict comparisons passed. On `d6fae6c`, 0 of 8 passed. On both fully calibrated local campaigns (`3f28d51` and `dd99826`), identical unrecorded programs passed 0 of 20 matrices. The deliberate delay failed 20 of 20. Isolate server and client scheduling on quiet hardware. Record clock, CPU affinity, request distributions and OS load. Reproduce the null failure before attributing every miss to recorder cost. Investigate Shop with one client and Orders with one and four clients. Keep the same event coverage, drop checks and request counts. Preserve all samples and failed exits. Throughput must have a lower bound of at least 0.90. The p99 upper bound remains 1.00. The conditional 1.10 rule requires at least 19/20 null passes and 20/20 deliberate failures on the same default binaries.
3. **Locate the original Linux upgrade input.** The original `slime-0.0.7-linux-x86_64.tar.gz` must be 12,029,151 bytes with SHA-256 `0f7a9723a92c5d08c81f4fe08df6d75f56cab3a5083db87dff5cf1cbb50c34e2`. It was absent from the cloud checkout, connected files and GitHub release assets. Check local release storage. Keep the adjacent checksum files. Use the [strict upgrade procedure](../../bench/v008/upgrade/README.md) with the 0.0.6 baseline, original 0.0.7 and candidate 0.0.8. A rebuild cannot satisfy this requirement.
4. **Repeat on one clean revision.** On `dd99826` the [full review](evidence/dd99826/full-review.json) passed compiler and services, growth, editor and Dispatch. Recording failed. The 30-second Orders test reconciled 114,244 committed receipts with no unexpected outcomes. Reverify after any runtime or compiler change. Do not transfer the earlier receipt to the latest head.
5. **Inspect latency spikes even on a pass.** On `f88c76d`, both [10,000-edit traces](evidence/f88c76d/editor.json) passed locally. Watch p95 was 49.79 ms, p99 83.12 ms, maximum 366.42 ms, with two edits above 250 ms. Combined save-session RSS rose 4.92%. In a separate 1,000-test interrupted-save diagnostic on `d6fae6c`, 105 and 170 ms write pauses stayed incremental and returned in 142 and 234 ms. The latter used to take 3.7 seconds. Regular editor assertions and p95 limits remain in force.

## Reproduce on Linux

Use the [host setup](../v0.0.8-handoff.md#fresh-host-setup), the [candidate workflow](../../.github/workflows/qualify-linux.yml) and a fresh output directory for each attempt. Complete builds before timing. Run timing campaigns sequentially. The full compiler and service suite and the recording cost decision are separate.

```bash
git fetch origin codex/v0.0.8
git switch codex/v0.0.8
git merge --ff-only origin/codex/v0.0.8
git status --short --branch
git rev-parse HEAD
cargo build --locked --release -p slime-cli
sha256sum target/release/slime
CXX=clang++ xvfb-run -a bash tools/ci.sh
```

Run the [recording matrix and controls](../../bench/v008/cases/record_perf.md), [growth and saturation checks](../v0.0.8-recording.md#reproduce-the-checks), [editor traces](../../bench/v008/editor/README.md) and [resource ledger](../../bench/v008/resources/README.md) with the exact compiler. A verified timing miss returns 1. An invalid comparison returns 2. Keep the original output of each attempt. Calibration runs 3,208 arms and requires substantial disk space. Use the [combined reviewer](../../bench/v008/verify/local.md) with all five directories, including growth.

```bash
export SLIME_QUALIFY_PARALLEL=1 SLIME_CONFORMANCE_JOBS=2
export SLIME_MIXED_JOBS=3 SLIME_CANDIDATE_JOBS=4
export SLIME_BIN="$PWD/target/release/slime"
bash bench/v008/qualify.sh full
# Set receipt_dir to the directory printed by this specific run.
python3 -B bench/v008/verify/receipt.py verify full "$SLIME_BIN" "$receipt_dir"
python3 -B bench/v008/upgrade/verify.py --require-v007-release "$v006" "$v007" "$candidate"
```

## Issues and ownership

The fixes for [#2](https://github.com/robzilla1738/slime/issues/2), [#3](https://github.com/robzilla1738/slime/issues/3) and [#5](https://github.com/robzilla1738/slime/issues/5) are on this branch. All three remain open for review. See the [large-project guide](../v0.0.8-slime3d.md) and [WebGL2 guide](../v0.0.8-webgl2.md). Review recorded replay gaps and overlapping transaction ownership as inconclusive where attribution is ambiguous. Hardware-specific parity and independent trials remain separate from the Linux developer results.
