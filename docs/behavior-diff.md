# Compare observed behavior with `slime diff`

Run the same ordered inputs against two Slime files or packages. The CLI compiles each revision separately, starts a fresh VM for each and compares the named fields after every step. A final match cannot erase an earlier difference.

The MCP tool `slime_diff` takes `base`, `candidate` and `case` paths relative to the server’s working directory or as absolute paths. It returns the CLI JSON report and sets `isError` for a nonzero verdict. Read the report for the first difference and any missing coverage.

## Reproduce the application cases

From the repository root, run the following with Python 3 and a local Rust toolchain.

```fish
cargo build --locked -p slime-cli --release
python3 -B bench/v06/diff/run.py target/release/slime
```

[The runner](../bench/v06/diff/run.py) stages revisions in a fresh directory next to the executable. It retains the source, reduced case and JSON reports there. It checks the exit status and contents of each report. No checkout edits or network services are needed.

| Case | First observation | Verdict |
| --- | --- | --- |
| Same Shop twice | All watched fields agree for all three purchases | `equivalent_observations` |
| Shop receipt lookup misses prior IDs | On A's retry after B, the ledger changes from 7,500 to 12,000 cents | `needs_review` |
| Shop catalog raises a unit price from 1,500 to 1,600 cents | A's ledger changes from 4,500 to 4,800. All six changed observations have exact approvals | `intended_change` |
| Same price edit without approvals | A's ledger changes from 4,500 to 4,800 | `needs_review` |
| Studio cycles by two kinds and then undoes | Node zero changes from kind 1 to 2 after the cycle. Both watched fields agree after undo | `needs_review` |
| Both revisions request the host clock | No recorded Clock provider is available | `missing_coverage` |

The [Shop adapter](../bench/v06/diff/shop_adapter.slime) calls the application's actual in-memory receipt book and catalog. The duplicate-charge mutation deliberately breaks its receipt lookup. The [process recovery test](../apps/slime_shop/README.md) separately exercises HTTP, SQLite and process stops. Studio runs its own scene constructor, node edit and undo functions. Equality after undo applies to the declared projections only. A hidden redo history may still differ.

## Write a case

A [case file](../bench/v06/diff/studio.case) is UTF-8 with whitespace-separated tokens. Blank lines and lines beginning with `#` are ignored.

```text
case v1 studio_selection
init studio_init
watch state.nodes.0.kind state.history_cursor
step cycle studio_cycle_node_kind u32:0
step undo studio_undo
```

```fish
target/release/slime diff apps/slime_studio/core/src/main.slime apps/slime_studio/core/src/main.slime --case bench/v06/diff/studio.case --json
```

1. `case v1 NAME` identifies the scenario. Names and step IDs use ASCII letters, digits and underscores. IDs are unique within a case.
   The next directive can be `target native` (default) or `target web`. It selects the dependency graph and pointer width for both versions. The VM evaluates both cases. The JSON fields `target` and `backend` distinguish them. Prefixes and reduced cases preserve web selection. Generated Slime assertions use the selected graph for verification. Keep the case with them when a test depends on that target.
2. Optional `init FUNCTION` calls a zero-argument function once on each side. It returns a record or scalar. Every step then takes that state as its first `mut` parameter. Omit `init` to call ordinary functions directly.
3. `watch` lists observations in tie-breaking order. Use `state` or `result` followed by dot-separated field names or zero-based array and tuple indices. Each projection must resolve to a finite scalar after every step. A bare `result` watches a scalar return. `stdout` watches the exact bytes emitted by one step, represented as `hex:` followed by lowercase hexadecimal, up to 512 bytes.
4. Each `step ID FUNCTION [T:V ...]` supplies typed scalar arguments after the optional state. Supported types are `bool`, `i32`, `u32`, `i64`, `u64`, `f32` and `f64`. Large integers remain decimal strings in reports. Finite floats use round-trippable representations, including signed zero.
5. Optional `accept STEP PATH BEFORE AFTER` lines follow all steps. Both values must match the report exactly. For example, `accept buy_A state.shop.ledger_cents u64:4500 u64:4800` approves just that field on that purchase. [The full price case](../bench/v06/diff/price.case) demonstrates separate approvals. Any extra change or stale approval still requires review.

Cases are bounded to 64 KiB, 256 steps, 16 projections and 16 explicit arguments per call. The CLI compares every step in order using a single state per revision. It does not use binary search on possibly reconverging states.

## Review and automation

| Exit | JSON verdict | Meaning |
| --- | --- | --- |
| 0 | `equivalent_observations` | All declared observations matched and no approval was stale |
| 0 | `intended_change` | Every difference matched an exact before-and-after approval |
| 1 | `needs_review` | An observation changed without matching approval, or an expected transition did not occur |
| 4 | `missing_coverage` | Execution or projection was incomplete, even if the earlier steps agreed |

