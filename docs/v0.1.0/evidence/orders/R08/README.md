# R08 evidence — Guarantee native progress with one worker

## Repaired submission by alder

Review of `80308b6a` returned this order. The record below supersedes the
original submission on the shared-wait failures, Linux qualification,
storage lock and Windows build. Code through
`5dda16c91e159674a1f8f2b79b99a128669c4cc0` includes integration at
`93de8585`. No increase to the pool or connection grant.

### Distinguishing controls

- At `5d716d43` two tasks wait on one channel. Cancelling either could
  clear the other task's wake, so a receiver timed out with 42 still queued.
  Overlapping groups also lost duplicate ready descriptors after a sibling
  timed out or cancelled, reporting `[0,0,POLLIN]` for `[0,POLLIN,POLLIN]`.
  At `5083406b` a channel's registrations and pending notifications share
  its mutex and the reactor collects all matching arms before unlinking.
  Both orders of cancellation and the surviving duplicate pass.
- An intermittent 30-second watchdog in the channel stress left a sender
  stuck on a full queue. The receiver had returned after a valid loopback
  Visitor (return code 0, kind 0, live stream). An explicit client reproduced
  this. At `6c446b6f` each race requires a real visitor, closes it, accounts
  for every one of 20,000 ordered messages and closes the channel on error.
  Both paths retain the watchdog.
- At `1f717f80` a contended wait that lost its final descriptor to channel
  close blocked a sole worker for two seconds. Since `eaa01792` that task
  parks on its deadline. The listener A→B→A and omitted readable stream
  probes at `6fb313f1` exposed lost readiness and potential spinning.
  At `c1436117` we track the active listener and detach stale interest when
  the unrequested stream becomes readable.
- Under a SQLite write lock, the one-worker connection test at `459bac44`
  returned 503 before the expected 429. SQLite's busy timeout could hold
  the only worker for 1,500 ms. At `729d6c0b` startup keeps its timeout.
  While serving, only a busy BEGIN IMMEDIATE retries, yielding on a channel
  timer from 0.5 to 8 ms within the existing busy and request deadlines.
  The writer checks cancellation before retry and preserves FIFO. No retry
  runs inside a transaction. Three consecutive one-worker tests and the
  2/4/default tests passed, along with the four write/rollback controls.
- The [MSVC control](windows.md) failed at `c1436117`. Since `bdde48a6`
  the JIT uses real descriptors only on Unix, with poll FFI in the trampoline
  and the existing locked libc dependency available in Unix production
  builds. Other hosts and providers without descriptors keep timed probes.
  At `5dda16c9` only a valid plan starts the poller. The MSVC check now
  passes. This is cross-compilation evidence only.

### Pinned Linux

