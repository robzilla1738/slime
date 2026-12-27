# Native repair qualification

For recording costs, follow the [paired protocol](record_perf.md) and [verify the results offline](record_perf_verify.md).

Run from the repository root after building the release CLI. Use a normal Python 3 interpreter with assertions enabled. These tests also need the native compiler, the SQLite CLI and local loopback. They build and launch trusted local candidates.

```sh
python3 -B bench/v008/cases/dispatch.py
python3 -B bench/v008/cases/shop.py
python3 -B bench/v008/cases/w5.py
```

Each script captures a real faulty native server, retains that capture with an independent contract and tests the same binary via both `slime prove` and `slime test --offline`. The two reports must agree on verdict, expected and actual values, missing evidence, candidate digest and first divergence. Negative contract controls change individual receipts, statuses, per-request values and the validation probe. Additional controls with missing identities, unknown request selectors and wrong schemas must be inconclusive.

| Service | Fault | Independent check |
| --- | --- | --- |
| Dispatch | Reservation increments version twice and cancellation masks the error. | The test checks the intermediate version using SQLite, then checks the final rows and client receipts. |
| Shop | An identical retry causes another debit. A cosmetic fix restores the response but leaves the extra charge. | Both binaries must fail on the retry with 12,000 cents recorded against 7,500 expected. |
| W5 | Each stored order costs an extra cent. | Both client receipts and the ledger are correct. SQLite finds 20 cents of orders against an 18-cent ledger. |

A retained synthetic Dispatch incident and two-build demo are available in [apps/dispatch/replay](../../../apps/dispatch/replay/README.md).

## Generated source campaign

The runner snapshots the service template before the first build and refuses to report success if the template, contract or compiler changes underneath it. The auditor independently reconstructs every mutated source and compares its digest. Reports from before template pinning can describe a past experiment but cannot pass this check. Use a clean checkout and a new report path per run.

The default campaign draws a fresh seed after the service and contract are chosen. Each run builds 102 distinct Slime sources for **one** service. The generator edits a real prepared SQL statement in each program. It uses five equivalent integer transformations, validates their behavior against SQLite independently, and compares the first wrong request and value against the generated expectation. All compilation and replay occurs in fresh temporary directories. Each report includes the seed, input and compiler digests, and every source and binary digest.

```sh
python3 -B bench/v008/cases/campaign.py dispatch --jobs 2 --out target/v008-campaign-dispatch.json
python3 -B bench/v008/cases/campaign.py shop --jobs 2 --out target/v008-campaign-shop.json
python3 -B bench/v008/cases/campaign.py w5 --jobs 2 --out target/v008-campaign-w5.json
```

- 34 valid changes preserve the stored value and must pass.
- 34 invalid changes corrupt it by a known amount and must fail on the correct request.
- 34 incomplete changes preserve it but lack runtime recording. Each must be inconclusive for missing lifecycle evidence.

Use `--groups 1` for a three-build smoke run, `--seed N` to repeat a source set or `--capture FILE` to reuse an existing faulty recording for the service. Reports require a new output path. A smoke run does not satisfy the full campaign.

The campaign covers generated arithmetic and recording availability. It does not establish behavior for arbitrary algorithms, crash schedules, external services, distributed transactions or hostile executables. HTTP replay uses temporary SQLite state and local loopback. Candidate execution is not an operating-system sandbox.

Use the exact compiler binary from the run to audit all reports together. The audit checks that each service used its own incident, all source and binary digests are distinct within each service, the checked-in contracts still match, and the first observed mismatch agrees with an independent prediction for every negative case.

```sh
python3 -B bench/v008/cases/audit.py --slime target/release/slime target/v008-campaign-dispatch.json target/v008-campaign-shop.json target/v008-campaign-w5.json
```

## Exchange a Dispatch recording

On the recording machine, use the same source tree to generate a synthetic incident.

