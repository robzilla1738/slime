# Slime 0.0.10 task benchmarks

The TCP test uses the compiler defaults. The [four-worker test](#four-workers-on-both-builds) measures the native scheduler with the same worker count in both versions.

## Parked TCP readers

Can a new client get a reply while thousands of other clients withhold their
requests? How much memory does the server keep once those tasks finish?

[The Slime server](parked_readers.slime) runs one ordinary `spawn` per reader
inside `tasks(max: count)`. Each task sends a greeting, reads and echoes two
bytes, then closes its stream. After the first scope joins, a second
scope accepts two fresh connections. The driver checks one before closing
its original client sockets and one immediately after cleanup and RSS sampling.

[The Python driver](parked_readers.py) launches a fresh server with only the
loopback network grant. It opens clients in groups of 64 to limit pressure on
the listen backlog. Each client sends a one-byte preface. The server checks
it before admission because other local programs sometimes connect to a new
listener. The driver withholds the reader tokens until every client
has received its greeting and a fresh client has finished a full exchange. It
sends unique tokens in a fixed shuffled order. It checks every byte, EOF, the
join notification, both post-join exchanges and the process status.
A failed check stops the run. The five-second client timeouts apply to
each socket operation. The server gives each scope a 30-second deadline.

## Run locally

Use macOS or Linux with Python 3, `ps`, and the [native build prerequisites](../../README.md#try-slime-from-source).
Both processes need file descriptor limits above the reader count with room
for the listener, pipes and probe. The native limit of 4,096 streams leaves room
for up to 4,095 waiting clients and one probe.

```sh
cargo build --locked --release -p slime-cli
target/release/slime build bench/v010/parked_readers.slime --target native --release --out target/v010-candidate
python3 bench/v010/parked_readers.py target/v010-candidate/parked_readers --readers 256
```

For the comparison, extract a fresh copy of the integration snapshot under
`target`. Both compilers build the same benchmark source in release mode.
The driver alternates which binary goes first over four pairs per size.
If the host has few available ephemeral ports, add `--pause 30` to allow
30 seconds between pairs.

```sh
mkdir target/v010-base-src
git archive 2b3e40cd49043008b37bfe6622b5cb1e72adb283 | tar -xf - -C target/v010-base-src
cargo build --locked --manifest-path target/v010-base-src/Cargo.toml -p slime-cli
target/v010-base-src/target/debug/slime build bench/v010/parked_readers.slime --target native --release --out target/v010-baseline
python3 bench/v010/parked_readers.py target/v010-candidate/parked_readers --baseline target/v010-baseline/parked_readers --readers 256
python3 bench/v010/parked_readers.py target/v010-candidate/parked_readers --baseline target/v010-baseline/parked_readers --readers 4095
```

## What the sample measures

- `park_ms` covers client connects through receipt of every task greeting.
- `probe_ms` includes the fresh TCP connection, greeting, echo and EOF while
  the other clients are still waiting.
- `drain_ms` runs from the first token send through verification of all
  replies, EOF and the server's first scope join.
- `parked_rss_kib` and `drained_rss_kib` are server process resident memory
  before the first probe and after the join, sampled with `ps`.
  `parked_threads` includes the main thread, workers and I/O thread.

All timings include the Python client and the local TCP stack. They vary
with scheduling, host load and other loopback traffic. These samples measure
this burst and individual probes. They cannot establish sustained throughput,
tail latency or the cost of a task in isolation.

## Local measurements

The original measurements used one post-join probe. The current driver and
server add a check before clients close, so rebuild both servers together.
[Raw results](macos-arm64.json) from an 18-core Apple M5 Max running macOS
27.3.1. Each row shows medians across completed pairs. The baseline comes
from the 0.0.9 integration snapshot above, whose CLI reports 0.0.8. Both
servers used Clang 23.1.8. Their default worker counts were 4 and 18, so
the timings reflect all runtime changes together.

| Waiting clients | Build | Pairs | Threads | Park ms | Probe ms | Drain ms | Parked KiB | After join KiB |
| ---: | :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 256 | Baseline | 4 | 6 | 56.454 | 0.688 | 5.030 | 6,848 | 6,864 |
| 256 | 0.0.10 | 4 | 20 | 56.839 | 0.690 | 4.754 | 7,112 | 3,312 |
| 4,095 | Baseline | 3 | 6 | 7,180.567 | 2.480 | 295.643 | 70,736 | 70,752 |
| 4,095 | 0.0.10 | 3 | 20 | 3,661.634 | 0.733 | 94.194 | 71,408 | 6,176 |

At 4,095 readers the candidate used slightly more memory while waiting
and retained 91% less after the join. All large runs in the table verified
4,097 echoes apiece. The fourth large pair stopped when the candidate's
post-join probe timed out connecting after five seconds. The cause remains
unconfirmed. The raw report includes that failure and one successful
follow-up pair after a break, both outside the medians. The follow-up
driver added the optional pause between pairs. The timed operations and
both server binaries stayed the same.

The paired measurements predate the last changes to lock cancellation
and re-entry. After each change, a fresh candidate verified all 4,097
echoes including the post-join probe. The raw report keeps those runs
under `after_lock_cancellation` and `final_smoke`, outside the medians.

## Diagnosing the post-join timeout

The original failure occurred in the Python client's TCP `connect` after the
first scope had joined and every reader had returned the right bytes and EOF.
No protocol bytes had been sent on that connection. The original run did
not record the kernel state during the timeout, so the cause of that specific
five-second failure remains open.

The current driver requires 4,098 full exchanges at 4,095 readers. It times
each probe's TCP handshake separately from the full exchange. A probe error
reports the phase, elapsed time, kernel TCP state when available, source-port
reuse within the run and whether the server was still running. The driver
keeps the original post-close check, performs no retries and exits nonzero
on failure.

The [Python-only control](loopback_control.py) uses one process and waits for
each connection to finish connecting before calling `accept`. It identifies
the expected peer by address, closes the server ends first and verifies EOF.
Both ends share a process, so this control needs over 8,192 available file
descriptors at the largest size.

```sh
python3 -B bench/v010/loopback_control.py --readers 4095
```

[Diagnostic samples](tcp-close-macos-arm64.json) on the same Mac show how long
the handshake took on either side of closing 4,095 client sockets. Each row
is one run. The TIME_WAIT column counts all IPv4 loopback sockets in that
state on the host immediately before launching the test.

| Server | Initial TIME_WAIT | Connect before close (ms) | Connect after close (ms) | Full post-close exchange (ms) |
| --- | ---: | ---: | ---: | ---: |
| Slime | 74 | 0.374 | 21.689 | 21.829 |
| Slime | 4,872 | 0.462 | 32.838 | 33.219 |
| Python control | 28 | 0.481 | 35.363 | — |

Both Slime runs verified all 4,098 echoes. The control also showed a slower
post-close handshake while no application code was accepting connections.
No probe reused an earlier client port. Both Slime runs sampled a reader
in CLOSE_WAIT at join. After each run, a single server port accounted for
4,098 TIME_WAIT sockets in `netstat -an -p tcp`. These are system observations
and do not establish that TIME_WAIT caused the historical timeout.
A separate test withheld the greeting and confirmed the driver reported
an established connection stuck waiting for a greeting at five seconds.

A [further alternating run](paired-timeout-macos-arm64.json) after these samples completed four 4,095-reader
trials. The fourth trial used the 0.0.9 baseline and its post-close
connection took 4,770 ms. The next trial timed out at 5,000 ms in the same
TCP connect call. The raw trace called it `next_candidate_failure`, but the
alternating schedule puts the baseline first in pair 3 (trial 5), and its six
server threads and 70,768 KiB retained RSS match the baseline records (6
threads, 70,800–70,816 KiB) rather than the candidate records (20 threads,
6,096–6,128 KiB). The raw trace did not store a binary hash; the correction
rests on the schedule and worker/memory evidence and keeps the original key
unchanged. That socket was still in SYN_SENT, the server process was alive,
and the source port had not been reused within the run. All 4,095 original
readers had received their echoes and EOF before the failure. Twelve
consecutive Python-only controls at 4,095 readers completed without a
timeout. This narrows the failure to the post-join connection under
accumulated load, but does not establish whether the remaining cause is in
shared Slime network code or the host TCP stack. Release qualification must
reproduce, explain and close this failure.

## R16 follow-up on the Mac timeout

The fifth trial in [paired-timeout-macos-arm64.json](paired-timeout-macos-arm64.json)
was baseline, not candidate: reversing the order after each pair puts baseline
first in pair 3 (trial 5), and the failure has 6 threads and 70,768 KiB
retained, matching baseline (6 threads, 70,800–70,816 KiB), not candidate (20
threads, 6,096–6,128 KiB). The raw key is unchanged and now carries an
`attribution_correction` block. The earlier candidate fourth-pair failure in
[macos-arm64.json](macos-arm64.json) is preserved unchanged; its raw record has
no binary hash, socket state or queue depth.

The driver now records binary SHA-256/bytes, per-probe server listener queue
depth/incomplete depth/limit from `proc_pidfdinfo` (unprivileged macOS
`net.inet.tcp.pcblist` returned only the caller's own sockets), server endpoint
state counts, client `TCP_CONNECTION_INFO`, server threads and RSS, host load
average, phase and a 0.25 s handshake trace during a slow connect. It also
counts verified echoes, EOFs, fresh connections, joins and server exit status.
A failed probe prints one JSON failure line and exits nonzero; the evidence
proves all required failure fields in
[docs/v0.1.0/evidence/orders/R16/README.md](../../docs/v0.1.0/evidence/orders/R16/README.md).

On a MacBookPro18,1 (Apple M1 Pro, 10 logical CPUs, macOS 27.3 build 26C60,
Clang 23.1.8, Rust 1.99.1, Python 3.14.6; host load average 110–145 during the
runs), the required matrix used baseline `4df2efce` (server SHA-256
`957f173c61bfe9bfc5475d922baa7af1c2e3ee2a8326514fea01a4ec1e4c1204`,
6 threads) and candidate `74bc0681` (server SHA-256
`5285c09d167ca2110900a3135212c91bffcf6020676a2864d601b785b33bd501`,
12 threads):

- Five baseline-only runs at 4,095 readers and five at 256 readers: all
  succeeded. At 4,095 every run verified 4,098 echoes, 4,098 EOFs, 4,098 fresh
  connections, one join and exit 0; median `park_ms` 1,573.734, `drain_ms`
  367.172 and post-close connect 0.154–6.204 ms (median 0.426).
- Four-pair alternating comparisons (8 runs each) at 256 and 4,095 readers,
  back-to-back and spaced 30 s: all 32 runs succeeded with the same complete
  echo/EOF/connection/join counts. At 4,095 the post-close connect maxima were
  0.400 ms baseline and 14.142 ms candidate back-to-back, and 0.504 ms baseline
  and 1.579 ms candidate spaced. Listener queue depth was 0 against a
  kernel-clamped limit of 128 in every probe. Worker/memory evidence separated
  the builds in every run: baseline 6 threads / 70,592–70,640 KiB retained,
  candidate 12 threads / 5,680–5,696 KiB retained.
- Independent Python-only controls (`loopback_control.py`) at 256 and 4,095
  readers back-to-back and spaced 30 s (4 runs each): all 4,098 connections
  and EOFs verified; post-close connect maxima 2.294, 2.553, 2.192 and
  4.966 ms in the 256 back-to-back, 256 spaced, 4,095 back-to-back and 4,095
  spaced strata. Neither build nor the control reproduced the 5,000 ms timeout
  on this host.

A controlled full listen queue reproduces the same `SYN_SENT` connect timeout
without Slime: macOS clamps `listen(1024)` to a limit of 128
(`kern.ipc.somaxconn=128`); 128 connects complete and the next stay `SYN_SENT`
until timeout. In `queue-full-probe-control.py` the byte-identical driver
records a 5,002 ms connect timeout with `SYN_SENT`, queue depth 128/128, live
server, binary hash, worker count and 15 handshake-trace samples. The 5,000 ms
Slime failure remains unreproduced on this Mac model/OS build; the raw traces
and exact limitations are in the R16 evidence.

## Four workers on both builds

[This C test](wake_batch.c) bypasses TCP, the Slime compiler and the Python
client. Both runtimes start four workers and 4,096 Unix socket pairs. The
timer starts just before spawning the first reader. Every reader must park
before the driver writes a byte to each socket in a fixed, shuffled order.
The timer stops at the join. The test checks each byte and requires each
reader to complete exactly once. Socket creation and teardown are excluded.

Run from the repository root with Clang, Bash, the baseline commit available
locally and a file descriptor limit above 8,192 with room for the runtime.

```sh
bash bench/v010/wake_batch.sh
```

[Eight pairs](wake-batch-macos-arm64.csv) on the same Mac alternated which
runtime ran first. Each column gives its own median in milliseconds.

| Build | Spawn through park | Write through join | Total |
| :--- | ---: | ---: | ---: |
| Baseline | 761.844 | 236.106 | 999.428 |
| 0.0.10 | 16.101 | 24.473 | 40.546 |

The 24.6× ratio applies to the total time for this batch. Most of the
baseline time went into registering waits. The test excludes application
work, accepting connections and network traffic.
