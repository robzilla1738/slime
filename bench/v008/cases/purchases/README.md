# Equal bodies, different purchases

A loopback cash register accepts a canonical `POST /purchases` body such as `{"cents":379}`. A positive decimal `X-Request-Id` identifies the purchase. Two buyers may pay the same amount. Repeating a key and amount returns the stored receipt. Reusing a key for a different amount returns 409.

The [native Slime service](service.slime) uses public HTTP, TCP and SQLite APIs. It looks up the purchase key inside a transaction, inserts a new row only when needed and commits before sending a receipt. It accepts a deliberately narrow wire format. It is a local semantics example, with no authentication or payment processor.

## Replay the saved incident

From the repository root, use a Slime 0.0.8 compiler, the native LLVM toolchain and the SQLite CLI.

```fish
set d bench/v008/cases/purchases
target/release/slime test $d/purchases.slime --offline --candidate $d/service.slime --json
```

The [readable test](purchases.slime) pins the companion [case](purchases.slimecase). The case contains a capture of the faulty native service and an independently authored [contract](purchases.contract). It requires two distinct 201 receipts, committed rows for keys 4101 and 4102 with 379 cents each, atomic transactions and complete observed handle cleanup. There is no retry declaration. The saved test needs no original database or running service. Offline proof starts its own candidate on loopback.

## Recreate the experiment

Use a new output directory. Python runs the clients and independent SQLite checks. All three servers are compiled from Slime.

```fish
python3 -B bench/v008/cases/purchases/run.py --slime target/release/slime --out target/purchase-proof
```

| Candidate | Receipt on request 4102 | Stored purchase IDs | Expected verdict |
| --- | --- | --- | --- |
| Keyed by amount | 4101 | 4101 | Durable mismatch |
| Receipt-only patch | 4102 | 4101 | Durable mismatch |
| Keyed by request ID | 4102 | 4101, 4102 | Pass |

The harness checks the actual recorded request bodies, transaction outcomes and replies. It reads SQLite independently after each request and after shutdown. Following a restart it exercises an actual retry, a conflicting amount, a rejected zero amount and a new 801-cent purchase. These extra checks leave the two-request recording untouched.

Each candidate goes through direct proof, retained-case replay and companion replay via CLI and MCP. The harness also checks the saved case against each fresh candidate. The two faulty builds must fail at `purchases.4102.cents`, after response 4102. A deliberately incorrect contract declaring request 4102 a retry must reject the fixed candidate for a receipt mismatch.

The [receipt](receipt.json) records one run's hashes, HTTP and SQLite observations, verdicts and handle counts. Fresh captures contain new timestamps. Compare their outcomes, not their binary hashes, across runs.

## Reduce a live recording

Run the separate reduction experiment in a fresh directory.

```fish
python3 -B bench/v008/cases/purchases/reduce.py --slime target/debug/slime --out target/purchases-reduction
```

The experiment extends the register with a readiness probe and a deliberately
state-changing GET. Both paths have explicit expected statuses. Version 2
contracts can opt into this form of reduction with `require_all_requests = false`
and an additional section alongside the required named `[response_status]` checks.

```toml
[optional_get_status]
"/ready" = 200
"/write" = 201
```

These assertions apply to bodyless GETs on the exact path. Named expectations
take priority. Each optional request that runs still has its status checked.
The reducer only considers isolated, successful socket lifetimes with no
other recorded effect. It preserves the named probe, a 400 negative control,
the database write and both purchases. It drops two unselected readiness
probes and rechecks the failure signature against the supplied candidate.
Keep the original recording for testing future behavior on the omitted routes.

## Check recording redaction

Run from the repository root with a current 0.0.8 CLI, LLVM and SQLite.
Use a fresh output directory. The script builds a local test server with
`--record-runtime`, sets `SLIME_RECORD_OUT` and `SLIME_RECORD_POLICY` for
each capture, and retains cases alongside the original recordings.

```fish
python3 -B bench/v008/cases/purchases/redaction.py --slime target/debug/slime --out target/purchases-redaction
```

The synthetic client puts a marker in a cookie, an escaped JSON key's value
and nested objects and arrays. The server also replies with a marked array.
The check scans raw recording and retained case bytes, verifies that adjacent
public values survive and requires both replay paths to report missing evidence.
Explicitly denying `X-Request-Id` also removes its value from event metadata
and marks the capture incomplete. A generated ID cannot establish the original
request identity.

Native HTTP recording checks query parameter names against the mandatory
and configured deny lists. It decodes percent escapes and treats malformed
or ambiguous names conservatively. A match masks the entire request target
or URL-bearing header and both bodies on that connection, including an
echoed reply. An ordinary public query remains unchanged. Withhold even
public queries and all body content, including binary data, by adding
these entries to the recording policy's deny list.

```toml
[redaction]
deny_fields = ["query", "raw_body"]
```

For a service that puts private data in the path itself, use
`deny_fields = ["path"]`. The recorder omits the entire target and
all request headers, assigns a synthetic ID and masks both bodies.
The test sends the same synthetic marker in a path segment, forwarded
URL, identity header, message body and a separate opaque reply.
Review stored database values separately before sharing any capture.

The native recorder disables capture if it cannot read the supplied policy
or encounters an unfinished deny list. The service continues running.
The experiment verifies both conditions. It also scans the query and opaque
body probes for the marker and requires incomplete captures to block a pass.

The six probes must leave zero marker matches across all twelve recording
and case files. Both `prove` and `test --offline` must return exit 4 in
each probe. The nested request reports `redaction_gap:body:4102`. Query,
path, opaque body and denied identity probes report `incomplete_recording`.
A successful HTTP response alone cannot prove a missing input.

