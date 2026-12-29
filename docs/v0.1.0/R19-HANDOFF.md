# R19 diagnostic handoff

**State on 2026-12-29: open and unqualified.** [Draft PR 48](https://github.com/robzilla1738/slime/pull/48) holds diagnostic head `8ce074e0920282d8a499ca39f74b3053536fbea9`. The author released the ledger claim, leaving R19 as the sole ready order; the [independent review of the previous head](https://github.com/robzilla1738/slime/pull/48#issuecomment-8195817592) returned **keep R19 open**. [R19 evidence](https://github.com/robzilla1738/slime/blob/8ce074e0920282d8a499ca39f74b3053536fbea9/docs/v0.1.0/evidence/orders/R19/README.md) maps all 25 distinct historical Mac/Linux failure IDs and defines the same-commit proof. No R19 merge, `swarm.py accept`, product release or tag occurred.

## Diagnostic results

- The strengthened CI promotion gate rejects missing Windows full-suite steps; its ten focused tests passed. Windows-target Clippy passed on an earlier candidate. Cross-compilation, desktop packaging and Windows clean-machine installation passed in a later diagnostic. These are narrower than a complete Windows workspace run.
- Two clean Apple ARM64 workspace diagnostics passed every named test from the original Mac and Linux audits. The base at `da4e2773` recorded 1,574 passed, 1 failed and 10 explained ignores. Candidate `bb127579` recorded 1,573 passed, 3 failed and 10 explained ignores. Its three failures were a misplaced Rust cfg marker in a raw Slime fixture (since fixed), Chrome teardown despite rendered success, and a watcher save delayed beyond 75 ms under load. Isolated Chrome and watcher replays passed; a new complete run is required.
- The R13 helper-order repair passed an independent fresh-vs-fresh case, the 54-file/54-edit and 1,169-file/1,000-edit attacks, and the unfiltered 100,000-edit workspace case on Mac.
- Windows diagnostics at `af4b3565` and `bb127579` recorded 237 passing and 21 failing test lines before `chan_v007_wait_progress_and_non_scalar_payloads` stopped progress. Both runs were cancelled after preserving partial logs. They do not qualify. The cancellation also left the cross-OS hash and promotion gate without full platform artifacts.
- The `bb127579` ten-pair same-host performance verdict was empty, but the inherited frozen R18 Dispatch and Shop check-latency caps still failed. Those limits remain open.

Hosted records: [Windows partial CI at af4b3565](https://github.com/robzilla1738/slime/actions/runs/52579502322), [Windows partial CI at bb127579](https://github.com/robzilla1738/slime/actions/runs/52579707302), and [strict performance at bb127579](https://github.com/robzilla1738/slime/actions/runs/52579707313). All are pre-merge diagnostics.

## Candidate and remaining Windows checks

The R19 work branch includes sorted MIR helper discovery, Windows full-suite promotion requirements, LF checkout rules for source/manifest/guide bytes, Windows path and cfg repairs, a rendered Chrome result assertion, C11 task atomics, pinned SDL3 setup and native Windows SDL/CLAP support, and target-aware C compiler PIC flags. Read PR commits and evidence for exact revisions.

Two focused branches were included in the final diagnostic candidate:

- `v0.1.0/r19-portability` (`5ae68ea3`): canonical Git/Cargo repository paths, path-safe audio Node arguments, LSP URI/JSON serialization, and a Win32 CLAP test host loader. On Mac, the CI planner unit tests passed 2/2, `ci_plan` passed 6/6, the LSP cost test passed 1/1, and the audio test compiled. Real Windows execution is unverified.
- `v0.1.0/r19-windows-channels` (`f9f6cfdd`): a Windows cooperative fiber parking fix for the channel wait. Windows-target Rust type checking and Mac C syntax checking passed. The hung channel case still needs a hosted Windows run.

Known remaining Windows risks: native `stdout` CRLF differs in `run_json_separates_stdout_and_result_across_all_backends`; `native_output.rs` selects `ar` where the runner guarantees `llvm-ar`/MSVC `lib.exe`; and further failures may appear after the channel test advances. Native Windows SDL and CLAP execution, the revised audio host, and the updated PIC path have not passed a hosted full suite. Preserve the tests and output contract. A reviewer returns R19 if any production change is needed.

## Resume and qualify

Take over R19 through the ledger, work from the latest PR branch, and run focused Windows cases before a full matrix. Commit, fetch and merge the newest integration into the work branch before submission. Record exact commands and results in fenced code blocks in the evidence page. Reviewers pull first, add independent cases only as new files inside a tests folder, and use the exact normal merge commit for `swarm.py accept` after the proof passes.

```sh
git fetch origin
python3 docs/v0.1.0/swarm.py status
python3 docs/v0.1.0/swarm.py show R19
git log --oneline origin/v0.1.0/integration..origin/v0.1.0/work/R19-freeze-a-trustworthy-integration-base
node --test tools/tests/r19*.test.mjs
SLIME_ENFORCE_TIMING=0 cargo test --locked --workspace --no-fail-fast
```

R19 requires one immutable **reviewer merge commit** on `v0.1.0/integration`: the integration push starts full CI run 1, followed by two sequential manual dispatches on that unchanged ref. The Linux sustained/fault/installer workflow uses the same commit. Preserve raw artifacts, report failures and skips by name, and compare each result's `tested_commit` and GitHub `headSha` to the merge SHA. Pre-merge PR checks do not count. The author evidence page has the complete command sequence. If any run is red, R19 remains open. After acceptance, join `v0.1.0/next` into integration and rerun the whole gate before downstream orders.
