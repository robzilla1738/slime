# Change-report parity

From the checkout, run a quick comparison with an existing compiler.

```sh
node bench/v008/editor/parity.mjs target/debug/slime 12
```

Use `1000` for 1,000 single-file edits and 1,000 generated package edits. Both modes also inspect a Dispatch incident and compare isolated copies of Slime Importer. These are compiler and extension adapter checks. They don't launch a graphical editor.

The importer experiment reorders `Order.id` and `Order.cents` in its real `order_policy` dependency. The importer remains byte-identical. Named field access preserves the watched results, while the layout change still reaches `apply_row` and `run_section6_fixture`. The harness checks the complete JSON result through the CLI, the editor adapter and a persistent MCP session. It also checks CLI exit status and MCP error state.

## Live multi-package saves

```sh
node bench/v008/editor/parity.mjs target/release/slime --disk
```

The normal run includes this history under `disk`. A billing package imports pricing and tax. Eleven batches follow the baseline. Each batch stages at least two changes and submits the renames concurrently. Four batches move the pricing file itself and update its manifest. The history also changes three packages together, breaks and repairs the renamed provider, repeats a prior failure and restores the original files.

The test watcher uses filesystem notifications and `--reuse`. The check watcher receives a `--stdin` request once the writes finish. Both must match fresh CLI runs in a new directory at every step. The same files must produce the same revision on a revert. The CLI, editor adapter and persistent MCP session must agree on impact and on the type error.

One batch raises price and lowers tax by the same amount. The observed bill stays at 13, but the price and tax tests must both fail. The report must still identify both providers, both tests, the caller and the bill test. No failed test may be reused. These are correctness checks. They do not measure save latency.

## Target selection and renames

Each normal run also checks five edits against both dependency graphs selected by `[target.native.dependencies]` and `[target.web.dependencies]`. Both providers use the same package name, function name and initial source label. The changed native and web values are chosen independently. Run this group separately with `node bench/v008/editor/parity.mjs target/release/slime --targets`. It requires a C11 compiler named `cc` and the native Slime build tools.

The baseline and all five edits each build a native library and a WebAssembly module. A fresh C caller checks the generated `outer` prototype and runs the linked archive. Node runs the web export. The receipt verifier checks both answers in edit order, including the return to the original values.

| Edit | Expected native observation | Expected web result |
| --- | --- | --- |
| Rename native entry, preserving its bytes | 10 | 70 |
| Native provider only | 11 | 70 |
| Web provider only | 10 | 71 |
| Both providers | 12 | 72 |
| Restore both | 10 | 70 |

The rename uses separate trees so the old filename is absent from the candidate. Its source digest must stay equal while its package digest changes. On each side, the editor must jump to the selected provider and refuse the inactive provider’s bytes, even when both implementations use the same logical name. Later edits reuse the same paths to expose stale reports.

Place `target web` or `target native` immediately after the case header. Omitting this line selects native.

```text
case v1 impact
target web
watch result
step check outer
```

The CLI, editor and MCP must agree on the complete report for each target. The JSON field `target` identifies the selected package graph. The `backend` remains `vm` for both. Changed observations must show the expected values and identify the affected caller and provider. Equal observations omit the values, so the harness checks the equality flag and the absence of differences. It also runs the actual web exports against the expected values in the table.

The summary reports these ten comparisons in `targetEvidence`, separately from the generated `count` and `planted` fields. Its corpus SHA-256 covers both case files, relative file names, manifests, source text and expected values in fixture order. It excludes the temporary workspace and compiler, which has its own SHA-256.

## Generated assets on different targets

```sh
node bench/v008/editor/parity.mjs target/debug/slime --embedded
```

The application and both providers embed their own `weights.bin`. Across
ten comparisons the Slime source stays identical. The controls replace
a byte that no caller reads, edit only the native provider, offset a change
in the web provider with an opposite change in the app, change both
providers and restore the original bytes. An unchanged result can still
have different inputs. The CLI prints the number of matched sites with
changed bytes. In the editor choose **Embedded input** to jump to the
source expression. The target, size and digest distinguish the two sides.

Three more comparisons leave a web input unavailable and then restore
it at a new source offset. The native comparison still works. The web
comparison must fail on all three transports without reusing a prior
result. The moved site must appear as unmatched.

`impact.inputs_before.embedded` and `impact.inputs_after.embedded` describe
the bytes consumed by lowering. Each entry includes a BLAKE3 digest, byte
length and location in the declaring source. The comparison pairs exact
logical file labels and byte ranges. It reports `changed` or `unchanged`
only for unique paired sites, `unmatched` for a site on one side and
`unknown` for an ambiguous or unavailable mapping. The location checks
the Slime document. Rerun the comparison if the binary asset changes.
These controls exercise VM observations on both selected graphs.

