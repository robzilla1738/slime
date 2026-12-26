# Replay checks

## Failure cleanup and task captures

The `move_label` repair keeps the removed label alive instead of releasing it when an unwrap panics. Replay compares the ordered releases before failure, then requires the repaired path to release each owner exactly once with the correct collection kind. The physical cleanup trace stays intact. Saved guards use the complete repaired order.

The original Mac and Linux captures remain frozen. [Qualification](qualify.py) checks them first, then pins the two capture-balanced schedule sources (`race` and `nested`) independently. Both now capture the divisor once, like the reference. The dispatch histories, verdicts, counts and all other observations must still match. The [browser control](../../../crates/slime-wasm/tests/task_orders.mjs) rejects a changed capture count.

## Cross-host qualification

Both recorded compilers verified **55 repairs** and rejected **110 competing patches**. Every generated regression failed on the original and passed on the repair offline on VM and JIT. The compiler identities differ. Every other field in the four captures matched, including source digests, test digests and dispatch histories.

| Host | Arithmetic | Stateful and data | Dispatch | Unsupported cases |
|---|---|---|---|---|
| macOS ARM64 | [10](qualification/apple/scalars.jsonl) | [42](qualification/apple/programs.jsonl) | [3 and controls](qualification/apple/schedules.jsonl) | [limits](qualification/apple/limits.jsonl) |
| Linux x86-64 | [10](qualification/linux/scalars.jsonl) | [42](qualification/linux/programs.jsonl) | [3 and controls](qualification/linux/schedules.jsonl) | [limits](qualification/linux/limits.jsonl) |

Run from the repository root with Python 3.11 or newer.

```fish
cargo build --release --locked -p slime-cli
python3 -B bench/v06/replay/qualify.py target/release/slime
python3 -B bench/v06/replay/qualify.py --check-captures
python3 -B bench/v06/replay/test_qualification.py
```

The first Python command runs the CLI and compares fresh observations against both saved captures and the [additional release expectations](qualification/releases.slime). The second checks the stored runs and verifies that every extended test preserves its historical assertion. Neither updates the references. Review both old and new observations before changing a reference. The [negative controls](test_qualification.py) remove a case or corrupt a verdict, source identity, task history or generated test. Even identical regressions on two machines must fail against the reference.

The 42 programs include 14 data cases, three control-flow cases, eight ownership cases, seven explicit cleanup cases and ten in-memory transaction cases. See the [initial contracts](patches.toml), [data operations](data.toml), [ownership and cleanup](ownership.toml) and [transactions](transactions.toml). The arithmetic midpoint and the latency median share an overflowing sum. The qualification check excludes the median from the minimum of 50 while retaining every assertion in both tests. The 104 ordinary wrong edits return a different value. The six wrong [scheduling edits](dispatch.toml) pass the ordinary order. The declared oracle for those three cases includes every serial sibling order.

| Scheduling failure | Required result | What the alternative orders exposed |
|---|---|---|
| Sampling period published after both readers | 14 | Child divide by zero or stale fallback rate of 34 |
| Two restarted writers share a cached ticket | 81 and unique tickets | Either attempted repair can allocate the same ticket twice |
| Nested compression publishes before join | 12 | Premature snapshots of 2 or 5 |

The scheduling driver checks both CLI and MCP refusal to emit a test for each wrong patch. On the fix it compares the call and the generated test history, then reruns the test offline without the archive. A warm ordinary pass must fail under `--reuse --sims` on each incorrect patch. An exhausted request must leave no output. The tests do not model preemption or reconstruct a native thread history. Passing a single scalar observation cannot establish that all business rules hold. The two scope controls below remain outside the declared repair counts.

## Earlier arithmetic and state runs

One [rerun of the arithmetic cases](apple-m5-max-scalars-rerun.jsonl) and the
[source programs](apple-m5-max-programs.jsonl) used the same macOS ARM64 CLI,
`9a9a2a53b637190bb8b076b5ca5a22fb7c82965a06400c37dd6cd0e316590b2c`.
It verified **24 repairs** and rejected **48 nontrapping edits** that returned
the wrong value. Two additional patches matched their recorded scalar answers
but failed separate controls. These counts cover deterministic VM recordings.
There were **zero verified scheduler histories**. The [worker example](limits/worker.slime)
exposed a lost trap in that build. That earlier run alone did not reach the 50-failure gate.

## Integrated reruns