Require successful JSON parsing and schema version 1 before using a verdict. Invalid command lines, malformed cases, compilation errors and filesystem failures report diagnostics on stderr and exit nonzero without a verdict.

The JSON report lists `inputs`, a `compared` flag for each, `steps_compared`, `watch`, `differences`, `first_difference`, `first_review`, `last_compared_step_equal` and `missing`. Observation indices start at zero. `first_review` can follow an approved first difference. A stale approval can require review even if the two observed values agree. `repro` is an argument vector for the same working directory, with `slime` on PATH. BLAKE3 digests identify the input case and each source file or resolved package lock graph.

Use `--prefix PATH` to save the ordered steps through the first review item, or through the first difference for a fully approved change. The CLI keeps applicable approvals and refuses to overwrite existing files. Re-run the same command with the new `--case PATH` and omit `--prefix` to verify the shorter example. This preserves the original setup and preceding steps. It does not search arbitrary subsets.

Coverage is limited to the chosen VM projections. Missing functions, incompatible inputs, non-finite values, traps and unrecorded capabilities stop the comparison. Modules with foreign calls, secrets or fast math are excluded. The CLI does not infer expected behavior, instrument a deployed program, select recordings automatically, or replay arbitrary provider histories, world tapes or `.slimerun` files.

## From a session to a regression

Use `--reduce PATH` for a shorter case. It requires a complete comparison with a review item. It saves nothing for missing coverage, a fully approved change or equivalent observations. Each trial creates two new VMs. The search keeps the review step, all preceding steps with approvals, and the exact values of **every** watched field on both sides at the review step. A trap or a different first review disqualifies a trial. The original report still covers the entire input.

The search tries contiguous blocks and then individual steps, in order, with a limit of 128 trials. The JSON `reduction` object gives the path, prefix length, retained count, trial count and whether the search finished. Multiple equivalent histories can exist. The result makes no claim of global minimality.

When the original behavior is the contract you want to keep, pass the reduced case to `--keep-baseline PATH`. This explicit choice generates a Slime test containing calls and assertions for every watched value after each retained step. It appends the proposed source in memory to the root package entry or standalone file, checks both versions and requires a pass on the baseline and a failure at a generated assertion on the candidate. It writes a new test snippet only after both checks succeed. Append the snippet to the module that declares the step functions. The test needs neither the case file nor the CLI recording at run time.

Both commands return **1** for a reproduced unapproved difference. Check the JSON verdict and `reduction` or `verified_test` before using the output. Existing files are never overwritten. Generated assertions currently support integer and boolean inputs and observations, record fields and array indices. Mixed approvals, stdout, floating-point values and expressions the type checker cannot represent are excluded. For an intentional change, use exact approvals instead of freezing prior behavior.

The [application test](../bench/v06/diff/run.py) inserts 192 rejected requests and one subsequent purchase around Shop's A, B, retry-A sequence. The reducer keeps all three purchases in 40 trials. Dropping B would still trigger a double charge but produce different balances. The test checks ledger, stock, reservations, status and amount at all three steps. The identical Shop regression also fails when a replacement returns status 200 and the correct amount without updating inventory or the ledger. Studio checks node kind and undo history after both the edit and undo. Each generated test runs independently on copies of both versions with `slime test --offline --no-record` on the VM and JIT.

## Reading 0.0.8 change reports

The JSON from `slime diff`, the `slime_diff` MCP tool and **Slime: Compare Saved File Against Baseline** in VS Code includes an advisory `impact` object. It compares both verified modules, walks callers in the old and new direct-call graphs and reports unresolved indirect calls. The function summaries include parameter and return types, capability requirements, shared and mutable return origins, source byte ranges, GPU eligibility and allocation restrictions.

Use `inputs_before` and `inputs_after` to check BLAKE3 digests of the source snapshot and each embedded input. The file name in a function's `location` is the package-relative logical name, or `input.slime` for a standalone file. Line and Unicode scalar column start at one. The byte range is zero-based with an exclusive end. A missing source span gives a null location. These summaries contain neither asset bytes nor their filesystem paths.

Inspect `layout_changes` when named records change. Each side describes native, Wasm32, std140 and std430 sizes, alignment and field offsets. A null layout means the representation is unavailable. If a layout changes, the advisory set includes every local function. Function bodies may refer to unchanged type IDs even when a field moves. Duplicate display names and ambiguous edges are reported conservatively. A matching observation is not a compatibility guarantee. The impact report never authorizes test reuse.

### Follow shader dependencies