## Follow inputs through a target-specific dependency

```sh
node bench/v008/editor/parity.mjs target/debug/slime --transitive
```

The app calls `pricing`, which selects a `units` package for each target.
Both libraries embed a local `weights.bin`. Sixteen comparisons change
the inactive copy, redirect only the web manifest, select identical bytes,
append an unread byte, offset changes in both libraries, share a provider
across targets, split them again and restore the original tree.

The CLI, editor adapter and MCP must agree on each VM observation. The
checks trace both call edges, distinguish manifest changes from changes
to embedded bytes, follow affected callers and verify editor jumps on
both sides. The normal parity run records these cases under `transitive`,
separately from the 13 direct `embedded` comparisons.

## Follow nested record layouts across targets

```sh
node bench/v008/editor/parity.mjs target/release/slime --layout
```

The `rates` package consumes a `pricing.Quote` containing a `units.Stamp`.
Only `pricing` selects the native or web implementation of `units`.
Widening the stamp’s `bits` field from `u32` to `u64` leaves the observed
price unchanged. The stamp grows from 8 to 16 bytes and the quote grows
from 12 to 24. Checks cover both reported ABI and Wasm layouts, call edges,
a typed consumer without a provider call, editor jumps and stale text.

For each target, the same session then references an absent asset,
creates it without changing the Slime code and restores the original
source. The selected graph must report the error and recover with the new
price. The other graph must stay unchanged. The normal run records these
16 comparisons (including two expected errors) under `layout`. Seven fresh
web builds execute `outer()` in Node. The native projection runs in the VM.

## Find an allocation that changes no results

```sh
node bench/v008/editor/parity.mjs target/debug/slime --allocations
```

The web provider already creates a buffer in `price`. Introduce another one
inside its private `score` helper. Both calls still return 70. The editor
shows `outer → price → score` and jumps to the new `columns` expression.
The same edit leaves the native graph alone. Four comparisons cover both
targets, the reverse change, and removing `@no_alloc` from a pure caller.
The ordinary parity run includes these checks.

In `impact.allocations`, each distinct case initializer or step function
has a baseline and candidate summary. `state: ran` means Slime checked the
selected target's static call graph using the same rules as `@no_alloc`.
A missing or ambiguous root gives `state: unknown`. The `no_alloc` field
reports the caller's contract. `potential_sites` includes unproved calls.
It cannot tell you how many allocations ran or how many bytes they used.

`first_unmatched_path` gives one example per side after matching operations
by kind and call chain. A moved line alone does not create a new path.
Repeated operations on the same chain are counted together. If one is
added, its example may be an equivalent site on that chain. Compare the
source digests before using a location. These static checks never authorize
skipping tests and leave `resources` unmeasured.

## GPU impact regression

```sh
node bench/v008/editor/parity.mjs target/debug/slime --gpu
```

Every run includes four shader comparisons. Use the command above to run them alone. Changing the workgroup width from 32 to 64 or changing a helper called by the `scale` kernel must identify `scale` in `affected_kernels` and leave `untouched` alone. When the CPU also calls the helper, the observation must change. Restoring the inputs must clear kernel impact. The editor must locate the original and changed kernel declarations. The native ABI section covers only CPU callers. The test checks static impact and source navigation. It does not execute shaders, measure resources or qualify a device.

## Reading a report

`slime diff BASE CANDIDATE --case FILE --json` includes `impact.abi_consumers.before` and `.after` for the package graphs selected by the case.

- `packages` gives the package name, version and source SHA-256 for each side. A single file lacks package ownership and reports `state: unknown`.
- `direct_calls` connects a consumer's source location to its provider's declaration. `parameters` and `returns` are MIR types within that snapshot. Use `signature_records` for record names, including nested members, and `changed_records` to look up corresponding shapes in `impact.layout_changes`.
- `changed_layout_users` identifies functions with an imported changed record in local, parameter or return types. It can include functions that never call a provider function.
- `state: ran` describes static analysis. `unresolved` counts indirect calls and missing ownership information. Runtime execution of individual edges and consumers outside the graph remain unknown. Repeated record names can overestimate impact. The conservative affected list and `can_skip_tests: false` still apply.

The generated checks include a same-named function in an unused dependency, scalar and record-returning calls, a typed consumer without a direct call, renamed provider files, and edits where only an unrelated local layout changes. A dependency declaration alone must never appear as evidence of a call.

## Try the source jumps

