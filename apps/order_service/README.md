# Durable order service

The supported demonstration uses Node 22.16+ with its bundled HTTP parser,
SQLite, OpenSSL and WebAssembly runtime. Build the existing Slime importer in
release mode. The same order policy parses records, decides inserts and
checks totals in the service and the native importer.

## Frozen experiment plan

Before running the failure model, set the depth to six actions over request
IDs A and B with distinct orders worth 7 and 11 cents. Each is idle, pending,
committed without an observed reply, or acknowledged. The state limit is
16 combinations. Enumerate every enabled action from every reachable state,
merging equivalent prefixes at each depth and counting their multiplicities.
An action is one submit, duplicate, cancellation, atomic acknowledged commit,
commit with lost reply, restart or lookup. Restart discards pending work.
A retry of a committed request reads its outcome. Query has no side effects.
Track committed rows and total cents independently. Select real HTTP and
SQLite witnesses covering all seven action classes. Compare both records and
responses. Run a separate negative control that commits orders before writing
the request record. Minimize the violating trace by deletion while preserving
the same invariant failure. The step budget is 6 × 16 × 13 edges. This covers
no third ID, changed payload, arbitrary scheduler interleaving, OS power loss
or trace longer than six. Exercise conflicts and real process death separately.

For W5, fix the p99 ceiling at 100 ms and the error cap at zero. Count only
successful, distinct committed imports as goodput. Use fresh databases, WAL,
FULL synchronization, one writer, 64 admitted jobs, 128 connections, 2 s
deadlines, a 16 KiB request cap and 256 rows per request. Each load client
keeps one request outstanding. Compare at 1, 4, 16 and 32 clients, with a
5 s warm-up and 30 s measurement in each of five independent runs per cell.
Use 2 s warm-up and 10 s measurement in a pilot. Record process CPU, peak
RSS, retry and error counts, successful requests, p99 and actual elapsed time.
Retain every run, including ceiling misses. No superiority claim follows from
a pilot or from one host.

## Run it

From the repository root, with a current Slime CLI, Node, and the OpenSSL
command-line tool on PATH, run the following. The gate uses the local
`target/debug/slime` by default. Set `SLIME` to select a different binary.
There are no npm packages to install.

```fish
bash tools/check_order_service.sh
node apps/order_service/main.mjs target/w5/orders.sqlite target/w5/importer/slime_importer.wasm 8080
```

The gate compiles a fresh package copy, runs the tests, and leaves release
bindings in `target/w5/importer`. Keep the wasm file, generated module and
hashed runtime together. A writable directory on a local filesystem that
supports SQLite locks and WAL sidecars is required.

```fish
curl -sS -H 'Content-Type: application/json' -d '{"req_id":"example","csv":"70,500\n71,1250\n70,501\n73,-50"}' http://127.0.0.1:8080/import
curl -sS http://127.0.0.1:8080/requests/example
curl -sS http://127.0.0.1:8080/orders/70
curl -sS http://127.0.0.1:8080/health
```

The first two responses are identical.

```json
{"req_id":"example","decisions":[1,1,4,3],"total_cents":"1750"}
```

- `POST /import` accepts one UTF-8 JSON object with exactly two distinct
  literal keys, `req_id` and `csv`, each with a string value. Request IDs use
  1–64 ASCII letters, digits, underscores or hyphens. Each CSV line contains
  an unsigned 64-bit decimal ID and signed 64-bit cents, separated by one
  comma. No header or quotes. LF, CRLF and an optional final newline work.
  Lines are limited to 64 characters before LF.
- The existing Slime policy returns 1 for insert, 2 for unchanged, 3 for a
  negative amount, and 4 for a conflict requiring review. Only inserts change
  stored orders. Money, order IDs and the total cross JSON as decimal strings
  to retain all 64 bits. Slime checks the total before SQLite commits.
- `GET /orders/<id>` returns a single order. `GET /requests/<req_id>` returns
  the original outcome, including the total when that operation committed.
  `GET /health` checks HTTP process liveness without entering the writer queue.
- Request identity is scoped to this database. The hash covers each ordered
  parsed pair in canonical decimal form with a comma and LF. Leading zeroes
  and line ending differences preserve identity. Reordering rows changes it.
  A retry returns the exact original body, even after later imports. Reusing
  the ID for another payload returns 409. A lost reply or deadline leaves
  commit status uncertain. Query the request ID or resend the same payload.
- Bad input returns 400, oversized bodies 413, unsupported media types 415,
  unknown rows 404, total overflow 422, full queue 429, busy or full storage
  503, and an exceeded job deadline 504. Errors have one JSON `error` field.
  Transport failures may close a socket before any HTTP response.
