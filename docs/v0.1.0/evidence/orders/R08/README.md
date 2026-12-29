# R08 evidence — Guarantee native progress with one worker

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