```fish
python3 -B bench/v008/cases/dispatch.py --export target/origin.slimecase
slime open target/origin.slimecase --json
```

Review and transfer only the case to the second host. Put it at the same relative location or adjust the path. The receiving host must use its own compiler and locally built executables.

```fish
python3 -B apps/dispatch/replay/reproduce.py --case target/origin.slimecase --report target/replayed.json
```

Compare the case SHA-256 before interpreting the results. Local executable hashes can differ across operating systems. Check the request, row, column, expected and actual values, and measured cleanup. Repeat in the opposite direction.

## Dispatch request ordering, rollback and cancellation

```fish
python3 -B bench/v008/cases/history.py --out target/v008-dispatch-history.json
```

The runner uses an existing Slime CLI and compiles eight native development builds in temporary projects. Pass `--slime /path/to/slime` to select another CLI. Run with assertions enabled and choose a fresh report path, or omit `--out` for a console-only run.

Each of five faulty servers records a real HTTP incident. An independent client checks the status and exact receipt bytes after every request. It reopens SQLite after each response and again after shutdown to observe capacity, version, reservation state, the original receipt and the ordered outbox. A separate reader checks the transaction outcome frames. The repaired binary must return the same HTTP observations. Both `prove` and retained `test --offline` must reject the fault at the expected request and accept the repair.

| Fault | First divergence | Repair |
| --- | --- | --- |
| A conflicting reservation commits a bad version. The winner’s retry silently restores it. | `rival` stores version 2 instead of 1. | Stage the same write but roll back the conflict. |
| A retry increments the version early. Cancellation then skips its increment. | `retry` stores version 2 instead of 1. | Let cancellation own the second increment. |
| A repeated cancellation restores the same slot twice. | `repeat` leaves capacity 2 instead of 1. | Return the existing cancellation result without another update. |
| Cancellation returns 503 after staging all writes but commits them anyway. | `cancel` leaves capacity 1 instead of 0. | Roll back the capacity, reservation flag and outbox event on both failed attempts. |
| An extra transaction commits before the normal operation. All observed rows and replies agree. | `reserve` has two commits. | Commit once per successful request. |

The report includes binary, incident, contract and retained-case digests, response body hashes, per-request rows and transaction outcomes. This covers serial HTTP cancellation of reservations on SQLite. Task cancellation, concurrent scheduling, power loss and distributed transactions require separate tests.


## W5 storage errors and persistent connections

Run the real native service against the [connection regression](../../../apps/order_service/slime_native/verify_connections.mjs). The test forces SQLite to return a storage error after admission, then checks the database, the replies and recovery of all eight slots. It also issues 257 requests to check the last response on a persistent connection and the next connection. The full qualification script includes this regression.

```fish
env SLIME="$PWD/target/release/slime" SLIME_ORDER_FAULT_INJECT=1 bash apps/order_service/slime_native/build.sh "$PWD/target/order-check"
env SLIME_ORDER_BIN="$PWD/target/order-check/slime_order" node --test apps/order_service/slime_native/verify_connections.mjs
```

The separate 30-second stress test in `verify_extras.mjs` treats a reset of any measured request as unexpected, including fresh connections during bursts. The deliberate partial disconnects remain a separate workload. Record errors by phase, socket reuse and timing. Descriptor and resident memory samples are independent of allocation leak analysis. No leak result is implied by missing data.

For an independent transport control, run the same client against a local Node HTTP echo server. Each wave sends 80 fresh requests without pacing or retries. The output contains one JSON object per wave. The command exits nonzero on any error, missing socket, or mismatched echo.

```fish
node --test apps/order_service/slime_native/http_client.test.mjs
node apps/order_service/slime_native/loopback_control.mjs 1
```

The optional argument sets the wave count. For each failure, `peer` records the last server event observed for that client port during the wave. A null value means no matching accept was observed. A flushed write only proves the server handed bytes to its transport. This control shares a Node event loop between client and server and omits W5's database, steady clients and intentional disconnects. It cannot clear a failed W5 run or identify the source of a reset on its own.