- The host accepts up to 128 connections and 4096 header bytes per request.
  It limits keep-alive to 256 requests, a two-second idle timeout and a
  30-second admission lifetime measured from TCP acceptance, including TLS.
  At expiry the server closes idle sockets and stops accepting work, even
  from a partially received body. Requests already admitted may finish only
  within their original deadlines. The last reply requests connection close.
  The socket drains for at most two additional seconds.
  The two-second job deadline starts with
  the parsed header and includes body collection, validation and queue time.
  On one pipelined connection the server validates and admits requests in
  wire order. A lookup following an import cannot overtake it while the
  body reader awaits the final chunk. The turn ends at admission, before
  SQLite acknowledges the job. Time spent waiting for the turn counts
  against the original deadline. Separate connections proceed independently.
  Slime validates CSV before admission. The host reads contiguous bodies
  in place and allocates one bounded buffer only for fragmented bodies.
  The 64 jobs include one transaction in the SQLite worker and up to 63
  waiting in FIFO order on the HTTP thread. A cancelled waiting request
  frees its slot immediately. An active cancellation releases the HTTP
  response but holds the job slot until the writer replies. The worker
  owns one SQLite connection and checks its shared flag and deadline
  before work, between rows and immediately before commit. SQLite lock waits are limited to 50 ms.
  An in-progress filesystem sync can outlast a timeout. The transaction
  commits the order rows, balance, payload hash and serialized result together
  or rolls them back. SIGINT and SIGTERM stop admission on both the listener
  and existing keep-alive sockets. Idle connections and incomplete requests
  close immediately. Already admitted requests may drain within their original
  deadlines before the worker closes its database. Use SIGKILL only in crash testing.

### Deployment boundary

Without a key and certificate the service listens only on IPv4 loopback.
The separate TLS profile binds all IPv4 interfaces and requires TLS 1.3.
Provide a PEM certificate chain and private key as the final two arguments.

```fish
node apps/order_service/main.mjs data/orders.sqlite target/w5/importer/slime_importer.wasm 8443 /run/secrets/chain.pem /run/secrets/key.pem
```

Deploy behind authenticated access controls. The demonstration provides no
user authentication, authorization, quotas across restarts, backup service,
key rotation, schema migrations, or public Internet readiness. Never put TLS
keys in source control. The tests use ephemeral local certificates.

The order service maintainers own dependency updates. Use a supported Node
release with `node:sqlite`, worker threads and OpenSSL enabled on macOS or
Linux. Node ships under MIT with third-party notices for bundled software.
SQLite is public domain and modern OpenSSL uses Apache-2.0. The compiler,
client libraries and browser artifacts gain no HTTP or database dependencies.
On a runtime upgrade, record `process.versions`, rerun both adapter suites and
the pilot, and retain the matching release wasm digests and host version.

## Failure evidence

The test suite walks [the model](test/model.mjs) independently of the
service implementation. It counted the following legal operation prefixes.

| Depth | Reachable states | Paths |
| ---: | ---: | ---: |
| 1 | 3 | 5 |
| 2 | 8 | 31 |
| 3 | 12 | 203 |
| 4 | 16 | 1,369 |
| 5 | 16 | 9,329 |
| 6 | 16 | 63,343 |

There were 370 explored state/action edges across the six frontiers.
[HTTP witnesses](test/service.test.mjs) check the stored order set, request
IDs and ledger total for selected transitions. They overlap identical
submissions, cancel a request while the writer holds a transaction, and
inspect the database through another connection before killing the process
at the post-COMMIT boundary. A fresh process reads the outcome and retries.
The lost-reply witnesses cover both IDs. In one witness B commits before
the retry of A. A must return its original total of 7 cents while the ledger
holds 18. Across witnesses the HTTP tests observe all four committed row sets
(empty, A only, B only, both). These projections are coarser than the 16
model states, which distinguish pending and lost replies.
The suite also creates a real writer lock and uses SQLite's maximum page
count to force SQLITE_FULL. [Fault interception](test/faults.mjs) loads only
in the tests. Production has no fault endpoint.

Run the standalone negative control after building the importer.

```fish
node --test apps/order_service/test/mutation.test.mjs
```

Both variants inject the same request-record write failure. The mutation
commits the new order and balance early. The checker catches an orphan order
worth 7 cents with no request record and reduces six actions to the
[replay fixture](test/split-transaction.json). Neither one-action deletion
reproduces that violation. The ordinary transaction leaves the database empty.
These are selected process executions, separate from bounded enumeration
and from the load experiment.

## Check HTTP object retention

After building the importer, run `node apps/order_service/test/retention.mjs`.
Four pooled clients replay one fixed request through multiple socket lifetimes
and check every original reply and the final database. V8's experimental
`queryObjects` forces collection, and the clients share the server process.
The samples help spot HTTP objects that survive connection cleanup. Use the
separate endurance experiment for process memory trends.

## Reproduce W5

Use the same generated bindings for the independent Rust kernel. The Rust
toolchain must already include the `wasm32-unknown-unknown` target.

```fish
rustc --edition 2021 --target wasm32-unknown-unknown --crate-type cdylib -C opt-level=3 -C panic=abort -C strip=symbols bench/v03/rust/w5_service.rs -o target/w5/importer/rust_importer.wasm
env IMPORTER_WASM=target/w5/importer/rust_importer.wasm node --test apps/order_service/test/*.test.mjs
node bench/v03/w5_service.mjs --pilot > target/w5/pilot.jsonl
node bench/v03/w5_service.mjs > target/w5/full.jsonl
node apps/order_service/test/trial-report.mjs target/w5/full.jsonl
node apps/order_service/test/endurance.mjs > target/w5/endurance.json
```