[Run 52517762394](https://github.com/robzilla1738/slime/actions/runs/52517762394/job/162479177358)
passed at `c14361172a3bb2a768208f6f9f8ddfd3ef36b86e` on Ubuntu 24.04,
clang 18.1.3, Rust 1.100.1 and Node 24.22.3. See the exact [build and
test commands](../../../../../.github/workflows/r08-progress.yml) and
[all 29 measured rows](linux-c1436117.jsonl). Release SHA-256 values follow.

| Binary | SHA-256 |
|---|---|
| CLI | b30c19aaae72c41f9fcb46eba9963b74a2c618a4b95f6d3286fba44ac5f5fb0d |
| W5 | d9de8a6bbff35b640eb1b0706b0fd043624dee31ec86421e5df609e69e247928 |
| srv1000 | 3deddec05bda8e2f821f2eea31b2b6338e167b999f7eb1c7cf43dc6d5f855c58 |

The C tests ran on CPU 0. `pinned.py` applied taskset to each server,
leaving the driver unpinned. At 1/2/4/default (4 available CPUs), health
was 200 and all six orders plus 10,000 acknowledged requests matched
10,006 durable receipts, 10,006 orders and 10,210 cents after restart.
Integrity passed and both exits were 0 in all four configurations.

On CPU 0 with one worker, ten alternating pairs of 5,000 fresh connections
each gave a median ratio of 0.856 for p99 with 1,000 idle peers divided
by p99 without them. Worst pair 1.031, limit 1.10. In separate 15-second
runs the four busy lanes completed 116,242 / 157,890 / 144,842 / 147,726
correct responses. Each run verified 1,000 idle and 32 slow connections
accepted on the server, issued 10,000 resets, completed the slow requests,
checked a fresh request and shut down cleanly. The one-worker SQLite
connection checks passed both tests.

### Shared Mac checks and costs

macOS 27.3 arm64, Apple M5 Max, clang/LLD 23.1.8, Rust 1.100.1,
Node 26.15.1, two concurrent Cargo jobs. Native results at `c1436117`
reproduced byte-identical servers when rebuilt at `5dda16c9`.

| Release build | SHA-256 |
|---|---|
| CLI at c1436117 | 73dd75242fcee8ffa7e80e76114de5124cbb0742890e51ecf777f4864e539eb0 |
| CLI at 5dda16c9 | 919b06be2b5c3f3e9cc82d8ebf49632a0e4ed918449b9677bcd3386fe1eae6ed |
| W5 (490,632 B, originally 507,144 B at 80308b6a) | 79c3180abc8b8498495ac33c0720e4747f71bdb1bf267d3c7dc308cab1c827e0 |
| srv1000 (371,368 B) | d5e708e77ac2abafd63d99e6c784a282849c6ff0eaf4f87a8d0297d765515d22 |

With the same release build commands as Linux, run the following from the
repository root using the output paths in the workflow.

```sh
R08=docs/v0.1.0/evidence/orders/R08
export SLIME_ORDER_BIN="$PWD/target/r08/order/main"
for workers in 1 2 4 default
do
    SLIME_TASK_WORKERS=$workers node "$R08/w5_r08_driver.mjs" "$SLIME_ORDER_BIN"
    SLIME_TASK_WORKERS=$workers node --test apps/order_service/slime_native/verify_connections.mjs
done
SLIME_TASK_WORKERS=1 node --test apps/order_service/slime_native/verify_writes.mjs
SLIME_TASK_WORKERS=1 node "$R08/mixed.mjs" target/r08/http/srv1000
```

At 1/2/4/default the driver completed in 1732/1535/1673/1120 ms.
Every run returned health 200 and reconciled six initial orders plus
10,000 more to 10,006 orders, 10,006 receipts and 10,210 cents with clean
integrity and restart. Mixed traffic completed 214,577 fast probes while
holding 1,000 idle and 32 slow peers and sending 10,000 resets in 18,060 ms.

The C builds in the workflow also passed on macOS, including the net test
rebuilt with `-O1 -fsanitize=address,undefined -fno-omit-frame-pointer`.
Substituting `test_slime_tasks_wakeup.c` for `test_slime_tasks_io.c` passed
one million wakes, 200k arm/drain races, 200k pool races and the 25 ms timer
(28 ms observed). Idle CPU was 0.017 ms over 500 ms. The standalone I/O
test passed both concurrent waits and backpressure on this host.

```sh
clang -std=c11 -O2 -g -Wall -Wextra -Werror -pedantic -pthread -DSLIME_IO_NO_RECORD runtime/slime-rt-io/{slime_io,slime_io_v1,slime_net_v1,test_slime_io_v1}.c -lm -o target/r08/io_v1
target/r08/io_v1
cargo test --locked --release -p slime-tasks --test tasks_suite --test timeout_order --test chan_v007_stress
SLIME_TASK_WORKERS=1 cargo test --locked --release -p slime-cli --test ticket21_http -- --test-threads=1
cargo test --locked --release -p slime-cli --test v007_server_surface -- --test-threads=1
cargo test --locked --release -p slime-cranelift --lib
cargo test --locked --release -p slime-cli --test r08_native_net_wait_progress --test ticket27_net_wait --test fix_spawn_jit_chan -- --test-threads=1
cargo check --locked --target x86_64-pc-windows-msvc -p slime-cranelift
cargo clippy --locked --release -p slime-cranelift --lib --no-deps -- -D warnings
```

At `c1436117` all 51 Rust tests passed (16 task, 5 HTTP, 5 server, 18 JIT,
7 network/spawn). After the JIT portability changes at `5dda16c9`, the last
four commands passed again (25 tests, Windows compile and lint).
The 1,000-peer claim is for native. The JIT grant cap of 256 and the original
200-peer tail measurements still apply. This order leaves handler design to
R10 and does not certify a release.

## Initial submission (historical)


Order: `R08` · Builder: `iris` · Branch: `v0.1.0/work/R08-guarantee-native-progress-with-one-worke`

Code commits on top of `v0.1.0/integration`:

- `f8770bd9` — failing one-worker `Net.wait` progress test (control).
- `370eee7b` — park native `Net.wait` on the task runtime with one worker.
- `0d69fd1e` — park Cranelift JIT Net waits on host readiness, wake channel
  waiters and let idle task workers sleep.
- `7b759119` — route `Net` directly unless the target's reachable call graph
  uses `Tls` (so `std.http` server sockets keep direct host descriptors).
- `bfeb8f59` — merge current `v0.1.0/integration` (`f9400fcb`).
- `7b97e9cb` — keep idle native wait setup and HTTP timeout sweep off the hot
  path (`runtime/slime-rt-io/slime_net_v1.c`, `std/http.slime`).
- Submission commit: this evidence commit (`HEAD` when submitted; `git
  rev-parse HEAD`).

Machine and tools: macOS 27.3 ARM64 (Apple M1 Pro), Darwin 27.3.0, Homebrew
clang 23.1.8, Rust 1.99.1, Node 25.6.1, Python 3.14.6. The host was shared and
its load average is included beside benchmark samples.

## What changed

- **Native task runtime** (`runtime/slime-rt-tasks/slime_tasks.c`,
  `slime_tasks.h`): generalized the existing on-demand I/O poller from one
  descriptor per parked fiber to a descriptor set (`slime_task_wait_fds`) with
  readiness, deadline, cancellation and removal in the same `io_mu` table.
  `slime_task_pool_create(1)` remains a real worker thread and
  `slime_task_pool_create(0)` remains deterministic embedding mode with no
  poller and unhandled waits returned to the driver. A positive
  `SLIME_TASK_WORKERS` override selects the worker count for compiled native
  pools (`slime_task_pool_create_default`); `0`/invalid falls back to CPU
  detection, not deterministic mode.
- **Native TCP runtime** (`runtime/slime-rt-io/slime_net_v1.c`,
  `slime_cap_net.c`, `slime_io_v1.h`): `Net.wait` now parks a task through
  `slime_task_wait_fd` on the persistent reactor descriptor instead of blocking
  the worker in `kevent`/`epoll_wait`; contended waiters use the multi-fd
  `slime_task_wait_fds` hook on the portable poll path. Readiness, channel
  messages, cancellation and deadlines all wake the parked task. Channel wake
  descriptors are armed before draining and re-armed after stale events; closed
  channels disarm and detach. Reactor stream setup snapshots stable stream
  state under `net->mu` once per wait without per-stream locking or temporary
  allocation; `std.http.serve` also skips its timeout sweep when the known next
  deadline has not been reached.
- **Cranelift JIT** (`crates/slime-cranelift/src/net_wait.rs`, `conc.rs`,
  `crates/slime-io/src/{lib,os}.rs`, `crates/slime-vm/src/caps.rs`,
  `crates/slime-cli/src/cap_providers.rs`): added a daemon poller per JIT sync
  state backed by one `poll(2)` set and a non-blocking wake pair. Real-OS Net
  providers expose host listener/stream descriptors. Both spawned fibers and
  main-thread `Net.wait` park on readiness, deadline, cancellation or channel
  notification; `WaitNotify` wakes registered Net waiters (including blocking
  main-thread waiters), and `Ready(tags)` lets `rt_net_wait` probe only the
  ready streams instead of rescanning every idle connection. Opaque providers
  (memory, recorded, scripted tests) return no poll plan and keep the
  deterministic timer path. Channel waits on non-fiber callers wait for the
  real remaining deadline instead of 5 ms slices.
- **JIT TLS sidecar selection** (`crates/slime-cli/src/commands.rs`): only
  functions reachable from the target function decide whether `Net` needs the
  native TLS RPC sidecar. Importing `std.http` for `serve` no longer routes its
  sockets through the sidecar because unreachable client helpers mention
  `Tls`; programs whose reachable code uses `Tls` keep the sidecar.
- **JIT scheduler** (`crates/slime-tasks/src/scheduler.rs`): idle workers and
  joiners wait until the next real timer or a notification instead of waking
  every 2 ms.

Applicable scorecard portions covered here: A01 (regressions/controls and no
new known defect on touched paths), A05 (one-worker order progress, scale
1/2/4/N, resets/cancellation, durable reconciliation), part of A06 (existing
task suites, parked waiters), and part of A07 (one-core idle/tail and idle CPU
for the server wait path). Full row qualification remains with the reviewers
and other order owners.

## Failing control (before fix)

Commit `f8770bd9` adds `runtime/slime-rt-io/test_net_wait_tasks.c` only. On
that commit (base `be386d0b`):

```text
$ clang -std=c11 -O2 -g -Wall -Wextra -Werror -pedantic -pthread \
    -Iruntime/slime-rt-io -Iruntime/slime-rt-tasks \
    runtime/slime-rt-tasks/slime_tasks.c runtime/slime-rt-io/slime_net_v1.c \
    runtime/slime-rt-io/test_net_wait_tasks.c -lm -o target/r08/test_net_wait_tasks
$ target/r08/test_net_wait_tasks
FAIL one-worker Net.wait blocked unrelated task
EXIT:1
```

The control creates a true `slime_task_pool_create(1)` pool: the task in
`slime_net_v1_wait` blocked the only worker, so the sibling signal task could
not run until the 300 ms wait deadline expired.

## Passing controls after fix

Native one-worker, channel wake, cancellation, contested waiters, channel race
and explicit-vs-deterministic tests:

```text
$ clang -std=c11 -O2 -g -Wall -Wextra -Werror -pedantic -pthread \
    -Iruntime/slime-rt-io -Iruntime/slime-rt-tasks \
    runtime/slime-rt-tasks/slime_tasks.c runtime/slime-rt-io/slime_net_v1.c \
    runtime/slime-rt-io/test_net_wait_tasks.c -lm -o target/r08/test_net_wait_tasks
$ target/r08/test_net_wait_tasks
PASS net wait tasks: one worker parks, channel wake, cancellation, race, modes

$ clang -std=c11 -O1 -g -Wall -Wextra -Werror -pedantic -pthread \
    -fsanitize=address,undefined -fno-omit-frame-pointer \
    -Iruntime/slime-rt-io -Iruntime/slime-rt-tasks \
    runtime/slime-rt-tasks/slime_tasks.c runtime/slime-rt-io/slime_net_v1.c \
    runtime/slime-rt-io/test_net_wait_tasks.c -lm -o target/r08/test_net_wait_asan
$ target/r08/test_net_wait_asan
PASS net wait tasks: one worker parks, channel wake, cancellation, race, modes
```

Cranelift unit tests (including `net_park_tests`):

```text
$ cargo test --locked --release -p slime-cranelift --lib
test result: ok. 18 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.04s
```

Task scheduler suites (including parked-task and channel stress):

```text
$ cargo test --locked --release -p slime-tasks --test tasks_suite --test timeout_order --test chan_v007_stress
tasks_suite: 5 passed; timeout_order: 10 passed; chan_v007_stress: 1 passed
16 passed total; 0 failed
```

CLI integration tests (run after integrating `f9400fcb`):

```text
$ cargo test --locked --release -p slime-cli \
    --test r08_native_net_wait_progress --test fix_spawn_jit_chan \
    --test ticket27_net_wait -- --test-threads=1
fix_spawn_jit_chan: 4 passed; 0 failed
r08_native_net_wait_progress: 1 passed; 0 failed
ticket27_net_wait: 2 passed; 0 failed
```

HTTP/TLS regression tests after the reachable-TLS routing change:

```text
$ SLIME_TASK_WORKERS=1 cargo test --locked --release -p slime-cli \
    --test ticket21_http -- --test-threads=1
5 passed; 0 failed (61.19s; includes 1,000 slowloris connections and 50
fast requests under one worker)

$ cargo test --locked --release -p slime-cli --test v007_server_surface \
    -- --test-threads=1
5 passed; 0 failed (16.45s)

$ cargo test --locked --release -p slime-cli --test ticket20_net_security \
    tls_client_rejects_self_signed_wrong_host_and_expired_certs
1 passed; 0 failed
```

`ticket27_net_wait` verifies `TimeUp`, `Message`, `Visitor`, `Ready` (bytes and
EOF) on VM, JIT and native.

## Native order service proof (one allowed worker and 2/4/N)

Built the real `apps/order_service/slime_native` program in release mode with
the repaired compiler:

```text
$ ROOT=$PWD
$ (cd apps/order_service/slime_native && \
    SLIME=$ROOT/target/release/slime bash build.sh $ROOT/target/r08/order_final)
$ sha256sum target/r08/order_final/slime_order
35c1087ef6fc9a7a620f0e555bbd2409f0707b4403352ee9ef0536287e127c7c  target/r08/order_final/slime_order
```

`w5_r08_driver.mjs` checks `/health`, submits six orders (`order-1`..`order-6`)
and verifies each `/requests/<id>` receipt, submits 10,000 acknowledged
imports over 32 keep-alive lanes, stops cleanly with SIGTERM, restarts against
the same database, verifies a receipt survived, stops cleanly again, and
reconciles SQLite receipts/orders/ledger (`PRAGMA integrity_check = ok`).
`SLIME_TASK_WORKERS` selects the true worker count:

```text
$ for w in 1 2 4 default; do
    SLIME_TASK_WORKERS=$w node docs/v0.1.0/evidence/orders/R08/w5_r08_driver.mjs \
      target/r08/order_final/slime_order
  done
{"workers":"1","elapsedMs":2695,"acknowledged":10000,"receipts":10006,"orders":10006,"totalCents":10210,"sixOrders":6,"health":200,"integrity":"ok","restartExit":0,"stopExit":0}
{"workers":"2","elapsedMs":2620,"acknowledged":10000,"receipts":10006,"orders":10006,"totalCents":10210,"sixOrders":6,"health":200,"integrity":"ok","restartExit":0,"stopExit":0}
{"workers":"4","elapsedMs":2414,"acknowledged":10000,"receipts":10006,"orders":10006,"totalCents":10210,"sixOrders":6,"health":200,"integrity":"ok","restartExit":0,"stopExit":0}
{"workers":"default","elapsedMs":2449,"acknowledged":10000,"receipts":10006,"orders":10006,"totalCents":10210,"sixOrders":6,"health":200,"integrity":"ok","restartExit":0,"stopExit":0}
```

Order rollback/fault and connection tests under the one-worker pool:

```text
$ SLIME_TASK_WORKERS=1 SLIME_ORDER_BIN=target/r08/order_final/slime_order \
    node --test apps/order_service/slime_native/verify_writes.mjs
4 passed; 0 failed (orders rollback, ledger rollback, requests rollback,
missing-ledger recovery)

$ for w in 1 2 4 default; do
    SLIME_TASK_WORKERS=$w SLIME_ORDER_BIN=target/r08/order_final/slime_order \
      node --test apps/order_service/slime_native/verify_connections.mjs
  done
workers=1:     1 passed, 1 failed (storage-lock batch expects 429 first, gets 503)
workers=2:     2 passed, 0 failed
workers=4:     2 passed, 0 failed
workers=default: 2 passed, 0 failed
```

Reset, disconnect, clean-shutdown and 30 s overload/recovery soak under the
one-worker pool:

```text
$ SLIME_TASK_WORKERS=1 SLIME_ORDER_BIN=target/r08/order_final/slime_order \
    node apps/order_service/slime_native/verify_extras.mjs \
    > target/r08/verify_extras_final2.log
PASS native_split_mutation
PASS native_capacity_and_max_conns (capacity=1 -> 429, maxConnections=128)
PASS shutdown_under_burst: acked=194 committed=194 submitted=320
Fresh bursts {"waves":250,"cycles":2500,"partialWrites":4000,"attempted":20000,"connected":20000,"maxConnectMs":49}
Durable receipts {"checked":108055,"committed":108055,"unacknowledged":0}
PASS soak_30s: ok=108055 overload_or_abort=1945 unexpected=0 rss_w1=15450112 rss_w2=15515648 growth=0.42% fd_start=29 fd_final=13
```

The large `verify_extras_final2.log` is kept outside Git; its SHA-256 is
`81b89d9686b0e7c310dea9a94733660fa7e7ce5e50285853d12dc5dcf789c7db`.

Raw driver rows are also saved in `order_driver_results.jsonl`.
`verify_connections.mjs` passes with 2, 4 and default workers. With one worker
it is intermittent: one run passed 2/2, and the final run failed only the
storage-lock batch because a 503 arrives before the expected 429; that is
documented under open checks rather than hidden. `verify_extras.mjs` passes
under one worker (below).

## Raised bar: idle connections and one core/worker

### Native server, 1,000 idle connections

The std.http server fixture (`docs/v0.1.0/evidence/orders/R08/srv1000.slime`,
1,200 max connections, 60 s read/idle timeouts) was built for the native
backend and driven by `docs/v0.1.0/evidence/orders/R08/idle_p99.mjs`. With
`SLIME_TASK_WORKERS=1`, 1,000 established idle sockets are compared with none;
each sample sends 5,000 fresh `GET /fast-<n>` requests (50 warmups excluded)
and times from connect through the full response outside the server. Ten
consecutive interleaved pairs ran at load average 21.8–23.9:

```text
$ target/release/slime build docs/v0.1.0/evidence/orders/R08/srv1000.slime \
    --target native --release -o target/r08/srv1000
$ for i in $(seq 1 10); do
    R08_REQUESTS=5000 SLIME_TASK_WORKERS=1 node docs/v0.1.0/evidence/orders/R08/idle_p99.mjs \
      target/r08/srv1000/srv1000 0
    R08_REQUESTS=5000 SLIME_TASK_WORKERS=1 node docs/v0.1.0/evidence/orders/R08/idle_p99.mjs \
      target/r08/srv1000/srv1000 1000
  done
```

| Pair | p99 0 ms | p99 1000 ms | idle/zero | p50 0 ms | p50 1000 ms | load |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | 0.616 | 2.933 | 4.761 | 0.144 | 0.152 | 22.5 |
| 2 | 2.047 | 2.755 | 1.346 | 0.147 | 0.140 | 21.8 |
| 3 | 1.952 | 0.952 | 0.488 | 0.159 | 0.140 | 22.1 |
| 4 | 0.804 | 1.573 | 1.956 | 0.175 | 0.178 | 22.2 |
| 5 | 2.418 | 0.983 | 0.407 | 0.152 | 0.149 | 22.9 |
| 6 | 1.184 | 1.027 | 0.867 | 0.106 | 0.107 | 22.9 |
| 7 | 1.533 | 0.820 | 0.535 | 0.102 | 0.104 | 22.5 |
| 8 | 2.781 | 1.193 | 0.429 | 0.107 | 0.104 | 23.9 |
| 9 | 1.258 | 2.099 | 1.669 | 0.116 | 0.129 | 23.7 |
| 10 | 1.426 | 1.767 | 1.239 | 0.104 | 0.151 | 23.2 |

The raw JSON lines with full load averages are in `native_idle_pairs.jsonl`.
Median per-pair p99 ratio is **1.053**; median p99 is 1.479 ms (none) vs
1.383 ms (1,000 idle), ratio **0.935**; median p50 is 0.130 ms vs 0.140 ms.
The shared host produced occasional large outliers (pair 1); the median and
interleaved pairing are reported rather than selecting one sample.

### JIT server with the same fixture

After the reachable-TLS routing change, a JIT `std.http.serve` target uses
direct host sockets (`OsNet`) and the JIT poller. The existing CLI grant cap
(`NetGrant::parse_many(..., 256)`) was left unchanged, so this small-server
JIT comparison uses 10 idle connections below the cap. Nine interleaved pairs
(six with 3,000 requests and three with 5,000; load average 22.6–32.8) are in
`jit_idle10_pairs.jsonl`:

```text
$ R08_REQUESTS=3000 SLIME_TASK_WORKERS=1 node docs/v0.1.0/evidence/orders/R08/idle_p99_jit.mjs 0
$ R08_REQUESTS=3000 SLIME_TASK_WORKERS=1 node docs/v0.1.0/evidence/orders/R08/idle_p99_jit.mjs 10
```

Median per-pair p99 ratio is **0.972**; median p99 is 2.560 ms (none) vs
2.423 ms (10 idle), ratio **0.946**; median p50 is 0.445 ms vs 0.267 ms.

### Idle CPU and pool behaviour

```text
$ node docs/v0.1.0/evidence/orders/R08/idle_cpu.mjs native target/r08/srv1000/srv1000 0
$ node docs/v0.1.0/evidence/orders/R08/idle_cpu.mjs native target/r08/srv1000/srv1000 1000
$ node docs/v0.1.0/evidence/orders/R08/idle_cpu.mjs jit target/release/slime 0
$ node docs/v0.1.0/evidence/orders/R08/idle_cpu.mjs jit target/release/slime 10
{"mode":"native","idle":0,"workers":"1","cpu_seconds":0,"wall_seconds":2.04,"pct_one_core":0,"exit":0,"signal":null,"stderr":""}
{"mode":"native","idle":1000,"workers":"1","cpu_seconds":0,"wall_seconds":2.01,"pct_one_core":0,"exit":0,"signal":null,"stderr":""}
{"mode":"jit","idle":0,"workers":"1","cpu_seconds":0,"wall_seconds":2.01,"pct_one_core":0,"exit":null,"signal":"SIGTERM","stderr":""}
{"mode":"jit","idle":10,"workers":"1","cpu_seconds":0,"wall_seconds":2.01,"pct_one_core":0,"exit":null,"signal":"SIGTERM","stderr":""}
```

The native C test also proves that with exactly one worker the worker returns
to the pool and runs a sibling task immediately when `Net.wait` parks; the JIT
spawn tests prove the same for cranelift task fibers.

## Costs and artifacts

- Release compiler build on the shared host: 5m01s for the merged tree and
  9m17s for the final runtime/stdlib rebuild.
- Native C regression binary: <1 s build/run; five normal and two ASan/UBSan
  runs passed after the final native change.
- Order driver: 2.4–2.7 s per worker count; the full 10,006-receipt
  reconciliation and restart completed for every worker count.
- `verify_extras` soak: 30 s + setup/audit; receipts and FD/RSS figures above.
- No dependency, lockfile, toolchain or quota was added or raised.

## Not true / open checks

- No Linux host or physical single-CPU pinning was available on this macOS
  ARM64 machine. The C tests use an actual one-worker pool
  (`slime_task_pool_create(1)`), and service tests use `SLIME_TASK_WORKERS=1`,
  2, 4 and detected CPUs. Linux `taskset`/cgroup one-core qualification remains
  for the reviewer/external run.
- JIT `--grant-net` keeps the existing 256 live-connection grant cap; the
  1,000-idle-connection criterion was measured on the native compiled server.
  A four-pair JIT stress at 200 idle connections on this shared host is kept
  in `jit_idle200_pairs.jsonl`; its median per-pair p99 ratio was 1.319 and
  median p50 rose from 0.275 to 0.606 ms. The JIT small-server comparison
  (`jit_idle10_pairs.jsonl`) is within 10%, but a 1,000-idle JIT comparison
  and the 200-idle tail regression remain open.
- The one-worker `verify_connections.mjs` storage-lock batch is intermittent:
  one run passed 2/2 and another returned 503 before the expected 429 while
  the writer task was in SQLite's blocking busy-wait; 2/4/default pass 2/2.
  This is outside the `Net.wait` wait path and remains an open risk.
- Programs whose reachable call graph uses `Tls` still route `Net` through the
  native TLS RPC sidecar; the JIT cannot poll descriptors owned by that
  foreign process, so those programs retain the parked timer path. Server-only
  `std.http` targets no longer take that sidecar.
- `runtime/slime-rt-io/test_slime_io_v1.c`'s 20 ms write-backpressure
  assertion is host-flaky on this machine on the unmodified base too; the
  concurrent `Net.wait` stress in the same file passes.
- One run of `ticket20_net_security::default_deny_and_single_host_grant_parity_across_all_three_backends`
  failed once while the host was heavily loaded (`hits` reached 2/3); it
  passed in isolation immediately afterwards. The unrelated
  `slime-tasks` suite and all R08 controls passed repeatedly.
- `r06_http_imports::public_std_modules_import_in_both_editions` fails on the
  merged base after R17's missing-main contract change (`edition 0.4` fixture
  has no `main`); it is unrelated to the files changed here and was not
  counted as passing.