Both hosts reproduced the 24 repairs, 48 rejected answers and two control failures.

| Host | Arithmetic | Stateful programs | Limits |
| --- | --- | --- | --- |
| Apple ARM64 | [10 cases](apple-integrated-scalars.jsonl) | [14 cases](apple-integrated-programs.jsonl) | [results](apple-integrated-limits.jsonl) |
| Linux x86-64 | [10 cases](linux-integrated-scalars.jsonl) | [14 cases](linux-integrated-programs.jsonl) | [results](linux-integrated-limits.jsonl) |

The VM and JIT now preserve the child’s divide-by-zero cause in the parent panic.
The VM saves the failure archive. The JIT still reports the trap without an archive.
The single-worker case has no other sibling order. Its schedule request remains inconclusive with zero alternatives.
Separate [helper tests](../../../crates/slime-cli/tests/replay_helpers.rs) check
assertion reachability and changes in completed allocation, free and drop totals.
Equal totals alone cannot establish release order.

## Automatic collection releases

The [Mac run](automatic-apple.json) records a false pass found while checking ownership. The [original](automatic.slime) traps after a helper has returned the length of a vector holding two vectors. Changing the subtraction from three to two gives the expected zero. Also swapping the two rows before returning the length preserves the value, allocation count, free count and drop count. The previous CLI accepted that second patch. The new CLI and Wasm engine report `inconclusive` because the first child released changed from table #2 to table #3. The CLI also refuses to write a regression for that patch.

The [task variant](automatic-tasks.slime) checks another failure mode. Guarding the divisor with `max(divisor, 1u64)` gives 3 in both serial dispatch orders. When the row worker runs first it reverses the children. This patch passes ordinary dispatch and fails the requested alternative. Removing the conditional swap as well passes both. The [CLI tests](../../../crates/slime-cli/tests/replay_helpers.rs) and [Wasm checks](../../../crates/slime-wasm/tests/node_smoke.mjs) each exercise both edits.

### What the comparison observes

During proof, each VM assigns a creation number to tables, vectors and columns. Moves, swaps and table/columns conversions carry that identity. The comparison uses creation order and collection kind, without retaining addresses or payloads. It recomputes both histories from the supplied revisions. It does not require a new archive format.

- On completed collection cleanup, the candidate must match the release sequence and creation count. The earlier allocation, free and drop checks still apply.
- If a scalar failure interrupts live owners, the releases already seen form a required prefix. Releasing a still-live outer collection on successful return is allowed. A trap before any release gives no order evidence.
- At the same forced assertion or between completed task schedules, the full histories must agree.
- Each execution can record up to 65,536 creations and 65,536 releases. An incomplete history, including a released owner without an execution-local identity, makes proof inconclusive.

The check cannot identify a payload change that preserves creation and release order. Reordering creation itself can change which logical resource an ordinal represents. External resources, arbitrary destructor effects and scheduler preemption need separate evidence. The [saved test](automatic-guard.slime) now carries the expected release history alongside the scalar result.

### Reproduce

Run the CLI cases and compile the separate Wasm workspace for the Node engine checks. The last command also checks the existing 55 repairs and 110 competing edits against the original captures.

```fish
cargo test --locked -p slime-cli --test replay_helpers
cargo build --locked --release --manifest-path crates/slime-wasm/Cargo.toml --target wasm32-unknown-unknown
node crates/slime-wasm/tests/node_smoke.mjs
cargo build --locked --release -p slime-cli
python3 -B bench/v06/replay/qualify.py target/release/slime
```

## Saved release expectations

The [new Mac capture](release-checks/checks.txt) repeated all 55 repairs and 110 competing patches. See [arithmetic](release-checks/scalars.jsonl), [programs](release-checks/programs.jsonl), [schedules](release-checks/schedules.jsonl) and [unsupported cases](release-checks/limits.jsonl). The two historical host captures are unchanged. The [Linux x86-64 repeat](release-checks/linux-x64/checks.txt) matched every field except compiler identity across the four extended suites. Run `python3 -B bench/v06/replay/qualify.py --check-captures` to compare both generations of host captures. Linux also passed 55 targeted Rust tests, [clock replay](release-checks/linux-x64/clock.jsonl) and the Node Wasm check.

For 18 cases the new source contains an extra `releases` clause. [Qualification](qualify.py) verifies the prior source digest with just that clause removed, then checks the entire generated test against the [pinned extended source](qualification/releases.slime). It runs both versions on VM and JIT. A negative control swaps two release events or changes the collection kind for a single release. All 36 altered runs failed at the first event. The verifier also rejects a modified scalar assertion, a missing clause or a changed order in the reference.