### Mixed HTTP control

Use this control to distinguish a Slime-specific error from one that also
occurs without Slime. The second command runs the native gate. Keep both
outputs, including failures, in a new directory for each trial.

```fish
set out (mktemp -d)
node apps/order_service/slime_native/mixed_control.mjs 110 > "$out/echo.json"
env SLIME_ORDER_BIN="$PWD/target/order-check/slime_order" EXTRAS_JSON="$out/native.json" node apps/order_service/slime_native/verify_extras.mjs
```

The control uses the same [client cycle](../../../apps/order_service/slime_native/soak_traffic.mjs)
with a Node echo server on a separate event loop. After 50,000 warm-up
requests, each wave sends ten rounds of 16 steady requests, two sets of
eight partial writes and a health check after each set, then 80 concurrent
fresh requests. The partial connection closes after both the 5 ms timer
and the local write callback have completed. A local write alone cannot
prove remote receipt. The control checks all echoed bodies and counts the
partial requests observed by the server. It exits nonzero on a mismatch.

For each failure, `connections` contains observed accept lifetimes for the
client port. A reused port can have several. `request` uses the exact body
ID to correlate a completed request with the server. An empty list means
no matching accept was observed. These are application observations, not
packet traces. They cannot attribute a reset to a particular component.

The control runs a fixed number of waves with no storage. The native test
uses a fixed duration, SQLite, admission limits and process sampling.
Never compare their throughput or replace a failed native trial with a
control result. The earlier burst-only control remains useful in isolation.

## Shop overlapping clients and cancellation

```fish
python3 -B bench/v008/cases/shop_schedule.py --out target/v008-shop-schedule.json
```

The harness builds three native development binaries sequentially. Two faults are compiled into separate copies of Shop. The unmodified service is the repair. For each incident the harness retains the faulty recording and contract, reads the requests back from the resulting `.slimecase`, and replays them against both binaries. A separate schedule binds the case, contract and recording digests to the client actions at Shop’s existing `before_commit` barrier. Wrong half-close targets and mismatched archive hashes must be rejected before replay.

- **Overlapping requests.** B arrives while A is waiting to commit. A retry arrives while B is waiting to commit. The faulty server returns identical receipts but debits A twice. SQLite shows 12,000 cents instead of 7,500. Both `prove` and retained `test --offline` reproduce the defect at `A_retry` in admitted order and accept the unmodified service.
- **Cancellation before commit.** A retry is already queued, with its last byte withheld. The first client closes its write half after the server stages the receipt and debit. A separate SQLite reader observes the result of the 499 before releasing the retry. The fault commits 4,500 cents. The repair rolls back to zero. Both end with identical 499 and 201 replies, one receipt and 4,500 cents after retry. Checking only the final rows would miss the error.

The JSON report includes exact SQLite observations, transaction outcomes, receipts, first divergent ledger values, serial CLI verdicts and digests. Temporary recordings and executables stay local to the run. Shop serializes its handlers. This exercises overlapping TCP clients and a controlled disconnect, without proving parallel database execution or arbitrary task scheduling.

The CLI and retained test also replay a cancellation on the first or a later request. In [the later case](shop_cancel_late.contract), B commits 3,000 cents before A disconnects. Charging A before its retry produces exactly the same receipts and final balance as the repair. The intermediate ledger exposes the extra 4,500 cents. Selecting B instead yields insufficient evidence. The v2 contract names the request under `[half_close]` with `A = "before_commit"`. For a later request the CLI supplies the selector in `SLIME_STOP_REQUEST`. Shop only announces the barrier before commit for the matching `x-request-id`. Without the selector the original first-request protocol applies. The CLI half-closes the stream and signals `await_eof`. Shop waits for a real socket result under the original deadline. The recorder must observe EOF on the request connection inside the transaction, followed by its outcome and the 499 response. A committed cancellation fails even if later data looks right. Without evidence the CLI cannot certify the repair. The CLI sends the retry serially. The separate harness still verifies queueing and partial sends.