Each client submits a unique decimal request ID, a matching order ID and
one cent. The driver checks HTTP results and every persisted outcome and
order, including uniqueness of all cumulative totals. It runs SQLite
`quick_check`, recomputes the normalized SHA-256 for each ID and counts
committed requests without a matching successful HTTP response separately.
It alternates execution order by concurrency and trial. A fixed pool reuses HTTP connections. Each
server runs in its own process to exclude the driver's CPU and memory. Peak
RSS includes server startup and warm-up. CPU time covers the measured window.
p99 includes failed attempts. A ceiling miss or any warm-up or measurement
error leaves the primary metric null. Result records include startup time,
actual elapsed time, backend digest, rejected attempts, committed operations,
throughput and resource use. An independent five-second client socket timeout
bounds stalled connections. The service deadline remains two seconds. Use
`W5_OUT` to select an alternate directory for the paired wasm files and
bindings. Set `IMPORTER_WASM` to select a single module for the tests or
endurance run.

### Reading the trial

`trial-report.mjs` accepts exactly the registered 40 runs in their original
order. It checks request accounting and recomputes the error and latency gates.
A missing run, fabricated score or kernel change invalidates the input. Each
kernel and concurrency cell reports raw rates for all five runs. The cell
goodput is the median only when every run qualifies. Paired comparisons need
all five valid pairs at that concurrency. They use the repository bootstrap
over whole run pairs. A partial cell never becomes a favorable comparison by
dropping failures.

The host records whole-process RSS in KiB once per second plus both endpoints.
This includes the database worker. The V8 heap and external memory fields
cover the main isolate only. Samples use monotonic elapsed milliseconds.
The run-level RSS change compares the median of the first five seconds with
the median of the last five. The peak is the OS high-water mark, which can
exceed every sampled value. The recorded one-minute host load average at the
measurement boundary helps identify contention.

### Separate endurance control

Run `endurance.mjs` after the ladder, with no second load generator. It starts
one Slime server, commits 256 distinct one-cent imports, checks the database,
then replays those same identities for five minutes. Four clients each wait
at least 20 ms between starts, with one outstanding request per client. They
never send catch-up bursts. Every reply must reproduce the originally stored
decision and total. Shutdown is followed by another full database check.
The script retains the JSON output and fails on any replay error.

This control bounds the logical database size and client demand. It exercises
HTTP handling, normalized parsing, transaction replay and response cleanup.
It cannot characterize indefinite growth under new writes. RSS change
compares the first and last 30-second medians without forcing garbage
collection. New samples include V8 heap and external memory from both
isolates, worker sampling delay, HTTP Wasm capacity and cumulative socket
expiry, drain and drain-timeout counters. See [the measured evidence](../../docs/v0.3-order-service.md).

### Short memory diagnostic

From the repository root, with the importer built as above, run
`node apps/order_service/test/memory-replay.mjs` to emit JSONL. Set
`IMPORTER_WASM` to select a different importer with its adjacent bindings.
Use a Node build with SQLite extension support, Clang (or `CC`), and
extension-capable SQLite headers. On Linux this probe uses glibc 2.33+
and reads `/proc/self/smaps_rollup`. On macOS the SDK headers can disable
extensions. With Homebrew SQLite installed, use Fish as follows.

```fish
env SQLITE_INCLUDE=(brew --prefix sqlite)/include node apps/order_service/test/memory-replay.mjs
```

The probe compiles a meter in a private temporary directory. Only its test
worker allows an extension at database creation, then disables loading
before invoking the shared writer loop. The meter uses the connection's
own SQLite API. Production never enables extension loading. The service,
worker and load generator keep their usual process and thread boundaries.

Each sample brackets the worker read with monotonic main-thread timestamps.
`before` and `after` count replies completed in the load generator. Check
the final `verified` row and process exit status for success. The meter adds
one prepared statement, sample messages and transient allocations. It runs
separately from the scored ladder and five-minute endurance control.

## Native transaction accounting

In the separate [native service](slime_server/src/engine.rs), the request-local
`ApplySummary` starts at zero. Only new rows contribute pending cents. Slime
[`finalize_import_ffi`](src/lib.slime) stages this subtotal in a linear
transaction, checks the deadline and adds the prior ledger exactly once.
On success the host writes that returned balance and the receipt in the
same store transaction. Overflow or expiry abandons all pending rows.

Run the native integration suite from the repository root with fish.

```fish
env SLIME=$PWD/target/release/slime cargo test --locked --manifest-path apps/order_service/slime_server/Cargo.toml --test service_39
```

The mixed-batch case starts with 4,500 cents and submits a duplicate,
a new 3,000-cent row, an in-batch duplicate, a negative row and a conflict.
A retry must return the same 7,500-cent receipt. A subsequent one-cent insert
must observe a 7,501-cent balance.