`affected_kernels` includes changed shader entry points and their transitive
callers in either compiled shader graph. For example, a change to a shared
pricing helper can change the compute shader even when the observed CPU
function returns the same value. Direct entry edits carry the source location,
stage and workgroup dimensions. Shader dependencies are separate from native
ABI consumers. A change to shared bindings, constants or storage layout can
mark every entry. Reordered IDs can also overestimate impact.

To check a Web-only provider, use a separate case for that target.

```text
case v1 web_price
target web
watch result
step price outer
```

[The adapter controls](../bench/v008/editor/) compare both graphs through all
three interfaces and execute the matching WebAssembly exports independently.
A static impact report cannot establish rendered output, frame cost or device
compatibility. It never authorizes skipping a test.

## Keeping an HTTP incident

Capture only synthetic or approved inputs. Review the expected contract independently of the candidate. With a trusted recording, a matching contract and a previously built instrumented candidate, run the following from the directory containing them.

```fish
slime keep incident.slimerun --expect policy.contract --out regression.slimecase
slime open regression.slimecase --json
slime rewind regression.slimecase --at end --json
slime test regression.slimecase --offline --candidate ./candidate --json
```

The inspector reads ordered event metadata without invoking a candidate or printing request bodies. In VS Code use **Slime: Inspect Retained Case**. MCP exposes the same data as `slime_inspect_case` and uses `slime_prove` for candidate evaluation. The case embeds the reviewed contract. Passing another contract is rejected.

### Inspect a recording before keeping it

```fish
slime open incident.slimerun --json
slime open regression.slimecase --json
```

For SLMRUN02 HTTP recordings the CLI and the `slime_inspect_case` MCP
tool return the same timeline of event names, request IDs, source spans
and sequence numbers. They omit bodies and SQL values. Treat identifiers
and paths as sensitive. Raw recordings have no case or contract digest.
Earlier SLMRUN01 files retain their session timeline.

Check both `complete` and `reconciled`. A recording can contain every
observed frame while leaving the owner of a database write uncertain.
Neither flag proves a repair. Use `slime prove` with an independent contract
to check a candidate.

The native HTTP recorder supports successive length-delimited exchanges
on one connection. Each exchange starts fresh counters and a fresh
request identity. It can also record pipelined HTTP/1.1 requests with
distinct explicit `X-Request-Id` values and length-delimited final replies
in request order. The recorder buffers up to 64 additional pending
exchanges across all sockets. Ambiguous framing, missing or duplicate
pipeline identities, an early close, or exceeding that pool makes the
capture incomplete. HEAD, CONNECT and interim responses are outside
this pipeline support. These controls test capture at the socket callbacks.
They do not establish that a particular service accepts pipelining.

When requests overlap on one or several connections, the recorder labels shared
database effects with `request_scope = "overlap"` and an empty request ID
until the last response. Heap counters still measure the entire process
during each request window. For a shared transaction, serial replay returns
`missing_input:transaction_ownership` instead of assigning a commit to the
last arrival. The [W5 batch audit](../bench/v008/cases/record_perf.md)
can independently check which receipts appeared in each committed snapshot.

### Choose what may reach disk

A native service built with `--record-runtime` starts recording when given
`SLIME_RECORD_OUT` or `--record-out`. Use a fresh private path. Set
`SLIME_RECORD_POLICY` or `--record-policy` to the recording policy on that
same process. The recording policy controls capture. The `.contract` file
passed to `slime keep --expect` specifies what replay must prove.

Native recording accepts a policy up to 64 KiB. Use double-quoted strings
without escapes, decimal integers and lists of quoted field names. Invalid
keys, duplicate keys, malformed lists and unreadable files disable recording.
With no policy and an explicit output, capture defaults to `mode = "all"`.
Use `"failed"` for failed runs or `"off"` to suppress output.

`max_bytes` limits the combined payloads and 22-byte frame prefixes to at
most 16 MiB. The archive header is separate. Once a frame cannot fit, all
later frames are dropped and replay reports incomplete evidence. A private
temporary file is published only after successful writes and close.
Use a fresh output for each run. A failed write can leave an older file
in place. This does not guarantee persistence across power loss.

Set `max_retained` to cap the number of `.slimerun` entries in a private
local output directory. Use a fresh `.slimerun` filename. Zero prevents
publication. Native writers sharing that policy lock the directory before
counting and publishing. They never evict earlier recordings. A full
directory, an existing destination or a filesystem without directory
locking and hard links prevents publication. Explicitly exported cases
and other directories are outside this limit.

Set `max_ring_events` to bound the number of native frames, including
startup and SQL events. The first frame over that limit marks the run
incomplete with `ring_overflow`. The recorder counts omitted frames and
bytes. Zero keeps only the archive header. A retained case made from a
partial run still cannot prove a fix.

