# R10 · HTTP progress and upload deadlines

Alder implemented the candidate at `5bf0ea872cb4c17b491df2458fb05fc109d396cd`
on integration `db2aa277eb8ea655d43eca54c7f5076c58da858b`.
[PR 46](https://github.com/robzilla1738/slime/pull/46) targets the integration branch.

## Failures that distinguish the change

* At `c7e97016` on `7c7ab125` the isolated HTTP request and initial complete order worked.
  After two CPU handlers started, all 100 fast requests took 3.250 s to finish
  and the slow replies overtook them. The 1.184 ms fast p99 missed the stalled
  first call. The test therefore checks the actual finish order as well.
  The order service disconnected after byte one of an incomplete header.
  Log SHA-256 `047da0a17f788600394ae29ee868bc55f8526ceb828dae812bda04bb49e1e55f`.
* The first order fix missed bytes already buffered after a health request.
  A partial POST sharing its TCP write hung for over one second. The connection
  now drains ready writes and immediately examines any remaining bytes.
  The receipt check at `9ab8e909` expects the cumulative ledger total 14,
  verified from the database and the existing receipt audit. The first
  harness had checked the second order amount 7 as though it were the total.
* At `63f68452` the independent [pipeline case](review_pipeline.py) from
  `0dadf3cd`, included at `d2167fe5`, returned one 413 for 12 legal messages
  sharing a write, and 200 then 408 when the second message was a stalled POST.
  Log SHA-256 `c1f56f145185c1dea966f8b30fc6eb4ec209cfb0d8e7c28492004abe367a86af`.
  The native HTTP capability calls Rust `Http1Request::parse_with_elapsed_ns`.
  Its parser checks the first message's head and decoded body, then reports
  its exact consumed length. The Slime reader now charges the wire limit to
  that length on success. A partial message still has the original buffer cap.
* A 60 ms pause between connecting and sending `P` left just 85.83 ms on a
  150 ms prototype timer. The server now starts its upload timer on byte one.
  Idle sockets close quietly. A zero timeout status selects 504 on stalled
  uploads, including partial POST, PUT or PATCH prefixes, and 408 on ordinary
  incomplete GET headers. A nonzero setting explicitly selects either status
  or another application status.

## Implementation

Each admitted connection owns its buffer and writes ordered responses in a
scoped task. A bounded completion channel returns capacity to the listener.
At the per-server limit another peer gets 503. If the process stream pool
itself fills, the listener waits for a completion or a bounded wake. Fatal
listener errors propagate. A shared channel in a non-Copy handler checks
cross-connection handoff with a single worker. The public reader retains
its effect signature. Serving tasks check for shutdown while waiting for
input without extending the request deadline.

W5 keeps its existing event loop and transaction owner. Deadline processing
runs after every wait outcome, charges a single budget from the first byte,
and separates idle, uploading, queued and replying phases. An incomplete
upload queues exactly one 504 with connection close and never reaches the
writer. A queued job still uses its generation, cancellation mask and DB
deadline. An in-progress reply cannot receive a second status mid-write.

## Reproduce from the candidate

Commands use a clean checkout on the named revision with a fresh output
directory. The release compiler embeds the standard library, so rebuild it
after any library change.

```sh
cargo build --locked --release -p slime-cli
target/release/slime build docs/v0.1.0/evidence/orders/R10/server.slime --target native --release -o target/r10
target/release/slime build apps/order_service/slime_native/src/main.slime --target native --release -o target/r10
python3 -B docs/v0.1.0/evidence/orders/R10/review_pipeline.py target/release/slime
python3 -B docs/v0.1.0/evidence/orders/R10/progress.py target/r10/server target/r10/main target/r10/receipts
cargo test --locked --release -p slime-cli --test ticket21_http --test r06_http_imports --no-fail-fast -- --test-threads=1
cargo test --locked --release -p slime-cli --test v007_server_surface --test ticket27_net_wait --test r08_native_net_wait_progress --no-fail-fast -- --test-threads=1
env SLIME_ORDER_BIN="$PWD/target/r10/main" node --test --test-concurrency=1 apps/order_service/slime_native/verify_connections.mjs apps/order_service/slime_native/verify_writes.mjs
```

For the original red control, run the first three commands and
`progress.py` at `c7e97016`. For the independent red control run the
compiler build and `review_pipeline.py` at `d2167fe5`.

## Local checks

Apple M5 Max, macOS 27.3.1, rustc and Cargo 1.100.1, Clang 23.1.8,
Python 3.15.3, Node 26.15.1. Local loopback measurements include readback
and host scheduling. Only the Linux comparison uses kernel affinity.

| Build at 5bf0ea87 | Bytes | SHA-256 |
| --- | ---: | --- |
| Release CLI | 33,338,672 | `81ef145ca1ba20e021ecee449a9379cbec7c911692c122d6b3463a1827161684` |
| HTTP test server | 371,864 | `7ca3fc52bf4f9ff8be19e76b4c55e726607f24255ce49d7212e0708ba832eb3a` |
| Native W5 | 490,728 | `a7c926c2cc82821396ce30fcee10414202951a092894cb3bee01985b845b32b7` |
| Shop entry, locked | 390,216 | `a3df0f015c8fc5fd599c40cf8f5fb1221b334bf7727eec7097f868ed3cc574c7` |

* **A01, A02, A05.** Both three-second handlers signaled from inside
  `handle` before the 100 fast requests. The entire burst completed in
  11 ms, fast p99 0.572 ms, before either slow response. One worker
  delivered all 50 channel handoffs. The 12 quota-limited requests each
  returned their own exact path in order. The independent partial upload
  returned 200 then 504. Both the default incomplete GET and an explicitly
  configured POST returned 408.
* **A05, A06.** With 1,000 partial headers the fast p99 was 0.189 ms.
  At the 1,100-connection limit a new peer read one full 503. Admission
  recovered after disconnects. Two pipelined POSTs replied in order.
  Release tests passed 16/16 in `r06_http_imports` and 5/5 in
  `ticket21_http`, including slow readers, byte-exact replies across
  partial writes, 1,000 concurrent connections, malformed inputs,
  one million parser probes, signal shutdown, HTTP clients and TLS.
  The additional eight of eight native progress, Ticket 27 wait and v007
  server tests passed, including three-backend parity and TLS/WebSocket
  echo.
* **A01, A08.** For each server, stopping after each nonempty prefix of
  the POST yielded one complete 504 and EOF on 138 close and 143 keep-alive
  cases. With a 150 ms timeout the observed client interval was
  150.11–152.53 ms on std.http and 150.12–246.37 ms on W5. A 60 ms
  pause before the first byte left the full 150 ms budget, observed
  152.68 ms. W5 also passed a trickle sender, a health request with a
  second buffered partial POST and an idle peer with no request.
  Read-only SQLite inspection after shutdown found only requests and
  orders 1 and 3 and ledger total 14. No row for 2 appeared. Six of six
  inherited W5 connection, rollback and recovery tests passed in 9.214 s.
* **A16.** W5 grew from 490,632 B on `7c7ab125` to 490,728 B, +96 B.
  The earlier release Shop measurement on the same Mac in
  [R06](../R06/README.md) was 390,200 B, a 16 B difference. These
  local observations do not replace R18's locked Linux measurements.

### Package controls

The W5 tree has no tracked `slime.lock`. The inherited entry-file
workflow deliberately leaves it absent, so an immediate `--locked`
check there reports E0220. A fresh package copy under the build directory
produced the lock with SHA-256
`ba311223df9848bdbc5555472e9e9feba02fde1258caab75cd73440b31ee81cf`.
Both its first and offline locked builds produced
`9d858611a8a4078f6ec07055eee8ace51c542d4e1c0d6207ec51b087608d4376`.
The tracked Shop and Dispatch locks validated unchanged.

```sh
mkdir -p target/r10/locked/order/src
cp apps/order_service/slime_native/src/main.slime target/r10/locked/order/src/
cp apps/order_service/slime_native/slime.toml target/r10/locked/order/
target/release/slime build target/r10/locked/order --release --offline -o target/r10/locked/fresh
target/release/slime check target/r10/locked/order --locked --offline
target/release/slime check apps/slime_shop --locked --offline
target/release/slime check apps/dispatch/server --locked --offline
target/release/slime build target/r10/locked/order --locked --release --offline -o target/r10/locked/orderlocked
target/release/slime build apps/slime_shop/server/main.slime --locked --offline --release -o target/r10/locked/shoplocked
```

### Deadline and resource diagnostics

The 150 ms value governs expiration inside the server. A client measures
more work, including delivery. Five additional W5 runs under load observed
maxima of 432.40, 387.49, 291.06, 320.75 and 177.99 ms. The original client
opens each group of 24 connections before reading responses. A separate
24-thread check on 843 prefixes observed up to 136.904 ms just to connect
and 208.139 ms from the start of send through the response body. The
extra client time is real. These measurements cannot establish a 150 ms
wall-clock delivery bound.

The [diagnostic](diagnostics.py) checks the deadline decision separately.
It builds a temporary copy of W5 that prints the difference between the
monotonic clock at the deadline branch and the stored deadline. This
copy's SHA-256 is
`5de40beb6b52997b0591db104f7ee22f3e174e357a6f8cdf0aed8e527a095605`.
For 843 complete 504 replies, the first instrumentation measured maximum
lag of 2.49 ms. Reproduction with the same instrumented executable gave
the following values. They describe the delay from expiry to dispatch,
excluding the cost of writing the response.

| 281 cases each | Min ms | Median ms | p99 ms | Max ms |
| --- | ---: | ---: | ---: | ---: |
| 1 | 0.003 | 0.073 | 2.230 | 2.258 |
| 2 | 0.005 | 0.069 | 2.285 | 2.317 |
| 3 | 0.008 | 0.065 | 2.297 | 2.442 |

The same diagnostic runs the **unmodified** HTTP test server with one
worker. On macOS with `lsof` and `ps`, each of three waves opened 1,000
connections, sent one byte, read one full 504 and EOF, and left zero test
peer sockets. Another 1,000 idle clients saw EOF at SIGTERM, exit 0 after
715 ms. RSS began at 2,528 KiB and peaked at 19,584 KiB during the three
waves, returning to 3,584, 3,584 and 3,568 KiB after each wave. One extra
local peer appeared independently of the 1,000 test ports and closed in
the next wave. This is why the probe reports both kinds of peer separately.

One cold post-wave HTTP probe took 174.74 ms and an earlier one took
145.77 ms. Splitting connection setup from the request in a third trial
gave 31.121, 0.607 and 31.042 ms for setup and 0.426, 0.329 and 0.384 ms
for the requests. All three trials shut down normally. These probes are
separate from the 100-request p99 test beside the two CPU handlers.

```sh
python3 -B docs/v0.1.0/evidence/orders/R10/diagnostics.py target/release/slime target/r10/server target/r10/diagnostic
```

| Local log | SHA-256 |
| --- | --- |
| Independent pipeline | `5432b43ac14644354e8e73765b999b77150354fe5a5f9f1aec5e69fd692a8f78` |
| Native progress and SQLite | `f28567403644dd955bf5103ef97934f8e7be3856595b8358e48b1d991f448f74` |
| HTTP suites | `42772bac1ad805a10b181985b0eb6e4054d29e7b70e197de5eae49b8585c687c` |
| Server surface, Ticket 27 and native wait | `22d830ed5acc63241370fbe6b748d0d099c9bc09f0788af525ec274d34509b65` |
| W5 suites | `4d0355c971a0e55ad945d0c0c299fe68b6c05853c4b34167119dd1f29030adb3` |
| Deadline and resource diagnostic | `23b82e618551dca4273807d01a75854d619d491a014576173c5fa71bb384dc91` |
| Split cold recovery timings | `a7689e9e1ca96fb345eadb9656d038ef9ccd79d7c29182f2f9101797f0328cfd` |

## Linux requirements

The [HTTP workflow](../../../../../.github/workflows/r10-progress.yml)
builds both servers in the pinned Linux image. The
[driver](load.py) runs with external networking disabled, pinning the
server via `taskset` and checking all its threads. Execute it on a Linux
host with at least four available CPUs.

```sh
python3 -B docs/v0.1.0/evidence/orders/R10/load.py target/r10/server
```

The latency test pairs ten alternating-order runs. A separate handler
signals from inside the request and parks on a channel for one second.
A warmed connection makes 100 verified fast requests. Each burst must
finish before the blocked reply. The driver requires at most 1.10× for
both the pooled p99 ratio and the median ratio of paired p99 values.
The scale test runs 16 clients for five seconds at each core count in
three rounds. Each HTTP reply must equal the independently computed
modular result for its request. The 4-to-1 ratio of median goodput
must reach 3×.

### Supplemental macOS worker comparison

On the same Mac and unmodified server at `5bf0ea87`, worker-count scaling
was 3.7647×. macOS does not provide the Linux affinity control used in
the workflow. This comparison measures the worker setting only. Log
SHA-256 `a6885cd7826dc1eb3f440ad4f0c8cb30c4fe4ee4e63273e757aeb6d42ca29e24`.

```sh
env PYTHONPATH=docs/v0.1.0/evidence/orders/R10 python3 -B -c 'from load import compare_latency, scale
from pathlib import Path
server = Path("target/r10/server")
latency = compare_latency(server, ())
throughput = scale(server, ())
assert latency and throughput'
```

| Workers | Round 1 req/s | Round 2 req/s | Round 3 req/s | Median req/s |
| ---: | ---: | ---: | ---: | ---: |
| 1 | 1856.99 | 1844.23 | 1841.47 | 1844.23 |
| 2 | 3572.98 | 3570.22 | 3551.37 | 3570.22 |
| 3 | 5265.12 | 5254.72 | 5277.30 | 5265.12 |
| 4 | 6960.69 | 6895.50 | 6943.04 | 6943.04 |

All 264,375 timed responses matched their expected bytes. Pooled p99 was
0.24258 ms with no blocker and 0.24208 ms beside the one-second handler.
The pooled ratio was 0.99794 and median paired ratio 0.73429. Two of
the ten individual ratios exceeded 1.10.

| Pair | No blocker p99 ms | Blocked p99 ms | Ratio |
| ---: | ---: | ---: | ---: |
| 1 | 0.17037 | 0.12038 | 0.70653 |
| 2 | 0.17929 | 0.27725 | 1.54636 |
| 3 | 0.15175 | 0.10529 | 0.69385 |
| 4 | 0.29329 | 0.22350 | 0.76204 |
| 5 | 0.16267 | 0.08883 | 0.54611 |
| 6 | 0.29679 | 0.29238 | 0.98512 |
| 7 | 0.16354 | 0.09917 | 0.60637 |
| 8 | 0.25813 | 0.27992 | 1.08442 |
| 9 | 0.16829 | 0.09425 | 0.56004 |
| 10 | 0.16804 | 0.22721 | 1.35209 |

## Review handoff

The independent reviewer reproduced the two pipeline failures and
confirmed all twelve replies and the 200 followed by 504 on `5bf0ea87`.
Local proof is complete. The following checks on the same implementation
were queued at handoff, so the Linux comparison and whole gate remain
open. The reviewer must record their actual verdicts before acceptance.

* [Pinned Linux task progress](https://github.com/robzilla1738/slime/actions/runs/52539151922)
* [One-worker progress and idle-client regression](https://github.com/robzilla1738/slime/actions/runs/52539151868)
* [CI](https://github.com/robzilla1738/slime/actions/runs/52539151783)
* [Plan validation](https://github.com/robzilla1738/slime/actions/runs/52539151733)

## Linux VM follow-up

The quiet comparison passed the two unchanged latency thresholds and
the throughput threshold. The occupied-host control missed pooled p99.
The VM measures Linux guest affinity using x86-64 translation. Hosted
Linux and the full CI gate remain separate.

**Revisions.** Release builds used
`431002e682d4516dc17eea7c51554ab014bb9b12`. The only change in
`b9b71c3a9126da4d85c687c476a5f37e17bdf95b` was a process-local Docker
file descriptor limit on the functional test. The benchmark used the same
binaries and unchanged driver with the latter revision checked out.
Colima's existing 10-CPU Apple Silicon VM ran Linux 6.8.0-117-generic,
Ubuntu amd64 under Rosetta, rustc 1.100.1, Clang 23.1.8, Python 3.12.3.
Docker image SHA-256
`1406e12a086f3d8fbded53496cbf8ad0a9a5084bcecd327231f860a0880ca09b`.

| Linux release | Bytes | SHA-256 |
| --- | ---: | --- |
| CLI | 43,705,648 | `4d1e9853f608cfabd3345ab9121eaaacedc8fcde662dc61b269f47e72001735a` |
| Test server | 447,960 | `deb80b91fda97abdaeb444d204ec356dbf85e9823e8994217da320701566ad78` |
| W5 | 788,432 | `c857f54321ef10e64e74c5c36c6debe3e7ecfb7e00af37bdadba406fdd25af8c` |

### Matched load

The [occupied run](linux/affinity.log) at 15:03:32–15:04:47 UTC on
December 29, 2026 overlapped H03 interpreter jobs and an H04 debug build.
It exited 1. After the H03 and H04 workers finished and before the R15
build, the [quiet run](linux/quiet.log) at 15:05:48–15:07:04 UTC exited
0. Both used 1, 2, 3 and 4 workers on the corresponding first 1–4 CPUs.
The driver verified every response and compared the median rates of
three five-second rounds per core count.

| Run | Verified | 1 req/s | 2 req/s | 3 req/s | 4 req/s | Scale |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Occupied | 292,642 | 1,960.77 | 3,908.04 | 5,858.24 | 7,763.62 | 3.95948× |
| Quiet | 309,648 | 2,177.55 | 4,167.29 | 6,168.64 | 8,134.27 | 3.73552× |

| Run | Plain pooled p99 ms | Blocked pooled p99 ms | Ratio | Median pair ratio | Verdict |
| --- | ---: | ---: | ---: | ---: | --- |
| Occupied | 0.205751 | 0.232208 | 1.12859 | 0.97990 | Miss |
| Quiet | 0.202208 | 0.205833 | 1.01793 | 0.87838 | Pass |

In the quiet run the fourth pair rose from 0.111125 to 0.248292 ms
(2.23435×). This was the single pair above 1.10. The occupied run had
three such pairs, 2, 6 and 10. Both logs include all pairs and rounds.
The test applies 1.10 to **both** the pooled ratio and the median of the
ten ratios. No measured burst was discarded.

### Five-series diagnostic

Before repeating the full benchmark, five additional latency series were
specified and run at 15:04:51–15:05:44 UTC. Each repeated the same
alternating order with a fresh server. [All 10,000 measurements](linux/series.jsonl)
include 100 verified fast requests per condition per pair. The
[diagnostic script](linux/series.py) preserves the original Python syntax
tree with spacing normalized. Recomputing both ratios directly from the
samples confirmed every reported verdict.

| Series | Plain p99 ms | Blocked p99 ms | Pooled ratio | Median pair ratio | Verdict |
| --- | ---: | ---: | ---: | ---: | --- |
| 1 | 0.158875 | 0.152126 | 0.95752 | 0.90456 | Pass |
| 2 | 0.125751 | 0.138625 | 1.10238 | 1.01893 | Miss |
| 3 | 0.130792 | 0.132208 | 1.01083 | 0.95532 | Pass |
| 4 | 0.236500 | 0.210250 | 0.88901 | 0.96466 | Pass |
| 5 | 0.217208 | 0.195667 | 0.90083 | 0.76319 | Pass |
| Combined | 0.192042 | 0.180083 | 0.93773 | 0.94031 | Pass |

### Functional Linux run

At Docker's initial 1,024-file soft limit the
[driver exhausted its own file descriptors](linux/functional.log)
before it could open 1,100 clients. The [8,192 soft limit](linux/functional-8192.log)
and the [workflow's isolated Docker limit](linux/docker-nofile.log)
both passed. In the latter run the full fast burst took 11 ms at
0.350 ms p99, 1,000 held clients gave 0.349 ms p99, and all 562 partial
uploads yielded one 504 each. The [independent pipeline](linux/pipeline.log)
also passed.

### Commands and provenance

The working directory inside the container was `/work`. Sources and
vendored dependencies were read-only. The root and HTTP archive build
directories had separate writable mounts. The offline Cargo home pointed
to the vendored dependencies. The build and functional tests ran at
nice 12. The two load runs and five-series diagnostic used normal priority.
The following are the commands inside the VM container, with
`CARGO_BUILD_JOBS=2` and networking disabled. The `progress.py` invocation
used Docker `--ulimit nofile=8192:8192`. The series script was staged at
`/build/series.py`.

```sh
nice -n 12 cargo build --offline --locked --release -p slime-cli
nice -n 12 target/release/slime build docs/v0.1.0/evidence/orders/R10/server.slime --target native --release -o target/r10
nice -n 12 target/release/slime build apps/order_service/slime_native/src/main.slime --target native --release -o target/r10
nice -n 12 python3 -B docs/v0.1.0/evidence/orders/R10/review_pipeline.py target/release/slime
nice -n 12 python3 -B docs/v0.1.0/evidence/orders/R10/progress.py target/r10/server target/r10/main target/r10/docker-nofile
sha256sum target/release/slime target/r10/server
python3 -B docs/v0.1.0/evidence/orders/R10/load.py target/r10/server
env PYTHONPATH=docs/v0.1.0/evidence/orders/R10 python3 -B /build/series.py
sha256sum target/release/slime target/r10/server
python3 -B docs/v0.1.0/evidence/orders/R10/load.py target/r10/server
```

| Log | SHA-256 |
| --- | --- |
| Occupied | `fd73190123744c0cdcba2214ba7ff389d2ccae56af7b8dd48b46d97655f49f2b` |
| Five series | `f883a8625c4ef2d79850fd0d8a85b4dae37dac778a7e33308a5e245387524c30` |
| Quiet | `4c366f4282bae6f235e7c46524d490f4a1ea093164d37c665057fa31b65d48a6` |
| Workflow descriptor limit | `d5dd45ec0982d6477b73b40f1e4c40f707841074a0355d46b5459fec82a6f27e` |

## Resubmission after integration update

The author merged integration `1ddd91fb4ebc151a02834556e4befe423dd05ad1`
at `9780a5a2a2a4a7d25668b829fd72affd39959721`. Only rules, the swarm
tool, its tests and the audited Linux workspace record changed on the
integration side. No compiler, runtime or application input changed.
The rebuilt Mac CLI retained SHA-256
`81ef145ca1ba20e021ecee449a9379cbec7c911692c122d6b3463a1827161684`.
The independent pipeline passed again, as did 29/29 Cargo tests and
6/6 W5 tests. The following commands ran with two Cargo build jobs.

```sh
git fetch --no-tags origin v0.1.0/integration
git merge --no-edit origin/v0.1.0/integration
python3 -B docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
nice -n 12 cargo build --locked --release -p slime-cli
nice -n 12 python3 -B docs/v0.1.0/evidence/orders/R10/review_pipeline.py target/release/slime
nice -n 12 cargo test --locked --release -p slime-cli --test ticket21_http --test r06_http_imports --test v007_server_surface --test ticket27_net_wait --test r08_native_net_wait_progress --no-fail-fast -- --test-threads=1
env SLIME_ORDER_BIN="$PWD/target/r10/final/main" nice -n 12 node --test --test-concurrency=1 apps/order_service/slime_native/verify_connections.mjs apps/order_service/slime_native/verify_writes.mjs
```

The W5 binary in `target/r10/final/main` is the unmodified executable
with hash `a7c926c2cc82821396ce30fcee10414202951a092894cb3bee01985b845b32b7`
from the local checks. The repeated test log hashes were
`f3a5b7efe33fad68219765673cead64f292ea62cc8dc8b596060c24c090f07f6`
for Cargo and
`2613c53cb84601e688b85eb623e75ad565494e25e14cca2d7cc976d396973c09`
for W5. The pipeline log hash stayed unchanged.

The earlier hosted Linux [HTTP comparison](https://github.com/robzilla1738/slime/actions/runs/52537974826)
and [one-worker controls](https://github.com/robzilla1738/slime/actions/runs/52537974583)
passed at `63f68452`. The first yielded 3.85555× throughput with
pooled latency ratio 0.96923 and median pair ratio 1.03982. The second
yielded an idle-client median p99 ratio 0.84147 and 40,000 resets in
four successful worker-count trials. Those results preceded the
pipeline fixes and cannot qualify the submitted implementation.

### Direct frozen comparison

The Mac release compiler exceeds the strict 1% frozen size ceiling.
The excess was present on entry to R10. The immediate pre-R10 build
and the submitted compiler have identical sizes. The R10 compiler input
change is the embedded `std/http.slime`, down from 62,561 to 53,019 B.

| Mac compiler | Bytes | SHA-256 |
| --- | ---: | --- |
| Frozen cdc18ee3 | 32,885,376 | `e59e24f9a858ed07865f60d04317231a77fcb8c739a10869bbceb3abf99d471f` |
| Integration db2aa277 | 33,338,672 | `eb31ffe24469d77a124a9b8deeb6d27968f16e70814b964958477460dfed90ff` |
| R10 9780a5a2 | 33,338,672 | `81ef145ca1ba20e021ecee449a9379cbec7c911692c122d6b3463a1827161684` |

The increase from the frozen build is 453,296 B (+1.37841%). R10
contributed zero additional compiler bytes relative to integration.
The 1% ceiling remains unchanged. R18 owns the combined compiler guard.

```sh
mkdir -p target/r10/locked-reference target/r10/pre-r10-reference
git archive cdc18ee3c36aed33e01f7665327025b71faa9d04 | tar -C target/r10/locked-reference -xf -
git archive db2aa277eb8ea655d43eca54c7f5076c58da858b | tar -C target/r10/pre-r10-reference -xf -
(cd target/r10/locked-reference && env CARGO_BUILD_JOBS=2 CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 nice -n 12 cargo build --locked --offline --release -p slime-cli)
(cd target/r10/pre-r10-reference && env CARGO_BUILD_JOBS=2 CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 nice -n 12 cargo build --locked --offline --release -p slime-cli)
env PYTHONPATH=tools python3 -B docs/v0.1.0/evidence/orders/R10/guard.py target/r10/locked-reference target/r10/paired --pairs 10
```

The [direct guard](guard.py) at `dfcc8ae1` calls the unchanged
`tools/ci_perf_guard.py` functions. Each of ten balanced, randomized pairs
used separate processes, best of three check times and a fresh release
build cache. It reports median times and maximum bytes. The original
limits remain 2% for check/build time, 1% for compiler and executable
bytes and 15% for cache. These measurements compare each checkout's own
programs. They are guard checks, not cross-language benchmark claims.

**The frozen gate returned 1.** The CLI, Dispatch check and order check
missed the frozen limits. The frozen Shop server failed checking in all
ten pairs with E0409. The candidate checked and built it in all ten.
An incomplete comparison cannot count as a pass.
[All 80 observations and verdicts](paired.jsonl) have SHA-256
`969ddfc21188d2fee8d6d61e99c08b96dc7e8766d76e7f87ca25ed0ac6378897`.

| Guarded program | Check ms, frozen → R10 | Release ms, frozen → R10 | Executable B | Cache B |
| --- | ---: | ---: | ---: | ---: |
| Return-zero | 4.520 → 4.265 | 240.380 → 236.765 | 33,528 → 33,528 | 0 → 0 |
| Dispatch | 14.440 → 14.815 (+2.60%) | 973.945 → 970.550 | 356,488 → 356,616 | 54,544 → 53,832 |
| Shop | E0409 → 20.895 | unavailable → 1,006.150 | unavailable → 390,216 | unavailable → 89,760 |
| Order service | 24.720 → 26.195 (+5.97%) | 1,973.770 → 1,772.205 | 506,984 → 490,728 | 345,536 → 328,936 |

### Attribution controls

The second ten-pair block used the exact pre-R10 integration source and
compiler `db2aa277` against the same frozen reference. The process also
returned 1. [All results](paired-base.jsonl) retain the frozen E0409
diagnostics with checkout paths made relative.

```sh
root="$PWD"
(cd target/r10/pre-r10-reference && env PYTHONPATH="$root/tools" python3 -B "$root/docs/v0.1.0/evidence/orders/R10/guard.py" ../locked-reference ../paired-base --pairs 10)
env PYTHONPATH=tools python3 -B docs/v0.1.0/evidence/orders/R10/dispatch.py
```

| Guarded program | Check ms, frozen → db2aa277 | Release ms, frozen → db2aa277 | Executable B | Cache B |
| --- | ---: | ---: | ---: | ---: |
| Return-zero | 4.300 → 4.275 | 242.890 → 245.135 | 33,528 → 33,528 | 0 → 0 |
| Dispatch | 14.565 → 14.655 | 971.170 → 973.900 | 356,488 → 356,616 | 54,544 → 53,832 |
| Shop | E0409 → 22.115 | unavailable → 1,009.435 | unavailable → 390,200 | unavailable → 89,160 |
| Order service | 24.960 → 25.735 (+3.11%) | 1,994.055 → 1,776.515 | 506,984 → 490,728 | 345,536 → 335,680 |

The order service check already exceeded the frozen 2% limit before R10.
The Dispatch miss did not recur in that block. A [third direct check](dispatch.py)
used both the db2aa277 and R10 compilers on the very same Dispatch file
with SHA-256
`e9ff79c2bbd3def081e88c7702ca188bab5f3c7722dad417d9f4d6e4d76d5341`.
Across [ten randomized pairs](dispatch.jsonl) median times were
14.705 and 14.615 ms respectively, ratio **0.99388**, exit 0. This
comparison found no Dispatch regression attributable to R10. The direct
frozen Dispatch miss remains recorded above.

The [hosted one-worker checks](https://github.com/robzilla1738/slime/actions/runs/52539151868)
at `5bf0ea87`, the final implementation before evidence and workflow
changes, passed with median p99 ratio 0.86851 for 1,000 idle peers, 40,000
resets over four worker settings and two of two SQLite contention tests.