The [standalone results](release-checks/offline.json) show the same result-only repair passing and the reordered version failing on both backends. The Wasm engine checks the same saved file in [Node](../../../crates/slime-wasm/tests/node_smoke.mjs). The [CLI tests](../../../crates/slime-cli/tests/replay_helpers.rs) cover a combined clock and release fixture and proof of an archived release failure. The [syntax and encoding](../../../docs/spec/04-capabilities-and-worlds.md#collection-release-expectations) include no payload or host address.

In [ten watch revisions](release-checks/watch.jsonl), changing the clause invalidated the affected result even when the MIR instructions were identical. That earlier driver also changed a trailing comment on every edit and required full compilation. [Four helper edits](release-checks/leaf.jsonl) after the initial build used incremental compilation. Both wrong orders failed and both repairs passed, with the independent test reused throughout. These two watch runs were development checks before the final release build.

### Incremental release edits

Run `node bench/v06/replay/watch-release.mjs target/release/slime`. The [driver](watch-release.mjs) checks each revision against an independent compilation with a new cache. The [Mac](release-checks/resident.jsonl) and [Linux](release-checks/linux-x64/resident.jsonl) runs matched all 36 outcomes per host, including exact assertion messages and positions. The [updated compilers](release-checks/resident.txt) also repeated all 55 repairs and 110 negative controls.

Seven edits changed only a release clause. Each reused the compiled body and ran the affected test again. Invalid identities and wrong orders failed. Four edits involving the body or clock fixture required a full compile. The independent passing test was reusable after startup. The watcher parses both versions of the file, verifies unchanged body and suffix bytes, and adjusts the locations of the test and all subsequent declarations. Patch times describe that step alone on a three-test file. They exclude filesystem notification, execution and result publication.

## Controlled task orders

The [driver](schedules.py) checks the installed CLI and its `slime_prove` MCP tool against the same files. The [Mac](apple-integrated-schedules.jsonl) and [Linux](linux-integrated-schedules.jsonl) reports agree on every verdict, source identity and dispatch history. These experiments are separate from the 24 deterministic repairs.

```fish
python3 -B bench/v06/replay/schedules.py target/release/slime
set -l cases bench/v06/replay/schedules
target/release/slime run $cases/orig.slime --fn settle --arg u64:0 --save-run target/settle.slimerun
target/release/slime prove target/settle.slimerun --original $cases/orig.slime --source $cases/fixed.slime --expect u64:18 --sims 5 --json
target/release/slime prove target/settle.slimerun --original $cases/orig.slime --source $cases/race.slime --expect u64:18 --sims 5 --json
```

The recording command deliberately exits 1. Three tasks should add 10, 3 and 5. The first originally divides by zero. A [repair](schedules/fixed.slime) guards the divisor and preserves the atomic addition. An [incorrect store](schedules/race.slime) and a [premature assumption](schedules/trapping.slime) both pass the ordinary order. In the second alternative the worker adding 3 runs first. The store loses those three units and returns 15. The other candidate triggers an assertion. Both earn `still_broken` after one passing alternative.

The VM executes a whole child at each decision. It explores sibling permutations depth first, including any nested scope reached by the selected child. This checks real executions of the candidate under a serial scheduling model. It cannot interrupt a running child, reproduce a native thread schedule, inject faults or replay unsupported external effects. The generated regression is ordinary Slime. To repeat the proof, pass the same count to `keep` and `test`. For the recording above, run the following in a fresh output directory under `target`.

```fish
set work (mktemp -d target/order-check.XXXXXX)
target/release/slime keep target/settle.slimerun --original $cases/orig.slime --source $cases/fixed.slime --expect u64:18 --name ledger --sims 5 --out $work/guard.slime --json
cat $cases/fixed.slime $work/guard.slime >$work/pass.slime
cat $cases/race.slime $work/guard.slime >$work/fail.slime
target/release/slime test $work/pass.slime --filter ledger --sims 5 --offline --json
target/release/slime test $work/fail.slime --filter ledger --sims 5 --offline --json
```

The last command must fail on alternative two with `[[3,1],[2,0]]`. A plain run only checks its own dispatch order.

- `--continue sim` requests one alternative unless a larger count is given. `--sims N` requests N alternatives. The ordinary VM execution never increases this count. Asking for six alternatives from three siblings exhausts five and returns `inconclusive`.
- Each attempt starts with fresh VM state. It checks the scalar expectation, console output, cleanup counts and collection release order. A trap or wrong answer stops exploration immediately. Changed output means divergence. Changed cleanup totals are inconclusive.
- `sim_last_choices` lists pairs of ready count and zero-based offset in the pending list. Start each scope in spawn order. Swap the selected child with the first pending child, dispatch it and advance past that position. Consume nested decisions as they occur. Forced dispatches consume no pair. `[[3,1],[2,0]]` selects the second, first and third children in that order.
- `sim_history_blake3` covers the ordered alternatives attempted, including a failing prefix. Each history starts with its number of choices followed by its pairs, all as little-endian u64 integers. The original and candidate input SHA-256 digests are separate fields.
- [Independent VM tests](../../../crates/slime-lower/tests/task_orders.rs) observe each order through an atomic accumulator. They verify six distinct three-child outcomes and three outcomes when a sibling bypasses a nested scope. A replay of each recorded choice path must reproduce its outcome.

### Browser proof API

Use the same three-worker ledger sources in the [browser and Node checks](../../../crates/slime-wasm/tests/task_orders.mjs). Pass the contents of `schedules/orig.slime` as `originalSource` and the contents of `schedules/fixed.slime` as `candidate`.

```js
const proof = engine.proveEdit(candidate, "settle", [], 200_000, {
  originalSource, args: ["u64:0"], expectValue: "u64:18", sims: 5,
})
```

The original and ordinary candidate each retain their full step budget. Additional orders share another 200,000 steps in this example. A budget stop returns `inconclusive` with completed and attempted counts. The trace and value describe the ordinary candidate. On an alternative failure, inspect `summary` and `sim_last_choices` for the cause and dispatch history. The browser takes source text directly and does not authenticate an archive or emit the CLI history digest.

## Programs with state

From the repository root with Python 3.11 or newer, run
`python3 -B bench/v06/replay/programs.py target/release/slime`.
[The driver](programs.py) prints its fresh working directory to stderr and
JSON lines to stdout. It leaves the sources, recordings and test files in place
for inspection. The [initial contracts](patches.toml) declare typed calls, expected
results, normal controls and three competing changes to each [original source](programs/).
The last value of each input list is the expected return value.

| Area | Initial recorded failures |
|---|---|
| Data | UTF-8 budget splits a scalar, absent rate override, truncated frame |
| Control flow | Unterminated final word, offline probe in a batch, reversal before settlement |
| Ownership | Stale subscriber ID, empty history of owned names, moving a label to itself, unpublished final batch |
| Explicit cleanup | Double refund of a fee, parent released before child, rollback after a failed validation using `?` |
| Transaction model | Subtracting an interrupted transfer that was never applied |

Each original must trap with the stated code and reproduce under `prove`.
Each wrong edit must stop the trap, return a distinct wrong answer, receive
`no_longer_traps` without an oracle and `still_broken` with one, and fail to
emit a test. Only the repair may generate a regression. The driver then runs
the generated test and an independent normal input on all four revisions
under both VM and JIT, offline in a separate directory containing no archive.
The normal input must pass on all four revisions, including both wrong edits.
The generated test must pass only on the repair. The driver also checks the
last writer's source statement and before/after values for three scalar stores.
For example, [the refund](programs/release_credit.slime) restores 100 and
then adds the fee again. The trace identifies the second write through the
helper's mutable parameter as the change from 100 to 103.

[Nested leases](programs/close_children.slime) demonstrate a limit on what
the oracle proves. Relaxing the guard to require only a positive count lets
the parent close before the child. This returns all 20 units and earns
`fixed_for_case` on the balance. The independent order test requires 21
(child then parent) and rejects 12 on both engines. The repair passes both.
These are application-level releases and an in-memory transaction. Automatic
drop counts, cancellation hooks, persistent recovery, native replay, browser
and MCP agreement remain outside this campaign.

## Clock replay

[Mac](clock/apple.jsonl) and [Linux](clock/linux.jsonl) ran the [clock campaign](clock.py) separately from the 55-case qualification. Both hosts agreed on the source identities, dispatching tasks, outcomes and backend checks. The generated tests have different digests because each host read its own clock. Use Python 3.11 or newer.

```fish
python3 -B bench/v06/replay/clock.py target/release/slime
```

The first [program](clock/timers.slime) registers a timer at the current monotonic reading and polls it before dividing by zero. The second [program](clock/children.slime) reads the clock in two different workers. On each host the CLI and MCP replayed both original failures, accepted the repairs, rejected 999 and detected changed, missing and extra calls. A one-nanosecond shift in the timer deadline diverged even though the arithmetic answer stayed the same. Inserting an idle task before the clock readers also diverged. Both the reads and the resulting stores had to appear on the right tasks in the timeline.

Try the timer case in Fish. The recording command should exit 1. The remaining commands should succeed.

```fish
set work (mktemp -d target/clock.XXXXXX)
set cli target/release/slime
set original bench/v06/replay/clock/timers.slime
$cli run $original --fn rate --arg u32:0 --record-clock --save-run $work/failure.slimerun
sed 's@/ divisor@/ max(divisor, 1u32)@' $original >$work/fixed.slime
$cli prove $work/failure.slimerun --source $work/fixed.slime --expect u32:10 --json
$cli keep $work/failure.slimerun --source $work/fixed.slime --expect u32:10 --name timer --out $work/guard.slime
cat $work/fixed.slime $work/guard.slime >$work/regression.slime
$cli test $work/regression.slime --offline --backend vm --json
$cli test $work/regression.slime --offline --backend jit --json
```

Only the source and generated test enter the driver's offline directory. The root task fixture runs on VM and JIT. Child task IDs require VM execution. [Browser checks](../../../crates/slime-wasm/tests/clock_replay.mjs) also exercise both programs with declared clock values including a deadline above the exact JavaScript integer range. No provider falls back to a live clock. The archived result is specific to the recorded call sequence. See the [format and boundaries](../../../docs/spec/04-capabilities-and-worlds.md#clock-fixtures).

## Where recording stops

Run `python3 -B bench/v06/replay/limits.py target/release/slime` to check the
[boundary cases](apple-m5-max-limits.jsonl). The original run exited 1 on a
worker failure. Both integrated reruns passed. Keep this result separate from the verified repairs.

- A [clock read](limits/clock.slime) recorded without `--record-clock` lacks a checked provider history. A
  [record result](limits/record.slime) cannot use a scalar expectation.
  Both return `inconclusive` and neither emits a test.
- Asking for ten schedules on the [inline divide](limits/inline.slime)
  returns `inconclusive` and zero schedules. Normal VM replay records the
  divide by zero. JIT reports the trap but produces no archive.
- Moving the same operation into a [spawned task](limits/worker.slime)
  in the original build changed the VM error to `read of uninitialized/moved local` and the JIT
  error to `Panic`. Neither saved an archive in that build. Dividing by two succeeds in
  both programs on both engines. The direct reproduction is
  `target/release/slime run bench/v06/replay/limits/worker.slime --fn rate --arg u32:0 --save-run target/worker.slimerun`.

## Original arithmetic cases

Run `python3 -B bench/v06/replay/scalars.py target/release/slime` from the repository root using Python 3.10 or newer. The [suite](scalars.py) writes new sources, recordings and generated regressions under a fresh directory next to the executable. The [local run](apple-m5-max.jsonl) identifies the compiler and suite by SHA-256.

Each fixture declares a failure input, an independent expected result, a normal control and four implementations. Inputs and oracles are public. They include stock, a wrapping clock, page counts, an ordered midpoint, a percentage discount, an empty average, a saturated counter, ring indexing, an empty tail and unsharded routing. These small cases exercise unsigned arithmetic and array bounds. They do not cover provider replay, scheduling, ownership cleanup or database recovery.

For each fixture the harness records a real trap. Two plausible changes stop the trap but disagree with the supplied expectation. Without the oracle, both must get `no_longer_traps`. With the oracle, both must get `still_broken`. Neither may produce a saved test. The correct variant must earn `fixed_for_case`. Its generated test must distinguish it from all three failing implementations on both VM and JIT, and the separate normal input must also pass.

## A limit worth keeping visible

For an empty range, the application's policy returns the base position. For a nonempty range it returns the last position. Adding length directly to the base gives 90 on the original input of zero items starting at 90. This earns `fixed_for_case` and passes the generated regression. The same implementation gives 93 instead of 92 with three items. Both execution engines must catch that bug with the extra control. This case is retained separately from the twenty incorrect observed answers. Never turn a one-input verdict into approval for an entire patch.