## Request heap limits

```fish
python3 -B bench/v008/cases/heap.py --slime target/release/slime --out target/dispatch-heap.json
python3 -B bench/v008/cases/shop_heap.py --slime target/release/slime --out target/shop-heap.json
```

The Dispatch harness checks all six request windows, including a validation probe. It builds a second server that copies the response headers once per request. Both return the same replies and produce the same durable state. A baseline-derived exact boundary must pass and one less must fail. A candidate without recording must stay inconclusive. CLI, MCP and the readable regression must agree. Optionally supply `--legacy /path/to/earlier/slime` to build a pre-counter candidate with handle events. It must pass its old policy and remain inconclusive under the new limits. These are sensitivity controls. Use independently reviewed fixed limits for an application release.

The Shop harness captures the real double debit, verifies that the faulty server fails the durable contract, and measures two successful orders, a receipt retry and a rejected order (409) on the repair. Two temporary builds change only the retry or the rejection. Both preserve HTTP and durable outcomes. Each allocates one temporary string immediately before sending the reply, drops it and holds separate strings through the write.

| Modified window | Temporary bytes | Bytes held through response | Extra allocations | Extra bytes requested |
| --- | ---: | ---: | ---: | ---: |
| `A_retry` | 8,191 | 506 | 24 | 8,697 |
| `probe_invalid` | 4,093 | 765 | 18 | 4,858 |

These deltas come from the inserted string lengths. The predicted peak is the larger of the healthy peak and the healthy end balance plus the temporary bytes. Only the held strings contribute to the final balance. All other windows must match the healthy service exactly. Direct and retained proof check exact and one-below limits for each metric. The Shop allocation-count and new-live controls also check the readable companion and MCP, including an uninstrumented candidate. Output files use exclusive creation, so choose fresh paths for repeat runs.

In a v2 native contract, add any of the following keys under `[contract]`. The following example values illustrate units and scope.

```toml
max_request_allocations = 28
max_request_allocated_bytes = 1106
max_request_peak_live_bytes = 1024
max_request_peak_new_live_bytes = 768
max_request_new_live_end_bytes = 512
```

All requests and cleanup evidence must be required. Run with a trusted native candidate built using `--record-runtime`. Inspect `slime_heap.requests` in the proof JSON. The count includes zero-byte requests. Allocated bytes sum requested sizes. The peak includes bytes still live at the start. Each window opens when the recorder recognizes a complete request and closes when it recognizes a complete reply. Incoming data before recognition and cleanup after the reply are outside this interval. The process-wide counters cover generated Slime allocator calls and releases. Other threads can contribute. The proof checker requires serial request windows with matching handles.

Two limits isolate allocations made inside the window. `peak_new_live_bytes` is the largest number of those bytes simultaneously live. `new_live_end_bytes` counts the subset still live at the response boundary. A later cleanup can release those bytes normally. These counters overlap the process-wide measurements and should never be added to them.

For example, start with 11 live bytes, allocate 5, release the original 11, then allocate 9 more before replying. The process peak is 16. Subtracting the starting 11 gives 5, while the new peak and new end balance are both 14. The recorder uses allocation lifetimes to distinguish these cases.

Existing contracts continue to work. When replaying an older candidate the new fields can be `null`. A contract requiring either new limit returns inconclusive if the measurement is absent. Rebuild the candidate with the current compiler and `--record-runtime`, inspect a healthy replay, then retain a new case with the selected limits. Use the same compiler revision to regenerate the benchmark evidence.

The observer leaves pointers unchanged. Allocations in the C runtime, database, other libraries, stack, GPU and recorder are outside its scope. Foreign code freeing Slime memory directly bypasses the release hook. Such transfers can inflate live bytes. Observed address reuse or metadata loss invalidates measurements. Missing, incomplete or inconsistent evidence cannot justify passing a required limit. For process memory, measure the [separate process-tree ledger](../resources/README.md).