Native recording covers the process, including shared SQLite state.
The portable controls `target_requests`, `capture_unrelated`, `allow_fields`
and `allow_share` disable native recording with a diagnostic whenever
present, even with an empty list or a false value. The service continues.
Check the diagnostic and confirm a fresh recording exists before relying
on it. Use [the synthetic native Shop policy](../apps/slime_shop/record-native.toml)
only for synthetic trials. Its 320 frames cover the 20-exchange trial.
The [portable Shop policy](../apps/slime_shop/record.toml) keeps its
64-event limit and request selectors. Keep both kinds of recordings private.

Native HTTP capture masks denied JSON values, including nested containers,
before writing them. A denied URL query masks the request target or affected
header and both bodies. Under `[redaction]`, add `"raw_body"` to
`deny_fields` for unstructured content. Add `"path"` when a URL path may
carry private data. This withholds the whole target, request headers and
both bodies, replaces the HTTP request identity with a synthetic ID and
makes replay inconclusive. Database fields, lengths and timing may still
reveal information. Use synthetic fixtures and review the whole recording.
[Run the redaction probes](../bench/v008/cases/purchases/README.md#check-recording-redaction)
to check captured bytes and the direct and retained verdicts.

**Upgrading a recorder** requires rebuilding the service that writes the
recording. Existing `.slimerun` and `.slimecase` files retain their original
bytes. Neither opening a recording nor wrapping it in a new case scrubs it.
Keep old captures private and record a fresh synthetic incident if necessary.
Treat replacement inputs as a new case with separately reviewed expectations.

### Locate the transaction in a candidate

With `--record-runtime`, native database events can include a source basename,
function, line and column. `slime open` shows the recorded program's locations.
The JSON from a new failed proof can also contain `candidate_source`. Match
`candidate_sha256` to the executable you are investigating before using those
locations. The candidate may have moved or renamed functions since capture.

For a mismatch observed immediately after a response, or a commit despite
cancellation, the report points to the sole transaction outcome when available.
For a request with multiple outcomes it leaves the primary location empty.
Inspect `candidate_source.writes` for up to 16 prepared executions with changed
rows, in request order. Each carries a sequence number, row count and location.
`omitted_writes` counts additional or unlocated qualifying executions. Writes may
have rolled back. These locations guide investigation. An independent database
read determines the observed difference. Missing source information leaves the
verdict unchanged. Older recordings can have no locations at all.

### Reduce a regression

To attempt a smaller regression, add `--reduce-with ./broken` to the keep command and choose a fresh output name. This runs the supplied program more than once. The reducer must reproduce the initial failure with the same request, expected and observed values, first wrong effect and candidate digest. It reports before/after request counts and recording bytes. A contract requiring every request can preclude any reduction. Confirm the result against a known repair too.

The format begins with the eight bytes `SLMCASE1`, a little-endian 32-bit contract length and a 32-byte BLAKE3 checksum over the length, contract and recording. The UTF-8 contract is followed by the recorded `SLMRUN02` bytes. Integrity is independent of trust. Use only trusted candidates. Offline execution can create a disposable local database and start a loopback server. See the [working example](../apps/dispatch/replay/README.md).

### Run the retained test as Slime

Keep the recording and the generated test together. The filenames share a stem. From the directory containing the case, run

```fish
slime keep regression.slimecase --out regression.slime --max-opens 30
slime test regression.slime --offline --candidate ./candidate --json
```

The CLI checks the SHA-256 of the companion and the generated test form before starting the candidate. It binds the contract result and measured handle count as typed values and runs the assertions in the Slime VM. It never copies request data into the program. Only the generated form is supported. Keep both files under review because the digest cannot establish who authorized a change. Export refuses to overwrite an existing file.

Omit `--max-opens` to check the contract alone. A limit requires a contract with handle cleanup enabled. The count covers the whole execution, including startup, probes and shutdown. A higher count fails even if the durable result is correct. Missing measurements leave the test inconclusive unless a violation is already known. The outer verdict includes the budget, while `proof` contains the original contract result. Exit codes are 0 for pass, 1 for failure and 4 for inconclusive.

MCP `slime_prove` accepts the companion `.slime` path and an explicit candidate. It returns the same structured verdict, with `isError` set for failures and inconclusive results. For budgets inside the reviewed contract, see [per-request allocation and live-byte checks](../bench/v008/cases/README.md#request-heap-limits) and [native HTTP field copies](../bench/v008/cases/README.md#native-http-field-copies).

## Jump to the affected source

Run **Slime: Review Package or File Changes** with the matching development extension. Choose the two files or package manifests and an observation case. Search for a caller, a changed record or a capability. Select a result to open the checked source, or open the full JSON. A layout can change even when all watched values agree. The [importer example and verification steps](../bench/v008/editor/) demonstrate the difference.