In a trusted workspace with the development CLI on your path, run **Slime: Review Package or File Changes** from the command palette. Select a baseline and a candidate (`.slime` or `slime.toml`), then a `.case` file. Search by call, provider, consumer, effect or changed record. Select a line to reveal its source. The jump lands on the first token of the declaration, which can be an attribute. Choose **Open full JSON report** to inspect all observations.

The file labels are logical package paths. The extension matches their suffix and SHA-256 against workspace documents. It asks you to choose between identical copies or locate a dependency outside the workspace. It checks the actual text again before navigating. Edited documents and invalid UTF-8 offsets cannot send the cursor to a stale location. Saving an edit to another input can still invalidate the analysis. Run the comparison again after edits. Earlier CLI versions without source SHA-256 can only display the JSON.

To run a real extension-host check, provide a local VS Code compatible executable and a development CLI. The script starts an isolated editor profile with a generated copy of Slime Importer. It tests activation and actual selections on the caller and changed record. Interactive file dialogs and accessibility still require a user trial.

```fish
bash bench/v008/editor/host.sh /path/to/editor target/debug/slime
```

## F100 disk saves

Use Node 24 on an otherwise idle host. First build the [editor's web
bindings](../../../apps/slime_editor/README.md#run) with the compiler under test.
For older logs, use the recorded revision's editor and driver. The verifier
binds both source files by digest. Run the editor and an independent
`slime check --watch` process against the same workspace. Choose a new log.

```fish
set bin target/release/slime
set log target/editor-f100.jsonl
node bench/v06/editor-save.mjs $bin 1000 50 > $log
node bench/v008/editor/verify-save.test.mjs $bin $log
node bench/v008/editor/verify-save.mjs $bin $log
```

A round covers a comment, an identical save, a private edit, its repair
and removal of the comment. The wall time ends when both the editor
response and watcher result have arrived. Identical saves have no watcher
event. The editor refuses a stale write. After timing, the driver saves
an invalid reference and checks the entire diagnostic against a fresh
compiler. Restoring the source must clear the error.

Fresh watchers then read all three distinct valid states in the original
directory, each with its own cache. Paths contribute to watcher revisions.
The log includes these independently obtained revisions and the initial
watcher's revision. The verifier regenerates the pinned fixture and checks
the source and file hashes, edit order, observed revisions, timings and
nearest-rank percentiles. It checks consistency of the evidence. It cannot
attest to the host or detect a fabricated but internally consistent log.

For the 1,000-route fixture with at least 50 rounds, a missed 20 ms comment
or 30 ms private-edit p95 exits nonzero. Shorter checks and the 40-route
development fixture report a null budget verdict. A single run cannot
satisfy the roadmap's independent observations or confidence intervals.

## Compare macOS descriptor handoff

Build the [editor and optional add-on](../../../apps/slime_editor/README.md#pair-the-editor-with-a-disk-watcher-on-macos).
Use the same release binary and driver for every trial. Keep the host idle
and the output directory fresh. Run the four trials sequentially.

```fish
set bin target/release/slime
set out (mktemp -d target/editor-compare.XXXXXX)
node bench/v008/editor/descriptor.test.mjs $bin
node bench/v06/editor-save.mjs $bin 1000 50 > $out/disk1.jsonl
node bench/v06/editor-save.mjs $bin 1000 50 --handoff > $out/paired1.jsonl
node bench/v06/editor-save.mjs $bin 1000 50 --handoff > $out/paired2.jsonl
node bench/v06/editor-save.mjs $bin 1000 50 > $out/disk2.jsonl
node bench/v008/editor/verify-save.test.mjs $bin $out/paired1.jsonl
node bench/v008/editor/compare-saves.mjs $bin $out
```

The comparison checks all four input hashes against their binaries,
fixture and source, requires distinct workspaces and verifies adoption for
every changed save on the paired path. It recomputes nearest-rank p95
from individual observations in each group. It exits nonzero if any run
misses either latency budget. To recheck a saved bundle, pass its exact
`descriptor.node` as the third argument after the binary and log directory.
The verifier reads the binary files for hashing and never loads them.

The optional transport uses the watcher's stdin for a private Unix datagram
socket and sets `SLIME_WATCH_DESCRIPTORS=1` only on that process.
The protocol is one byte `S` and one file descriptor via `SCM_RIGHTS`.
It never carries edits or commands. Only macOS check watchers opt in.
The explicit `--stdin` check protocol, test watcher and live reload stay
separate. A full channel drops the offer and never retries a save. The
watcher considers up to eight offers per replacement scan. Normal file
identity, byte and package checks determine the result in both modes.

The small macOS CI test requires every changed file to use the channel
with `--require-handoff`. Missing acquisition falls back safely for users
but fails that specific test. CI retains the standalone save test.

## Sustained F100 sessions

Run sequentially on a quiet host with the editor bindings and the release CLI
from the same revision. Preserve both logs on failure. Each command should
use the same checkout and compiler.

```sh
bin="$PWD/target/release/slime"
out=$(mktemp -d "$PWD/target/sustained.XXXXXX")
"$bin" build apps/slime_editor/highlight.slime --release --lib --target web --out target/slime_editor
node bench/v06/watch.mjs "$bin" 1000 10000 --trace > "$out/tests.jsonl"
node bench/v06/editor-save.mjs "$bin" 1000 2500 > "$out/disk.jsonl"
node bench/v008/editor/verify-save.test.mjs "$bin" "$out/disk.jsonl"
node bench/v008/editor/sustained.test.mjs "$bin" "$out/tests.jsonl" "$out/disk.jsonl"
node bench/v008/editor/sustained.mjs "$bin" "$out/tests.jsonl" "$out/disk.jsonl" > "$out/report.json"
```

The first session checks 1,000 tests on each of 10,000 alternating edits,
then checks the historical controls and a newly added file. The second
session performs 10,000 real changes and 2,500 unchanged saves through the
editor. It checks stale writes, cold revisions, a diagnostic and its repair.
The two workloads repeat a small set of revisions. A distinct-content history
and a language server session require separate evidence.

Every 100 changes, after the source returns to the same state, sample RSS
outside the timer. Compare the upper median of the first ten warm samples
to the last ten. Retain the historical watcher RSS samples and report
simultaneous process totals separately. Linux also reports each process's
high-water RSS. Samples can miss short peaks and short-lived children.
Summed RSS can include shared pages more than once. The driver and cold
reference processes are outside the measured tree.

Inspect the slowest five events per operation and their component timings.
The clocks overlap. A p95 over 20 ms for comment changes, 30 ms for private
diagnostics or 250 ms through the watched test result fails the check.
The verifier also flags a 2 GiB excess or growth of 10% or more. These are
within-session quantiles. A single session cannot show run-to-run variance.

## Distinct edits in one running session

Build the editor highlighter as in the disk-save check. Then run the
following from the repository root, with Node 24+ on PATH.

```sh
python3 -B bench/v008/editor/distinct.py target/release/slime target/distinct-smoke.jsonl --smoke
python3 -B bench/v008/editor/distinct.py target/release/slime target/distinct.jsonl
python3 -B bench/v008/editor/distinct.py target/release/slime target/distinct.jsonl --verify
python3 -B bench/v008/editor/context_history.py target/release/slime
```

Use fresh output paths. Smoke performs 100 edits and nine deliberate
evidence mutations. The long session changes a small package 10,000
times, including 1,000 unresolved calls and their repairs. The signature
change updates twelve callers. Generated arguments, renames, comments,
private edits and logical reverts all have unique source text. The driver
keeps the editor, watcher and language server alive. It records the time
through both the HTTP save and the watcher result. A second clock measures
a full-text language server update through the symbol request, including
diagnostic delivery. Neither clock includes the independent cold CLI check,
which uses a fresh directory and cache at every step.

The verifier reconstructs the sources, checks reported errors and clean
repairs, rejects stale generations and duplicate revisions, and compares
the same ten early and ten late checkpoints used by the F100 checks. It
reports p95 against the applicable thresholds. It cannot establish process
independence, replicate the large F100 corpus or qualify a platform. Keep
the separate large-fixture checks. The target-specific context history
runs 500 other edits per target with fresh CLI lookup, persistent MCP and
definition requests for local and imported symbols. Pass `--smoke` for
six edits per target.

### Separate disk timing investigation

Use a fresh path for the per-write log and keep this instrumented run
separate from the performance decision. The preload runs only in the
editor server. It times staging, writing, flushing, verification and
rename. Every original operation still executes synchronously, including
the real file sync.

```sh
SLIME_SAVE_PHASES="$PWD/target/storage.jsonl" \
  NODE_OPTIONS="--import=$PWD/bench/v008/editor/save-phases.mjs" \
  node bench/v06/editor-save.mjs target/release/slime 1000 250 >target/diagnostic.jsonl
node bench/v008/editor/save-breakdown.mjs target/release/slime target/diagnostic.jsonl target/storage.jsonl
```

The analysis joins each changed save to a completed rename, requires
the two diagnostic control writes, and reports how many slow saves
spent over half their wall time inside file sync. The intervals overlap
other activity. Never sum the watcher, HTTP and file times.