## Native HTTP field copies

Parsing the same request twice can produce identical replies and database
rows while doubling the number of bytes copied by the HTTP bridge. Run the
Dispatch control from the repository root with a current 0.0.8 CLI, LLVM
and SQLite. Choose a fresh report path.

```fish
python3 -B bench/v008/cases/heap.py --slime target/debug/slime --out target/dispatch-copy.json
```

The runner also exercises the heap limits above. In the report, compare
`http_copies.baseline.requests` with `http_copies.repeated.requests`.
For the frozen replay with a five-digit loopback port, the first reservation
copies 13 nonempty fields totaling 175 bytes. The second parse raises those
totals to 26 and 350. Generated Slime heap counters remain identical. The
[verifier](../verify/heap_evidence.py) derives the expected lengths from
the request fields independently.

To make a limit enforceable, add the following key to the existing
`[contract]` section of a copy of [dispatch.contract](dispatch.contract).
This example uses the measured maximum for that fixture. Measure your
own inputs before choosing a ceiling.

```toml
max_request_http_copy_bytes = 175
```

The limit requires a v2 native contract with `require_all_requests = true`
and `require_handle_cleanup = true`. It applies separately to each request,
including the validation probe. Equality passes. A ceiling of 174 fails on
`reserve` with `E_REQUEST_HTTP_COPY_BUDGET`, expected 174 and actual 175.
The proof JSON exposes `http_copies.complete`, `gap` and ordered `requests`
with `request_id`, `operations` and `bytes`. In a readable companion's
report, look under `proof.http_copies`.

**Scope.** Count successful nonempty copies of the method, target, header
names and values, and body into storage owned by `Http.parse_request`.
The recorder observes the entire process from recognition of a complete
request through recognition of its complete response. Other threads can
contribute. Replay requires serial windows and matching handles. This
excludes parser scratch space, application copies, network transfers and
response encoding. Keep transfer bytes separate from allocations and RSS.