[Rebuild the recording service](../../../../docs/behavior-diff.md#choose-what-may-reach-disk)
when upgrading. The new protections apply to new recordings only.
Treat all captures as private. Unstructured bodies require explicit suppression.
Path segments, arbitrary headers and application data copied into unrelated
public fields can still contain sensitive values.

## Competing writers

```fish
python3 -B bench/v008/cases/purchases/contention.py --slime target/release/slime --out target/purchases-contention
```

Choose a fresh output directory. The harness launches two native workers in
separate processes with their own SQLite connections to one database. A
pipe holds purchase 4101 after insertion. A fresh reader must see no rows.
Writer 4102 has a separate 100 ms lock deadline and must return 503 while
the first request is outstanding. The harness releases the first writer,
reads the database again and submits the retry, changed-price conflict and
final retry. All client replies must agree between the two builds.

| Observed value | Faulty commit | Rollback |
|---|---:|---:|
| Rows before release | 0 | 0 |
| Rows after two 503s | 1 | 0 |
| Final cents including the rejected purchase | 758 | 379 |

A correct service can never store rejected purchase 4101. The independent
receipt check compares ordered transaction outcomes, payloads, replies,
archive digests and exact rows. Reproduction uses a controlled schedule
in the harness. The CLI alone cannot reconstruct arbitrary races across
processes from these two traces.

## Cancel a later purchase during contention

Run with a fresh output directory and a 0.0.8 compiler that attributes missing
half-close evidence to the selected request. The second command checks the
saved results independently without launching any candidate.

```fish
set d bench/v008/cases/purchases
set out target/purchases-cancellation
python3 -B $d/cancellation.py --slime target/release/slime --out $out
python3 -B $d/audit_cancellation.py --slime target/release/slime --out $out
target/release/slime test $out/cancellation.slime --offline --candidate $out/rollback/service --json
```

The [fixture](cancel_variant.py) extends the request ID with an optional
decimal attempt suffix. Purchase 4101 commits first. The server stages the
insert for 4102 and waits at the selected pre-commit barrier. A second
native process tries 4103 against the same database. Its 100 ms lock budget
expires with SQLite busy and an HTTP 503. A separate reader still sees only
4101. The client half-closes its TCP write side, then releases the barrier.
The selected transaction uses a 15-second deadline so the barrier, competing
peer busy wait, and snapshot check do not race the three-second request limit
under parallel qualification load.

All variants reply 499. Both subsequent attempts, 4102_2 and 4102_3, return
the same 201 receipt. All final databases contain 4101 and 4102 at 379 cents
each. The intermediate state and recorded effects distinguish the outcomes.

| Candidate | Rows after 499 | Inserts on the two retries | CLI result |
| --- | --- | --- | --- |
| Commit after EOF | 4101, 4102 | 0, 0 | E_CANCELLED_COMMIT |
| Roll back after EOF | 4101 | 1, 0 | Pass |
| Roll back without reading EOF | 4101 | 1, 0 | Inconclusive |

The [contract](cancellation.contract) checks the primary request sequence.
Direct proof, retained case and companion test must agree. A second retained
case under `missing/` pairs a capture lacking the socket EOF with the repaired
candidate. Both missing-evidence controls must identify request 4102.

The CLI replays serially. The separate audit checks both same-host monotonic
timelines for the peer's busy response between the staged write and observed
EOF, or rollback for the blind control. It verifies transaction and socket
handles, insert counts, recorded prestates and independently reopened SQLite
backups. The audit checks saved evidence consistency. Recreate the experiment
to exercise the network and lock schedule again.

## Vary the purchase and the implementation

The full cancellation campaign chooses 34 distinct sets of purchase keys,
amounts and implementation edits. Each group freezes a fresh capture from
the original register before building three variants. They change the
price expression, bind order, retry logic or EOF branch. The peer still
contends for the same database. Every group tests a commit, a rollback,
a candidate missing EOF evidence and a recording missing EOF evidence.
The last control reuses the rollback executable.

Run from the repository root with fresh output paths.

```fish
set suite bench/v008/cases/purchases
set cli target/release/slime
set trial (mktemp -d)
python3 -B $suite/cancel_rotation.py --slime $cli --groups 34 --jobs 4 --out $trial/edits
python3 -B $suite/audit_edits.py --slime $cli --groups 34 --out $trial/edits
python3 -B $suite/test_cancel_edits.py --slime $cli --out $trial/edits
```

Use the seed printed at startup with `--seed` to reproduce the generated
inputs. Use `--groups 1` on the first two commands for a smoke check.
The offline audit reopens the databases and checks both event streams,
client receipts, candidate hashes, retained inputs and CLI/MCP agreement
for the capture, case and companion. A preflight refusal has no candidate
hash. A missing observation after launch still identifies the executable.
The tamper tests alter copies and recompute checksums before verification.
These are generated changes to one service, with the same barrier protocol
and schema. They do not establish arbitrary concurrent replay.

## Check the first failure

```fish
python3 -B $suite/cancellation.py --slime $cli --out $trial/base
set capture $trial/base/commit/register.slimerun
python3 -B $suite/cancel_precedence.py --slime $cli --capture $capture --out $trial/order
python3 -B $suite/cancel_precedence.py --slime $cli --capture $capture --out $trial/order --verify
```

An earlier split transaction or a wrong receipt for 4101 must win over
a commit after cancellation for 4102. That commit must in turn win over
a bad retry, rejected validation check or lost validation reply. A lost
reply leaves the rest of the contract unchecked even if the observed
prefix proves a failure. The rollback controls isolate each second fault.
EOF alone never proves a transaction outcome.