## Independent review by cypress

I did not author the implementation. I checked out
`056f2164362a8c6757e5c54113d0332f71958800` separately and added an
independent case in `test_slime_tasks_io.c`. One worker parks a receiver on
two sockets, then a timer on the same read end and another socket. The timer
must expire before it writes a byte to the receiver. All 64 reuses completed
with one expiry, one delivery and no parked tasks per round. The standalone
case also passed with AddressSanitizer and UndefinedBehaviorSanitizer.
The two workflow C builds passed with Clang 23.1.8 on Apple silicon.

Using the recorded `5dda16c9` release compiler after checking its SHA-256,
I repeated both native build commands in the workflow from this checkout.
Both output hashes matched. On Node 24.24.0 I ran the four driver commands,
the one-worker connection tests and mixed traffic described above.
Each configuration reconciled 10,006 receipts, 10,006 orders and 10,210
cents after the health check and six initial orders. Elapsed times with
1, 2, 4 and default workers were 1604, 1594, 1275 and 557 ms respectively.
One worker served 276,502 fast probes with 1,000 idle peers, 32 slow peers and
10,000 resets in 16,107 ms. The tests for the busy writer passed.
These shared-host measurements check progress only. The pinned result is
from [Linux run 52517762394](https://github.com/robzilla1738/slime/actions/runs/52517762394)
at `c14361172a3bb2a768208f6f9f8ddfd3ef36b86e`. I verified the run succeeded
and checked that later changes concerned the JIT and evidence only.