**Migration.** Rebuild the candidate with the current CLI and
`--record-runtime`. An older recording can supply the inputs because the
counter measures the new candidate during replay. An older candidate can
still pass a contract without the limit. If a required counter is missing,
an otherwise clean run is inconclusive (exit 4). A candidate with older
heap instrumentation alone reports `missing_input:http_copies`. A plain
binary can lack lifecycle evidence too. To change a retained contract,
create a new case from the reviewed recording and the revised contract,
then regenerate any readable companion. [See the retention commands](../../../docs/behavior-diff.md#keeping-an-http-incident).

## Interrupted native replay

Run `python3 -B bench/v008/cases/interrupted.py --slime target/release/slime`.
The native candidates close the connection during either the second request
or the later validation probe. Direct replay and the retained test must
both preserve the earlier wrong version when it was observed. With a
correct prefix the verdict is inconclusive. Inspect `interrupted_request`,
`missing_evidence` and the ordered prefix in `confidence_scope.covered_requests`.
Neither outcome claims to have checked the remaining contract.

## Diagnosing candidate startup

On Unix, run the Shop HTTP, W5 or Dispatch campaign with
`env SLIME_TRACE_STARTUP=1` to observe launch progress. Shop and Dispatch
mark entry, database open, schema initialization, listener bind and port
discovery. W5 also identifies worker and writer progress.
The CLI reports connection attempts, last
socket error and process status on timeout. The trace accepts only seven
fixed progress names from the candidate. It reads at most 4 KiB before
teardown. A missing marker cannot establish where a child stopped. A
marker is self-reported and never affects the verdict. This mode routes
candidate stderr through a nonblocking socket. Leave it off for timing.

The full qualification script enables startup markers only within the
three-service correctness matrix. It sets `SLIME_LAUNCH_EVIDENCE` to a
fresh subdirectory. When a matrix candidate cannot launch, the harness
keeps a non-executable copy of the exact binary, synthetic recording,
contract and retained case alongside `launch.json`. This file lists their
digests, the attempted command and the bounded launch diagnostic. A failed
launch always fails the matrix, including for a variant expected to lack
coverage. Preserve that directory for diagnosis. Never execute a candidate
from an untrusted artifact. The separate load test keeps its normal I/O.

Run `python3 -B bench/v008/cases/startup.py --slime target/release/slime`
to reproduce a writer that cannot announce readiness. The program must
stay inconclusive after the five-second deadline. No arbitrary stderr may
appear in the JSON. The two-hour service run is separate.

## Matching fresh W5 connections to accepts

On a quiet host, use Node 24 and a fresh output directory.

```fish
python3 -B bench/v008/cases/test_w5_peers.py
python3 -B bench/v008/cases/w5_peers.py --slime target/release/slime --out target/w5-peers
```

This diagnostic builds a temporary copy of the Slime service. It emits
the remote port at all four successful accept sites. The standard 30-second
workload records each fresh burst client's local port. Read `summary.json`
for the matched, absent and ambiguous counts and `trace.json` for the
observations. Multiple observations of one port can make a match ambiguous.
An absent port means no successful accept was observed for it. It does
not tell us which component reset a socket. A missing successful control
invalidates the comparison.

The script preserves the workload's exit status on load failures. A
diagnostic run cannot supply paired benchmark results. Repeat the normal
unmodified service check separately for release qualification.

### Check for earlier client port use

Read the saved trace without connecting to the service.

```fish
python3 -B bench/v008/cases/test_w5_tuples.py
python3 -B bench/v008/cases/w5_tuples.py target/w5-peers/trace.json
```

The accept diagnostic also records local ports and monotonic times for
new client sockets, including partial writes and health checks. Repeated
requests on one pooled socket count once. The loopback addresses and
server port stay fixed within a trial. A prior use means another socket
on that local port finished connecting before the current request started.
The phase counts can overlap. Earlier traces without client history report
`prior_client_connections` as null.

Compare resets and other burst requests, the zero-based submission position
and the last connection time of each wave. Slow connections can also
succeed. Neither a repeated port nor a delayed connection proves what
caused a reset. The report cannot account for sockets outside this run,
failed connects without a client port, or packets in transit. The audit
does not change the original workload verdict.

### Compare a second loopback listener during W5

Run on a quiet machine with Node 24. Pick a new directory. The first
command propagates a failed W5 verdict. Inspect the saved trace even on
failure.

```fish
python3 -B bench/v008/cases/w5_loopback.py --slime target/release/slime --out target/w5-probe
python3 -B bench/v008/cases/w5_loopback_report.py target/w5-probe
python3 -B bench/v008/verify/w5_imports.py target/w5-probe/native/run.json.imports target/w5-probe/native/slime_order
```

A separate Python process connects to its own listener on another port,
exchanges one byte in each direction, closes the socket and waits 25 ms.
Only the connect call is timed. The recorder runs through the build and
load test. The extra connections change the host workload. Keep this
diagnostic separate from qualification.

For each burst of 80 requests, compare the first client submission through
the last connect callback with the independent samples. The report takes
the nearest probe start within 40 ms of the first submission. Missing
samples stay missing. It also counts overlapping connects taking at least
10 ms. Longer waves have more chances for overlap. Clean waves are split
at 100 ms. These cutoffs describe observations and never change a verdict.
The report checks time alignment at the end of the trace. It cannot
exclude clock movement in the middle or prove which process caused a delay.

### Independent W5 receipt audit

Use Node 24 and a fresh output directory. When `EXTRAS_JSON` is set,
`verify_extras.mjs` also writes a sibling directory with the suffix
`.imports`. It keeps the client results and a SQLite backup for both the
shutdown and short load trials. The server has stopped before each backup.
The full verifier requires these records, even when every total agrees.
The shutdown and 30-second load checks run sequentially on separate
databases. Both must pass. A failure in either prevents a combined report.
The standalone audit checks both and exits nonzero on missing evidence.

In `shutdown.json`, `signal` records the request counts just before SIGTERM
and the first 16 clients' start, connection (if observed) and completion
times. Times are milliseconds relative to the first wave's start. The
40 ms timer starts after the first wave is submitted. A socket error
observed after SIGTERM may belong to an earlier connection attempt.
Require at least one acknowledged and one outstanding request at the
signal. Preserve all 320 or more submissions when diagnosing a failure.

Full qualification also checks the first wave against the counts taken
at the signal. It counts successful prewarm IDs directly from the client
records and checks that the preceding batch was below 50,000 successes.
The short load report retains each fresh wave in `soak.burst_waves`.
The verifier checks every starting ID, all 80 fresh sockets per wave and
the maximum connect time, as well as samples from warmup and both RSS
windows. A failed or missing observation blocks the full receipt.

To investigate one run in fish, set `order` to its order directory.

```fish
python3 -B bench/v008/verify/w5_imports.py "$order/load.json.imports" "$order/slime_order"
```

The command reopens each snapshot read-only. It reconstructs the payload
hash for every one-cent order, verifies the request insertion order,
ledger, decisions, client replies and rejected IDs, and reports unexpected
transport errors. A 504 may race a commit. A rejected 429 or 503 must
never commit. A disconnect after the planned shutdown is distinct from a
reset during load. The command exits nonzero for unexpected results,
missing data or zero acknowledged requests. Its success alone cannot
clear the workload, timing, memory or descriptor gates.

## W5 pipeline and writer barriers

Use a fresh directory. The service under test includes recording and fault
injection. Keep the default load binary separate.

```sh
out=$(mktemp -d "$PWD/target/w5-wire.XXXXXX")
bin="$PWD/target/release/slime"
SLIME="$bin" SLIME_ORDER_RECORD=1 SLIME_ORDER_FAULT_INJECT=1 \
  bash apps/order_service/slime_native/build.sh "$out/server"
python3 -B bench/v008/cases/pipeline.py "$bin" "$out/server/slime_order" "$out/run"
python3 -B bench/v008/cases/pipeline.py --verify "$bin" "$out/server/slime_order" "$out/run"
```

On a single real connection all three starts must precede the first response.
A and B add 7 and 11 cents. A_retry has its own wire ID and must return
the original 7-cent receipt. Check response order, transaction snapshots
and the final SQLite rows independently. The archive has no job-to-transaction
ownership proof. Both direct and retained replay must return exit 4 with
`missing_input:transaction_ownership`. Repeated or absent IDs on overlapping
requests and a partly received pipeline must leave visible gaps.

While the writer is paused, fragment a header and body, send more than one
input slot of valid requests, and drive the reactor with independent health
requests. Verify all eleven replies. Also cancel a queued write, reuse the
only connection slot before a pending job returns, and interrupt the process
on either side of commit. SQLite backups preserve the paused, stopped and
retried states for reinspection. After each restart check the exact receipt
and reject a conflicting payload. Process death exercises SQLite recovery
on a live host. It makes no claim about a power failure.

For a shared commit, the W5 `batch` fault pauses one writer after begin.
The runner fills its other slot on another socket and checks a rejected
third import. The second barrier fires only with at least two staged job
slots in the same transaction. An independent SQLite reader sees neither
write at this point. The positive control checks a single commit, both
ordered receipts and the two socket generations. Cancelling either member
must roll back the whole transaction and return 503 to the surviving
sibling. A separate process death at this barrier must leave no writes.
All four paths reopen SQLite before and after restart and retry both keys.
Shared work retains its overlap label. These checks establish the durable
receipt changes in this workload and leave ownership of individual reads
unassigned.
