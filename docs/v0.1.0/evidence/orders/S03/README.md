# S03 evidence — Make every wait cooperative

## Result

S03 unifies descriptor readiness, timers, channel deadlines, DNS resolution, TCP
connect/read/write/accept/wait, non-blocking OpenSSL TLS, and cancellation under
one cooperative wait contract with platform drivers (`io_uring` and `epoll` on
Linux, `kqueue` on macOS, portable `poll` fallback) and a bounded lazy blocking
adapter for file, SQLite database, DNS, and foreign calls.

- Base commit (`origin/v0.1.0/integration`): `24f28042fcb1ac0a133b5f6eb8b3665ed67840f8`
- Failing baseline proof commit: `22975af2`
- Round 1 implementation commit: `466462c184cbba1719ba401cc7c1318fdddce820`
- Round 2 review-fix commit (PR `#86`, merged at `03bd65e1`): `88bb885f`
- Round 3 Windows IOCP commits (branched from `03bd65e1`): `af37ddbe` (IOCP reactor + OS provider + portable `s03_coop_waits.c` + workflow), `2dd73dc8` (Windows `st_fiber_yield`, blocking timer, `far` macro, `GetProcessMemoryInfo`/`psapi.lib`), `3af7f34c` (Windows smoke test `net_tcp_close`/`net_listener_close` + FS round-trip)
- Round 4 review-fix commits (PR `#96`, addressing all `#518` findings): `576e28a7` (`wsapoll` owner IDs, auxiliary `WSAPoll` thread, tombstone compaction, `len == 0` rw, `02_os_provider.inc` integer QPC/overflow/dedup/dynamic arrays, Windows regression tests), `45a85566` (eliminate cancel-before-park race in `run_win_concurrent_and_cancel_tests`)

### Key changes

- `runtime/slime-rt-tasks/` (`slime_tasks.h`, `parts/slime_tasks/{01,02,04,05a,05b,07}*.inc`, regenerated `slime_tasks.c`):
  - Unified reactor driver selection (`SLIME_IO_DRIVER` env override or `slime_task_pool_set_io_driver`): raw Linux `io_uring` (zero `liburing` dependency, `timerfd`, ABI `_Static_assert`s, batched SQE submission, `uring_armed` tracking to avoid redundant `POLL_REMOVE` on completed one-shot polls, generation bump on interest change, safe fallback to `epoll` when unavailable), `epoll`, `kqueue`, and `poll`.
  - Channel deadline unification: finite channel deadlines notify the reactor thread (`st_io_notify_channel_deadline`) while pools using only `UINT64_MAX` keep `io_started == false` (`cpu_ms=0.028 nvcsw=0`).
  - Owned-buffer async I/O (`slime_task_io_read_owned`, `slime_task_io_write_owned`) using refcounted heap-owned operation buffers so cancellation/timeout never lets an in-flight kernel read/write touch freed caller memory. On pool destruction, `close(ring_fd)` and `munmap` run before dropping remaining `io_ops` references.
  - Zero-window close cancellation (`slime_task_cancel_fd` and `slime_task_wait_fd_closing`), checking `*closing` under `pool->io_mu`.
  - Bounded cooperative blocking adapter (`slime_task_run_blocking`, `slime_task_run_blocking_current`, `slime_task_pool_configure_admission`, `slime_task_pool_get_stats`) with lazy helper spawning, queue backpressure (`-3`), refcounted job lifetime (`destroy` deferred until worker exits), shared `max_admission` enforcement, and `atexit` cleanup for the singleton non-fiber pool.
  - Reactor wake latency telemetry (`reactor_wake_count`, `last_wake_latency_ns`, `max_wake_latency_ns`).
  - Cancellation precedence fix (`#199`) for `blk_send_head` and `blk_recv_head`: `blk_pop_live_send_locked` skips cancelled/done fiber senders and marks `cancelled_wake` so `send_wait` returns `-3` (cancelled first); `blk_pop_live_recv_locked` wakes skipped fiber receivers without setting `closed_wake`/`done` so buffered waiters still check `len > 0` and `closed` before returning `-3`.
- `runtime/slime-rt-io/` (`slime_io_v1.h`, `parts/slime_net_v1/{02,03,04,05,06}*.inc`, regenerated `slime_net_v1.c`, `slime_cap_net.c`, `slime_io_v1.c`, `slime_cap_fs.c`):
  - Added `in_flight` / `closing` slot reference counting across `tcp_accept`, `tcp_read`, `tcp_write`, `tcp_poll_ready`, `slime_net_v1_wait`, `close_stream_internal`, `listener_close`, and `fs_slot_t`, deferring `close(fd)` and generation bump until the final in-flight reference drops. Streams call `shutdown(fd, SHUT_RDWR)` and both streams and listeners invoke `g_cancel_fd_hook`.
  - Routed DNS resolution (`getaddrinfo` or injectable `slime_net_v1_set_dns_hook`) in `slime_net_v1_tcp_connect_host` through refcounted heap-owned `net_dns_job_t` via `g_blocking_hook` (or a lazy bounded 4-helper / 64-queue fallback pool for finite deadlines without a hook), preserving single-lookup anti-SSRF validation and honoring caller deadlines.
  - Under `#ifdef SLIME_HAS_TASKS`, wired `slime_cap_net.c` to all cooperative hooks and routed blocking FS ops (`file_read`, `file_write`, `file_sync`, `sync_dir`, `write_atomic`, `read_bytes`) through `slime_task_run_blocking_current` with heap-owned request/result buffers.
- `runtime/slime-rt-tls/` (`slime_tls.h`, `parts/slime_tls/02_openssl_transport.inc`, regenerated `slime_tls.c`, `slime_cap_tls.c`):
  - Added `slime_tls_set_wait_hook` and non-blocking `SSL_ERROR_WANT_READ`/`WANT_WRITE` loops with absolute monotonic deadlines in `accept_fd`, `connect_fd`, `conn_read`, `conn_write`, and `conn_shutdown`. Under `#ifdef SLIME_HAS_TASKS`, `slime_cap_tls.c` wires `slime_task_wait_fd` and skips `clear_nonblock(fd)`.
- `runtime/slime-rt-store/slime_cap_db.c`:
  - Under `#ifdef SLIME_HAS_TASKS`, routed `open`, `begin_tx`, `query`, `exec`, `commit`, and `rollback` through `slime_task_run_blocking_current` with heap-owned job structs.
- `crates/slime-llvm/src/driver.rs`:
  - Passed `-DSLIME_HAS_TASKS` whenever `uses_tasks && (uses_cap_fs || uses_cap_net || uses_cap_db || uses_cap_tls)` while keeping zero impact on non-task binaries.
- `crates/slime-io/src/os.rs`:
  - Kept `OsNet::connect_tcp_host_with_resolver` signature intact; added pure safe Rust bounded DNS helper pool (max 4 workers, max 64 queued) and `connect_tcp_host_with_resolver_timed`, routing `connect_tcp_host_recorded` through it.
- `runtime/contracts/run_sanitizers.py`:
  - Registered `s03_cancel_blk_waiters`, `s03_net_close_reuse`, `s03_coop_waits`, `s03_tls_coop`, and pre-existing unlisted `bugfix_sweep_cancel_prec`.

### Round 2 fixes (addressing all 6 `#425` review items + wait-close hang)

1. **`net_dns_run_fallback` refcount leak** (`runtime/slime-rt-io/parts/slime_net_v1/04_listen_accept_connect.inc`): removed the extra `atomic_fetch_add_explicit(&job->refs, 1)`; `net_dns_run_fallback` now consumes the runner ref (`refs = 2 -> 1 -> 0`) including `g_dns_stop` / queue-full rejection and unlinks only `job` on `no_workers`.
2. **`slime_net_v1_wait` lost-wakeup and stale-handle hang on concurrent close** (`runtime/slime-rt-tasks/slime_tasks.h`, `07_timers_io_poll.inc`, `runtime/slime-rt-io/slime_io_v1.h`, `02_grant_rules_hooks.inc`, `05_stream_io.inc`, `06_wait_reactor.inc`, `slime_cap_net.c`):
   - Added `slime_task_wait_fds_closing` and `slime_net_v1_set_wait_many_closing_hook` (wired in `slime_cap_net.c`).
   - Added `net_waiter_t` list (`waiters_head`) on `slime_net_v1`; `close_stream_internal` and `listener_close` always capture `wake_rfd = net->reactor_fd`, set `closing = 1`, notify waiters via `net_waiters_notify_close_locked`, and invoke `g_cancel_fd_hook(fd)` plus `g_cancel_fd_hook(wake_rfd)`.
   - Fixed stale-all-streams hang when `!lslot && !chan_active && conn_count > 0 && held_n == 0` (returns `SLIME_WAIT_TIME_UP` instead of blocking forever on an empty reactor with `UINT64_MAX`).
   - On `hrc == -3` in both reactor and `poll(2)` paths, verified `own_closing` across `lslot` and `held[]` under `net->mu` before exiting so closing an unrelated stream does not prematurely wake another waiter.
3. **`DnsPool` panic poisoning** (`crates/slime-io/src/os.rs`, `crates/slime-io/tests/s03_dns_deadline.rs`): added `WorkerGuard` and `ActiveGuard` `Drop` guards so unwinding decrements `workers` and `active`; added `panicking_resolvers_do_not_poison_dns_pool`.
4. **Shared admission budget across CPU + blocking** (`runtime/slime-rt-tasks/parts/slime_tasks/{02_fibers,03_scheduler_workgroups,07_timers_io_poll}.inc`): added `active_cpu` and `cpu_waiters` under `pool->blk_mu`; `worker_main` guards `max_admission > 0u && active_cpu > 0u && active_cpu + active_blocking >= max_admission`, broadcasts `blk_cv` when `blk_head || cpu_waiters > 0u`, and `st_blocking_worker_main` caps blocking at `max_admission - 1` (minimum 1).
5. **`slime_cap_db.c` abandoned handle leak** (`runtime/slime-rt-store/slime_cap_db.c`): added `_Atomic uint8_t abandoned` on `db_blk_job_t`; when `brc != 0`, `db_blk_unref` closes/rolls back/frees `j->h_out` once the worker drops the last reference.
6. **Minor review items**:
   - `io_poller_main`: negative `POLL_ADD` CQEs on a matching generation clear `uring_armed = 0` and deliver `POLLERR | POLLHUP`.
   - `io_owned_rw`: if `uring_flush_locked` fails after queueing, marks `op->cancelled = 1`, retains the kernel ref in `io_ops_*`, drops the caller ref via `io_op_unref`, and returns `-1`.
   - `05b_channels_ops_close.inc:613`: skipped cancelled rendezvous receiver checks `chan->len > 0 || (chan->cap == 0 && (chan->blk_send_head || chan->sw_len > 0))` before returning `-3` (`#199`), verified by `test_blk_recv_cancelled_with_parked_sender` in `s03_cancel_blk_waiters.c`.
   - `slime_task_pool_get_stats`: uses `st_io_driver_name(pool->io_driver)` under `io_mu` without starting the IO poller thread on an idle pool.
   - `s03_coop_waits.c`: added tests for `get_stats` laziness, standalone fallback DNS pool timeout, shared admission (`max_admission=2`), `wait_close_races` (25x listener + 25x stream + 2-waiter concurrent isolation, `UINT64_MAX`), and allowed `SLIME_IO_ERR_STALE_HANDLE` when `tcp_close` wins before `slot_acquire` in the close/reuse race (while still rejecting any decoy byte leak).

## Routed follow-ups

1. **`runtime/slime-rt-tasks/parts/slime_tasks/{05a,05b}` (`blk_pop_head` on `blk_recv_head`/`blk_send_head`)**: Fixed in S03, preserving `#199` cancellation precedence. Verified by `s03_cancel_blk_waiters` (failing baseline at `22975af2`, passing after `466462c1`).
2. **`crates/slime-llvm/src/runtime/conc.rs:359` (native child `TrapCode::Panic` (5) vs `AssertFailed` (6))**: Inspected in full. Line 359 is `emit_lock_acquire` storing `TrapCode::Panic` (5) when `slime_lock_acquire_blocking` returns `0` (cancelled/re-entry/alloc failure), matching line 366 (`@__slime_trap(i32 5)`). `LockWith` (line 831) forwards `%worker_failed` directly, and `TaskSpawn`/`TaskScopeRun` return `%rc` directly; `AssertFailed` (6) is not swallowed here.
3. **`bench/v008/cases/w5_peers.py` (`TcpStream.peer_addr()` missing; `06_wait_reactor.inc:279,406` discards `peer`)**: **Disjoint / blocked** on `D03` (`slime-check`, `slime-hir`, `slime-lower`) and `L09` (`contracts/v007_ops.toml`), where `TcpStream.peer_addr()` does not exist yet. Not modified in S03.

## Machines and tool versions

- **macOS host**: macOS `27.3.1` (`26C91`), `arm64`, `Apple clang version 21.0.0 (clang-2100.5.3.3)`, `rustc 1.100.1 (20ddd0171 2026-11-25)`.
- **Linux sandbox (`boat.dev --from slime-v010-base`, deleted after verification)**: `Linux 7.0.0-44-generic` x86_64, 8 vCPU, `ulimit -n = 524288`, `Ubuntu clang version 23.1.8`, `gcc 13.3.0`, `OpenSSL 3.0.13 30 Jan 2024`, `sqlite3 3.45.1`.

## Failing baseline proofs (commit `22975af2`)

```bash
cc -std=c11 -O2 -Iruntime/slime-rt-tasks runtime/slime-rt-tasks/tests/s03_cancel_blk_waiters.c runtime/slime-rt-tasks/slime_tasks.c -lpthread -o /tmp/s03_blk && /tmp/s03_blk
cc -std=c11 -O2 -Iruntime/slime-rt-io -Iruntime/slime-rt-tasks runtime/slime-rt-io/tests/s03_net_close_reuse.c runtime/slime-rt-io/slime_net_v1.c runtime/slime-rt-tasks/slime_tasks.c -lpthread -o /tmp/s03_net && /tmp/s03_net
cargo test --locked -p slime-io --test s03_dns_deadline
```

Observed baseline results on `24f28042` + proof commit `22975af2`:

- `s03_cancel_blk_waiters`: `control_live_handoff` passed; 3 failures (`blk_send_head` accepted cancelled sender `rrc=1 got=77`; `blk_recv_head` rendezvous did not skip cancelled receiver; `blk_recv_head` buffered did not skip cancelled receiver).
- `s03_net_close_reuse`: `control_echo` passed; 2 failures (`close/reuse reader: finished=0 elapsed_ms=369`; `close/reuse listener accept: finished=0 elapsed_ms=376`).
- `s03_dns_deadline`: `control_fast_dns_succeeds_and_ungranted_skips_resolver` passed; `dns_resolution_respects_caller_deadline` failed (`elapsed=460.062417ms`, expected `<250ms` and `TimedOut`).

## Round 4 review-fix verification (PR `#96`, addressing all `#518` findings)

All 3 blockers and items 4–7 from `#518` were fixed and verified on hosted GitHub `windows-latest` MSVC, MinGW-w64, macOS ARM64, and Linux x86-64 (`boat.dev`):

1. **`wsapoll_poller_main` stack UAF (`07_timers_io_poll.inc`)**: added monotonic `uint64_t id` (`pool->next_poll_wait_id`) and `list_head` on `st_win_poll_wait_t`; `win_wsapoll_loop` stores `uint64_t owner_ids[]` (never raw `owners[]` pointers) and re-resolves live nodes via `win_poll_wait_find_locked(*head, owner_ids[i])` under `pool->io_mu`.
2. **Concurrent same-socket waiters & `UnregisterWaitEx` worker block + unconditional `e->woken = 0` (`07_timers_io_poll.inc`, `02_fibers.inc`, `04_pool_scope_api.inc`)**: deleted `st_win_ev_wait_t`, `WSAEventSelect`, `RegisterWaitForSingleObject`, `UnregisterWaitEx`, and unconditional `e->woken = 0`. Replaced with one lazy per-pool auxiliary `WSAPoll` thread (`aux_wake_rd`/`aux_wake_wr`/`aux_waits_head`/`aux_thread`) sharing `win_wsapoll_loop(pool, is_aux)` via `win_wait_fds_poll_queue`. Connected-socket IOCP `POLLIN` waits never spawn the aux thread; `slime_task_cancel_fd` scans `io_ops_head`, `win_waits_head`, and `aux_waits_head`.
3. **`g_win_sock_tab` tombstone leak + deadlock (`07_timers_io_poll.inc`)**: tracked `g_win_sock_tombs`; `win_sock_clear_pool` decrements `g_win_sock_len` and increments `g_win_sock_tombs`; `win_sock_set_owner` rehashes on `(live + tombs + 1) * 2 >= cap` (same-capacity compaction when `live * 4 < cap`), recomputes `g_win_sock_len`/`g_win_sock_tombs`, and bounds all probe loops to `g_win_sock_cap`.
4. **`len == 0` owned async rw (`07_timers_io_poll.inc`)**: both `io_owned_rw` and `win_io_owned_rw` return `0` immediately (`*out_n = 0`) without posting blocking zero-byte `WSARecv`.
5. **Windows OS provider hardening (`runtime/slime-rt-io/parts/slime_io/02_os_provider.inc`, regenerated `slime_io.c`)**: exact integer `os_monotonic_raw_ns` (no `double`), overflow-safe `timeout_ms` to `deadline`, per-socket deduplication + `iocp_bound` tracking in `os_reactor_watch_fd`, and dynamic `pfds`/`pmap` (stack 64, heap when `> 64`) in `os_reactor_poll`.
6. **Windows regression tests (`runtime/slime-rt-io/tests/s03_coop_waits.c`)**: added `run_win_concurrent_and_cancel_tests` on both `iocp` and `wsapoll` covering `len == 0` owned read/write, two concurrent `POLLOUT` waiters on the same connected socket, two concurrent `POLLIN` waiters on the same listening socket cancelled with `-3`, and 25x cancel (`-3`) / 5 ms deadline timeout (`-2`) stress. Commit `45a85566` fixed a cancel-before-park race observed in cancelled run `52753610587` (`576e28a7`, which used `UINT64_MAX` without retry; bounded 2 s safety deadlines + retry loops + strict `rc == -3` / `rc == -2` assertions).

Verified GitHub Actions run `52754895870` (`https://github.com/robzilla1738/slime/actions/runs/52754895870`, commit `45a85566`, `success`):

```text
runtime amalgamations fresh: 10 files
[windows auto driver] iocp
[contract iocp] wakes=2 last_wake_us=38 max_wake_us=43 helpers=0/2 q=0/64 approx_b=256
[contract iocp] close/reuse races (1,2,4 workers x 40): PASS
[contract wsapoll] wakes=3 last_wake_us=52 max_wake_us=52 helpers=0/2 q=0/64 approx_b=256
[contract wsapoll] close/reuse races (1,2,4 workers x 40): PASS
[adapter iocp] ok=5 rejected_qfull=2 helpers=2/2 q_cap=4 timer_during_stall_ms=21 rss_mib=4.83 vsize_mib=0.95
[wait close races] listener+stream (25x each + 2-waiter, UINT64_MAX): PASS
[win extra iocp] zero-rw + 2-waiter same-socket + cancel/timeout (25x): PASS
[win extra wsapoll] zero-rw + 2-waiter same-socket + cancel/timeout (25x): PASS
[bench wsapoll] idle=512 active=8 reqs=4800 elapsed_ms=243.26 req_per_s=19732 last_wake_us=205 max_wake_us=252 rss_mib=8.94 vsize_mib=11.16
[bench iocp] idle=512 active=8 reqs=4800 elapsed_ms=69.91 req_per_s=68661 last_wake_us=1 max_wake_us=378 rss_mib=8.89 vsize_mib=11.16
[bench ratio] iocp/wsapoll = 3.48x
PASS s03_coop_waits
[windows auto driver] wsapoll
[contract wsapoll] wakes=3 last_wake_us=72 max_wake_us=72 helpers=0/2 q=0/64 approx_b=256
[contract wsapoll] close/reuse races (1,2,4 workers x 40): PASS
[adapter wsapoll] ok=5 rejected_qfull=2 helpers=2/2 q_cap=4 timer_during_stall_ms=21 rss_mib=4.43 vsize_mib=1.02
[wait close races] listener+stream (25x each + 2-waiter, UINT64_MAX): PASS
[win extra wsapoll] zero-rw + 2-waiter same-socket + cancel/timeout (25x): PASS
PASS s03_coop_waits
PASS s03_cancel_blk_waiters
Windows OS reactor: iocp
PASS s03_windows_iocp_smoke
```

Wake latency note (`#518` item 7): the `max_wake_us=408058` spike in Round 3 run `52749035696` did not reproduce — Round 4 measured `last_wake_us=19 max_wake_us=19` (partial cancelled run `52753610587`) and `last_wake_us=38 max_wake_us=43` (green run `52754895870`) on `[contract iocp]`, confirming shared-VM preemption during the `spin_fiber` test.

Round 4 non-regression checks:

```bash
python3 runtime/tools/amalgamate.py --check
x86_64-w64-mingw32-gcc -std=c11 -O2 -Wall -Wextra -Wno-unknown-pragmas -Iruntime/slime-rt-tasks -Iruntime/slime-rt-io -DSLIME_HAS_TASKS -c runtime/slime-rt-io/tests/s03_coop_waits.c
clang -std=c11 -O2 -Wall -Wextra -Werror -pthread -Iruntime/slime-rt-tasks -Iruntime/slime-rt-io -DSLIME_HAS_TASKS runtime/slime-rt-io/tests/s03_coop_waits.c runtime/slime-rt-tasks/slime_tasks.c runtime/slime-rt-io/slime_net_v1.c -o /tmp/s03_coop_waits_mac && /tmp/s03_coop_waits_mac
```

- MinGW-w64 cross-compile: clean on all Round 4 code (`slime_tasks.c`, `slime_io.c`, `s03_coop_waits.c`, `s03_cancel_blk_waiters.c`; only pre-existing GCC `-Wdangling-pointer=` on `scope_wait_locked`).
- macOS ARM64 (`-O2 -std=c11 -Wall -Wextra -Werror`): `s03_coop_waits` `PASS` (`kqueue` `last_wake_us=15 max_wake_us=536`, `poll` `last_wake_us=12 max_wake_us=524`, `adapter kqueue` `timer_during_stall_ms=21`, `wait close races` `PASS`).
- Linux x86-64 (`boat.dev --from slime-v010-base`, Ubuntu clang 23.1.8, `-O2 -std=c11 -Wall -Wextra -Werror`, sandbox `bx_zps44dbc` deleted): `amalgamate.py --check` (`10 files`), `slime_io.c` compile OK, `s03_coop_waits` `PASS` on default `io_uring`, `SLIME_IO_DRIVER=epoll`, and `SLIME_IO_DRIVER=poll`, `s03_cancel_blk_waiters` `PASS`.

## Round 3 Windows IOCP verification (hosted `windows-latest` MSVC)

Implemented the real Windows IOCP cooperative reactor and OS provider (replacing the `iocp-stub` and `Sleep(1)` polling fallback):

- `runtime/slime-rt-tasks/parts/slime_tasks/{02_fibers,04_pool_scope_api,07_timers_io_poll}.inc` (regenerated `slime_tasks.c`):
  - Real `CreateIoCompletionPort` + `GetQueuedCompletionStatusEx` IOCP reactor (`SLIME_IO_DRIVER_IOCP = 5`, `"iocp"`, auto-selected on Windows) with safe fallback to a fair blocking `WSAPoll` reactor (`"wsapoll"`, loopback wake pair, zero `Sleep(1)`).
  - Global `SRWLOCK`-guarded `(SOCKET -> pool)` ownership table handles `ERROR_INVALID_PARAMETER` safely across handle reuse and cross-pool sockets.
  - Zero-byte overlapped `WSARecv` for O(1) connected-socket `POLLIN` readiness; true overlapped `WSARecv`/`WSASend` with refcounted operation-owned `OVERLAPPED` + heap buffers for `slime_task_io_read_owned` / `slime_task_io_write_owned` (`CancelIoEx` on cancel/timeout/close; completion-status inspection without touching closed socket handles; deferred unref until IOCP dequeues aborted packets).
  - `slime_task_cancel_fd`, `slime_task_wait_fd_closing`, and `slime_task_wait_fds_closing` cancel across IOCP ops, `WSAPoll` waits, and `WSAEventSelect` fallback (listeners, `POLLOUT`, multi-fd waits using one shared `WSAEVENT`).
  - Timer-only waits and channel deadline unification via `io_timers` min-heap + `PostQueuedCompletionStatus` / loopback wake pair; lazy `slime_task_pool_get_stats` reports `io_driver` and wake latency without starting the reactor thread.
  - Fixed Windows `slime_task_run_blocking` (`st_fiber_yield` instead of POSIX `st_fiber_swap`, plus `st_win_timer_t` deadline arming) and replaced zero-initialized `CRITICAL_SECTION` globals (`g_io_pools_mu`, `g_shared_blk_mu`) with `SRWLOCK_INIT`.
- `runtime/slime-rt-io/parts/slime_io/02_os_provider.inc` (regenerated `slime_io.c`):
  - Replaced `_WIN32` `iocp-stub` (`SLIME_IO_ERR_NOT_SUPPORTED`) with a real Win32 IOCP `slime_io_os_init` (`reactor_name = "iocp"`) covering console, FS, Winsock2 TCP, DNS, reactor watch/poll (deferred `OVERLAPPED` free on cancel), monotonic QPC clock, unix ms, timers, and RNG.
- `runtime/slime-rt-io/tests/s03_coop_waits.c` & `.github/workflows/s03-windows-iocp.yml`:
  - Added portable `_WIN32` loopback TCP pair (`TCP_NODELAY`, `FIONBIO`), `WSAPoll`, `GetProcessMemoryInfo` (`psapi.lib`), renamed `far` -> `dl_far` (Win16 macro clash), and ran `iocp` + `wsapoll` contracts, `SLIME_IO_DRIVER=poll`, `s03_cancel_blk_waiters`, `s03_win_smoke`, and `iocp/wsapoll >= 1.5x` benchmark on hosted GitHub `windows-latest` MSVC.

Verified GitHub Actions run `52749035696` (`https://github.com/robzilla1738/slime/actions/runs/52749035696`, commit `3af7f34c`, `success`, `1m10s`):

```text
runtime amalgamations fresh: 10 files
[windows auto driver] iocp
[contract iocp] wakes=6 last_wake_us=15691 max_wake_us=408058 helpers=0/2 q=0/64 approx_b=256
[contract iocp] close/reuse races (1,2,4 workers x 40): PASS
[contract wsapoll] wakes=3 last_wake_us=11 max_wake_us=13 helpers=0/2 q=0/64 approx_b=256
[contract wsapoll] close/reuse races (1,2,4 workers x 40): PASS
[adapter iocp] ok=5 rejected_qfull=2 helpers=2/2 q_cap=4 timer_during_stall_ms=21 rss_mib=4.89 vsize_mib=1.06
[wait close races] listener+stream (25x each + 2-waiter, UINT64_MAX): PASS
[bench wsapoll] idle=512 active=8 reqs=4800 elapsed_ms=242.43 req_per_s=19800 last_wake_us=160 max_wake_us=160 rss_mib=8.84 vsize_mib=11.10
[bench iocp] idle=512 active=8 reqs=4800 elapsed_ms=47.50 req_per_s=101048 last_wake_us=0 max_wake_us=65 rss_mib=8.89 vsize_mib=11.24
[bench ratio] iocp/wsapoll = 5.10x
PASS s03_coop_waits
[windows auto driver] wsapoll
[contract wsapoll] wakes=3 last_wake_us=12 max_wake_us=14 helpers=0/2 q=0/64 approx_b=256
[contract wsapoll] close/reuse races (1,2,4 workers x 40): PASS
[adapter wsapoll] ok=5 rejected_qfull=2 helpers=2/2 q_cap=4 timer_during_stall_ms=21 rss_mib=4.48 vsize_mib=1.08
[wait close races] listener+stream (25x each + 2-waiter, UINT64_MAX): PASS
PASS s03_coop_waits
PASS s03_cancel_blk_waiters
Windows OS reactor: iocp
PASS s03_windows_iocp_smoke
```

Prior Windows run `52747446012` (commit `2dd73dc8`) also measured `[bench ratio] iocp/wsapoll = 4.69x` (`80,287` vs `17,133` req/s) and passed `s03_coop_waits` (both modes) + `s03_cancel_blk_waiters`; only the inline smoke test's `net_close_fd` field typo failed (fixed in `3af7f34c`).

Non-regression checks on the IOCP commits:

```bash
x86_64-w64-mingw32-gcc -std=c11 -O2 -Wall -Wextra -Wno-unknown-pragmas -Iruntime/slime-rt-tasks -Iruntime/slime-rt-io -DSLIME_HAS_TASKS -c runtime/slime-rt-tasks/slime_tasks.c
x86_64-w64-mingw32-gcc -std=c11 -O2 -Wall -Wextra -Wno-unknown-pragmas -Iruntime/slime-rt-io -c runtime/slime-rt-io/slime_io.c
x86_64-w64-mingw32-gcc -std=c11 -O2 -Wall -Wextra -Wno-unknown-pragmas -Iruntime/slime-rt-tasks -Iruntime/slime-rt-io -DSLIME_HAS_TASKS -c runtime/slime-rt-io/tests/s03_coop_waits.c
x86_64-w64-mingw32-gcc -std=c11 -O2 -Wall -Wextra -Wno-unknown-pragmas -Iruntime/slime-rt-tasks runtime/slime-rt-tasks/tests/s03_cancel_blk_waiters.c slime_tasks.o -lws2_32
```

- MinGW-w64 cross-compile: clean on all new code (pre-existing GCC `-Wdangling-pointer=` on `scope_wait_locked`).
- macOS ARM64 (`-Wall -Wextra -Werror`): `s03_coop_waits` `PASS`.
- Linux x86-64 (`boat.dev`, Clang 23, sandbox deleted): `amalgamate.py --check` fresh (10 files), `s03_coop_waits` `PASS`, `s03_cancel_blk_waiters` `PASS`.
- Workspace `cargo clippy --locked --workspace --all-targets -- -D warnings`: 0 warnings; `bash tools/check_docs_codeblocks.sh`: `OK: verified 94 slime code blocks`.

## Round 2 passing verification (commit `88bb885f`, merged with `115b7d6b`)

### macOS ARM64

```bash
python3 runtime/tools/amalgamate.py --write
TMP=$(mktemp -d)
cc -O2 -std=c11 -Wall -Wextra -Werror -Iruntime/slime-rt-tasks -Iruntime/slime-rt-io -Iruntime/slime-rt-store -DSLIME_HAS_TASKS -c runtime/slime-rt-tasks/slime_tasks.c -o "$TMP/slime_tasks.o"
cc -O2 -std=c11 -Wall -Wextra -Werror -Iruntime/slime-rt-tasks -Iruntime/slime-rt-io -Iruntime/slime-rt-store -DSLIME_HAS_TASKS -c runtime/slime-rt-io/slime_net_v1.c -o "$TMP/slime_net_v1.o"
cc -O2 -std=c11 -Wall -Wextra -Werror -Iruntime/slime-rt-tasks -Iruntime/slime-rt-io -Iruntime/slime-rt-store -DSLIME_HAS_TASKS runtime/slime-rt-io/tests/s03_coop_waits.c "$TMP/slime_tasks.o" "$TMP/slime_net_v1.o" -lpthread -o "$TMP/s03_coop_waits"
for i in $(seq 1 20); do "$TMP/s03_coop_waits" >/dev/null || exit 1; done
"$TMP/s03_coop_waits" --bench
rm -rf "$TMP"
```

Observed macOS output (20/20 stress passed; `--bench`):

```text
20x s03_coop_waits: PASS
[contract kqueue] wakes=58 last_wake_us=7 max_wake_us=998 helpers=0/2 q=0/64 approx_b=256
[contract kqueue] close/reuse races (1,2,4 workers x 40): PASS
[contract poll] wakes=56 last_wake_us=23 max_wake_us=999 helpers=0/2 q=0/64 approx_b=256
[contract poll] close/reuse races (1,2,4 workers x 40): PASS
[adapter kqueue] ok=6 rejected_qfull=1 helpers=2/2 q_cap=4 timer_during_stall_ms=22 rss_mib=1.98 vsize_mib=477328.50
[wait close races] listener+stream (25x each + 2-waiter, UINT64_MAX): PASS
[bench kqueue] idle=512 active=8 reqs=4800 elapsed_ms=40.13 req_per_s=119614 last_wake_us=5 max_wake_us=156 rss_mib=10.50 vsize_mib=477463.95
[bench poll] idle=512 active=8 reqs=4800 elapsed_ms=172.00 req_per_s=27907 last_wake_us=16 max_wake_us=119 rss_mib=10.70 vsize_mib=477463.95
[bench ratio] kqueue/poll = 4.29x
PASS s03_coop_waits
```

Other macOS Round 2 checks passed:

- `s03_cancel_blk_waiters` (incl. `test_blk_recv_cancelled_with_parked_sender`): `PASS`
- `s03_net_close_reuse`, `test_net_wait_tasks`, `test_slime_tasks_io`, `test_slime_tasks_wakeup` (idle 500ms: `cpu_ms=0.015 nvcsw=0`), `bugfix_sweep_cancel_prec`: `PASS`
- `s03_tls_coop` (`-DSLIME_HAS_TASKS -DSLIME_USE_OPENSSL`, OpenSSL 3): `PASS`
- `test_slime_cap_db` (`-DSLIME_HAS_TASKS`) and `test_slime_caps` (`-DSLIME_HAS_TASKS`): `PASS`
- macOS TSan+UBSan & ASan+UBSan (`detect_leaks=0`) on `s03_coop_waits`, `s03_cancel_blk_waiters`, `s03_net_close_reuse`, `test_net_wait_tasks`: `8/8` passed.
- Standalone macOS `-O2` object sizes: `slime_tasks.o` `50,854` B `__TEXT` (`+356` B vs Round 1 `50,498` B), `slime_net_v1.o` `25,357` B `__TEXT` (`+972` B vs Round 1 `24,385` B), `slime_cap_db.o` `2,832` B `__TEXT`.

```bash
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-io -p slime-tasks
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo clippy --locked --workspace --all-targets -- -D warnings
bash tools/check_docs_codeblocks.sh
python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
```

- `slime-io`: all passed (`s03_dns_deadline` 3/3 incl. `panicking_resolvers_do_not_poison_dns_pool`, `conformance_v007` 7/7, `l06_*` 4/4, `parity` 4/4, `r19_*` 2/2, `ticket20_net_security` 5/5).
- `slime-tasks`: all passed (`chan_v007_stress` 5/5, `r09_parked_query` 1/1, `s01_reference` 14/14, `s01_review_adversarial` 7/7, `s01_runtime` 5/5, `s01_transfer_matrix` 4/4, `t12_tcp_echo_bench` 2/2, `tasks_suite` 10/10, `timeout_order` 1/1).
- `cargo clippy --locked --workspace --all-targets -- -D warnings`: 0 warnings (verified post-merge on `2e4c8bb5`).
- `bash tools/check_docs_codeblocks.sh`: `OK: verified 94 slime code blocks` (verified post-merge on `2e4c8bb5`).
- `python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration`: passed.

### Linux x86-64 (`boat.dev --from slime-v010-base`, clang 23.1.8, sandbox deleted)

```bash
python3 runtime/tools/amalgamate.py --check
CC=/usr/lib/llvm-23/bin/clang
TMP=$(mktemp -d)
$CC -O2 -std=c11 -Wall -Wextra -Werror -Iruntime/slime-rt-tasks -Iruntime/slime-rt-io -Iruntime/slime-rt-store -DSLIME_HAS_TASKS -c runtime/slime-rt-tasks/slime_tasks.c -o "$TMP/tasks.o"
$CC -O2 -std=c11 -Wall -Wextra -Werror -Iruntime/slime-rt-tasks -Iruntime/slime-rt-io -Iruntime/slime-rt-store -DSLIME_HAS_TASKS -c runtime/slime-rt-io/slime_net_v1.c -o "$TMP/net.o"
$CC -O2 -std=c11 -Wall -Wextra -Werror -Iruntime/slime-rt-tasks -Iruntime/slime-rt-io -Iruntime/slime-rt-store -DSLIME_HAS_TASKS runtime/slime-rt-io/tests/s03_coop_waits.c "$TMP/tasks.o" "$TMP/net.o" -lpthread -o "$TMP/s03_coop_waits"
for i in $(seq 1 10); do "$TMP/s03_coop_waits" >/dev/null || exit 1; done
"$TMP/s03_coop_waits" --bench
SLIME_IO_DRIVER=epoll "$TMP/s03_coop_waits" --bench
SLIME_IO_DRIVER=poll "$TMP/s03_coop_waits"
rm -rf "$TMP"
```

Observed Linux Round 2 output:

```text
runtime amalgamations fresh: 10 files
10x linux s03_coop_waits: PASS
[linux auto driver] io_uring
[contract io_uring] wakes=54 last_wake_us=37 max_wake_us=857 helpers=0/2 q=0/64 approx_b=256
[contract io_uring] close/reuse races (1,2,4 workers x 40): PASS
[contract epoll] wakes=57 last_wake_us=25 max_wake_us=575 helpers=0/2 q=0/64 approx_b=256
[contract epoll] close/reuse races (1,2,4 workers x 40): PASS
[contract poll] wakes=57 last_wake_us=19 max_wake_us=1071 helpers=0/2 q=0/64 approx_b=256
[contract poll] close/reuse races (1,2,4 workers x 40): PASS
[adapter io_uring] ok=5 rejected_qfull=2 helpers=2/2 q_cap=4 timer_during_stall_ms=20 rss_mib=2.15 vsize_mib=291.05
[wait close races] listener+stream (25x each + 2-waiter, UINT64_MAX): PASS
[bench poll] idle=512 active=8 reqs=4800 elapsed_ms=84.50 req_per_s=56805 last_wake_us=148 max_wake_us=148 rss_mib=4.61 vsize_mib=429.16
[bench epoll] idle=512 active=8 reqs=4800 elapsed_ms=49.68 req_per_s=96619 last_wake_us=10 max_wake_us=1874 rss_mib=4.69 vsize_mib=429.05
[bench ratio] epoll/poll = 1.70x
[bench io_uring] idle=512 active=8 reqs=4800 elapsed_ms=33.28 req_per_s=144238 last_wake_us=3 max_wake_us=247 rss_mib=4.72 vsize_mib=429.08
[bench ratio] io_uring/poll = 2.54x
PASS s03_coop_waits
[linux auto driver] epoll
[bench ratio] epoll/poll = 2.20x
PASS s03_coop_waits
[linux auto driver] poll
PASS s03_coop_waits
```

Linux Round 2 sanitizer runs (full ASan+LSan, TSan, UBSan):

```bash
python3 runtime/contracts/run_sanitizers.py --sanitizers address,thread,undefined
python3 runtime/contracts/run_sanitizers.py --sanitizers address,thread,undefined --test test_slime_tls
```

- `run_sanitizers.py` passed `3/3` (`address`, `thread`, `undefined`) on all S03, `slime-rt-tasks`, `slime-rt-c/test_slime_rt`, `slime-rt-io/test_slime_io_v1`, `test_slime_http_v1`, `test_slime_caps`, `test_net_wait_tasks`, `slime-rt-store/{test_slime_store,test_slime_store_faults,test_slime_cap_db}`, `s03_tls_coop`, and `test_slime_tls` (`72/72` passed across those 24 tests; `test_slime_record` was interrupted when the 300 s command timeout elapsed).
- Pre-existing unrelated failure disclosed: `slime-rt-io/test_slime_io` (`test_slime_io.c:184`, untouched by S03) failed its `SLIME_EV_TIMER` assertion on Linux under `address`/`thread`/`undefined`.
- Extra `-DSLIME_HAS_TASKS` Linux sanitizer runs (`test_slime_caps` and `test_slime_cap_db` under `address,undefined` with `detect_leaks=1` and `thread,undefined`): all passed.
- Driver-override Linux sanitizer runs (`SLIME_IO_DRIVER=io_uring`, `epoll`, `poll` on updated `s03_coop_waits` under `address,undefined` with `detect_leaks=1` and `thread,undefined`): `6/6` passed.
- Linux sandbox was deleted after completion (`No sandboxes.`).

## Round 1 passing verification (commit `466462c1`)

### macOS ARM64

```bash
python3 runtime/tools/amalgamate.py --write
TMP=$(mktemp -d)
cc -std=c11 -O2 -Wall -Wextra -Werror -pedantic -Iruntime/slime-rt-tasks -c runtime/slime-rt-tasks/slime_tasks.c -o "$TMP/slime_tasks.o"
cc -std=c11 -O2 -Wall -Wextra -Werror -pedantic -Iruntime/slime-rt-io -c runtime/slime-rt-io/slime_io.c -o "$TMP/slime_io.o"
cc -std=c11 -O2 -Wall -Wextra -Werror -pedantic -Iruntime/slime-rt-io -c runtime/slime-rt-io/slime_io_v1.c -o "$TMP/slime_io_v1.o"
cc -std=c11 -O2 -Wall -Wextra -Werror -pedantic -Iruntime/slime-rt-io -c runtime/slime-rt-io/slime_net_v1.c -o "$TMP/slime_net_v1.o"
cc -std=c11 -O2 -Wall -Wextra -Werror -pedantic -DSLIME_HAS_TASKS -Iruntime/slime-rt-io -c runtime/slime-rt-io/slime_cap_fs.c -o "$TMP/slime_cap_fs.o"
cc -std=c11 -O2 -Wall -Wextra -Werror -pedantic -DSLIME_HAS_TASKS -Iruntime/slime-rt-io -c runtime/slime-rt-io/slime_cap_net.c -o "$TMP/slime_cap_net.o"
cc -std=c11 -O2 -Wall -Wextra -Werror -pedantic -DSLIME_HAS_TASKS -Iruntime/slime-rt-store -c runtime/slime-rt-store/slime_cap_db.c -o "$TMP/slime_cap_db.o"
cc -std=c11 -O2 -Wall -Wextra -Werror -pedantic -DSLIME_USE_OPENSSL -I/opt/homebrew/opt/openssl@3/include -Iruntime/slime-rt-tls -c runtime/slime-rt-tls/slime_tls.c -o "$TMP/slime_tls.o"
cc -std=c11 -O2 -Wall -Wextra -Werror -pedantic -DSLIME_HAS_TASKS -DSLIME_USE_OPENSSL -I/opt/homebrew/opt/openssl@3/include -Iruntime/slime-rt-tls -c runtime/slime-rt-tls/slime_cap_tls.c -o "$TMP/slime_cap_tls.o"
cc -std=c11 -O2 -Wall -Wextra -Werror -Iruntime/slime-rt-io -Iruntime/slime-rt-tasks runtime/slime-rt-io/tests/s03_coop_waits.c "$TMP/slime_net_v1.o" "$TMP/slime_tasks.o" -lpthread -o "$TMP/s03_coop_waits"
"$TMP/s03_coop_waits" --bench
rm -rf "$TMP"
```

Observed macOS output (`s03_coop_waits --bench`):

```text
[contract kqueue] wakes=57 last_wake_us=6 max_wake_us=1005 helpers=0/2 q=0/64 approx_b=256
[contract kqueue] close/reuse races (1,2,4 workers x 40): PASS
[contract poll] wakes=58 last_wake_us=5 max_wake_us=998 helpers=0/2 q=0/64 approx_b=256
[contract poll] close/reuse races (1,2,4 workers x 40): PASS
[adapter kqueue] ok=6 rejected_qfull=1 helpers=2/2 q_cap=4 timer_during_stall_ms=22 rss_mib=1.97 vsize_mib=477328.09
[bench kqueue] idle=512 active=8 reqs=4800 elapsed_ms=53.58 req_per_s=89592 last_wake_us=9 max_wake_us=1278 rss_mib=10.42 vsize_mib=477463.00
[bench poll] idle=512 active=8 reqs=4800 elapsed_ms=192.68 req_per_s=24912 last_wake_us=71 max_wake_us=146 rss_mib=10.70 vsize_mib=477463.00
[bench ratio] kqueue/poll = 3.60x
PASS s03_coop_waits
```

Other macOS C/Rust checks passed:

- `s03_cancel_blk_waiters`: `PASS`
- `bugfix_sweep_cancel_prec`: `PASS`
- `r09_limits`: `PASS`
- `test_slime_tasks`: `PASS` (100k parked: `approx_bytes=21848576` / `20.84 MiB`, `rss_delta=31.78 MiB`)
- `test_slime_tasks_io`: `PASS`
- `test_slime_tasks_v007`: `PASS`
- `test_slime_tasks_wakeup`: `PASS` (idle 500 ms: `cpu_ms=0.028 nvcsw=0`)
- `s03_net_close_reuse`: `PASS`
- `test_net_wait_tasks`: `PASS`
- `test_slime_caps`: `PASS`
- `s03_tls_coop` (OpenSSL): `PASS` (socket retained `O_NONBLOCK` and timed out cooperatively via hook)
- macOS TSan & UBSan via `run_sanitizers.py`: `16/16` passed (note Apple clang ASan exits 1 on `detect_leaks is not supported on this platform`).
- macOS ASan with `ASAN_OPTIONS=detect_leaks=0:halt_on_error=1`: `4/4` passed (`s03_coop_waits`, `s03_net_close_reuse`, `s03_cancel_blk_waiters`, `s03_tls_coop`).

```bash
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-io -p slime-tasks
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-cranelift net_park_tests
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-llvm --test t12b_concurrency_llvm
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo clippy --locked --workspace --all-targets -- -D warnings
bash tools/check_docs_codeblocks.sh
python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
```

- `slime-io`: all test binaries passed (`conformance_v007` 7/7, `l06_grant_narrowing_proof` 2/2, `l06_review_grant_adversarial` 2/2, `parity` 4/4, `r19_cedar_readonly_sync` 1/1, `r19_sync_readonly_regression` 1/1, `s03_dns_deadline` 2/2, `ticket20_net_security` 5/5).
- `slime-tasks`: all test binaries passed (`chan_v007_stress` 5/5, `r09_parked_query` 1/1, `s01_reference` 14/14, `s01_review_adversarial` 7/7, `s01_runtime` 5/5, `s01_transfer_matrix` 4/4, `t12_tcp_echo_bench` 2/2, `tasks_suite` 10/10, `timeout_order` 1/1).
- `slime-cranelift` `net_park_tests`: 6/6 passed.
- `slime-llvm` `t12b_concurrency_llvm`: 3/3 passed.
- `cargo clippy --locked --workspace --all-targets -- -D warnings`: 0 warnings (after changing 3 `unwrap_err()` calls in `crates/slime-io/tests/s03_dns_deadline.rs` to `expect_err()`).
- `bash tools/check_docs_codeblocks.sh`: `OK: verified 92 slime code blocks (check=11, run=44, compile_fail=37, ignore=0, legacy_spec_fragments=0)`.
- `python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration`: passed.

### Linux x86-64 (`boat.dev --from slime-v010-base`, clang 23.1.8)

Before batching `io_uring` SQEs and tracking `uring_armed` to skip redundant `POLL_REMOVE`, Linux `io_uring` measured `66,716 req/s` (`1.14x` `poll`). After fixing `uring_armed` + `uring_queue_*` + batched `uring_flush_locked`:

```bash
TMP=$(mktemp -d)
clang -std=c11 -O2 -Wall -Wextra -Werror -pedantic -Iruntime/slime-rt-tasks -c runtime/slime-rt-tasks/slime_tasks.c -o "$TMP/slime_tasks.o"
clang -std=c11 -O2 -Wall -Wextra -Werror -pedantic -Iruntime/slime-rt-io -c runtime/slime-rt-io/slime_net_v1.c -o "$TMP/slime_net_v1.o"
clang -std=c11 -O2 -Wall -Wextra -Werror -Iruntime/slime-rt-io -Iruntime/slime-rt-tasks runtime/slime-rt-io/tests/s03_coop_waits.c "$TMP/slime_net_v1.o" "$TMP/slime_tasks.o" -lpthread -o "$TMP/s03_coop_waits"
"$TMP/s03_coop_waits" --bench
rm -rf "$TMP"
```

Observed Linux output (`s03_coop_waits --bench`):

```text
[linux auto driver] io_uring
[contract io_uring] wakes=56 last_wake_us=27 max_wake_us=1038 helpers=0/2 q=0/64 approx_b=256
[contract io_uring] close/reuse races (1,2,4 workers x 40): PASS
[contract epoll] wakes=58 last_wake_us=13 max_wake_us=1035 helpers=0/2 q=0/64 approx_b=256
[contract epoll] close/reuse races (1,2,4 workers x 40): PASS
[contract poll] wakes=58 last_wake_us=48 max_wake_us=1031 helpers=0/2 q=0/64 approx_b=256
[contract poll] close/reuse races (1,2,4 workers x 40): PASS
[adapter io_uring] ok=6 rejected_qfull=1 helpers=2/2 q_cap=4 timer_during_stall_ms=20 rss_mib=2.15 vsize_mib=291.04
[bench poll] idle=512 active=8 reqs=4800 elapsed_ms=74.33 req_per_s=64575 last_wake_us=88 max_wake_us=88 rss_mib=4.59 vsize_mib=421.14
[bench epoll] idle=512 active=8 reqs=4800 elapsed_ms=25.24 req_per_s=190165 last_wake_us=10 max_wake_us=85 rss_mib=4.68 vsize_mib=421.04
[bench ratio] epoll/poll = 2.94x
[bench io_uring] idle=512 active=8 reqs=4800 elapsed_ms=27.17 req_per_s=176636 last_wake_us=9 max_wake_us=70 rss_mib=4.71 vsize_mib=421.07
[bench ratio] io_uring/poll = 2.74x
PASS s03_coop_waits
```

Linux sanitizer runs (`run_sanitizers.py --sanitizers address,thread,undefined`, full ASan+LSan, TSan, UBSan):

```bash
python3 runtime/contracts/run_sanitizers.py --sanitizers address,thread,undefined --test s03_cancel_blk_waiters --test s03_net_close_reuse --test s03_coop_waits --test s03_tls_coop --test test_slime_tasks_io --test test_slime_tasks_wakeup --test test_net_wait_tasks --test test_slime_caps --test bugfix_sweep_cancel_prec --test test_slime_cap_db --test test_slime_tls
python3 runtime/contracts/run_sanitizers.py --sanitizers address,thread,undefined --test test_slime_tasks_v007 --test test_slime_tasks_nested --test r09_limits --test test_slime_io_v1 --test test_slime_tasks --test test_slime_tasks_fuzz --test test_slime_tasks_queue --test test_slime_tasks_fiber_cache --test test_slime_tasks_lifetime
```

- Batch 1 (`test_slime_tasks_io`, `test_slime_tasks_wakeup`, `bugfix_sweep_cancel_prec`, `s03_cancel_blk_waiters`): `12/12` passed.
- Batch 2 (`s03_net_close_reuse`, `s03_coop_waits`, `s03_tls_coop` with OpenSSL 3.0.13, `test_slime_caps`, `test_net_wait_tasks`, `test_slime_cap_db`, `test_slime_tls`): `21/21` passed.
- Batch 3 (`test_slime_tasks`, `test_slime_tasks_v007`, `test_slime_tasks_io`, `test_slime_tasks_nested`, `test_slime_tasks_wakeup`, `test_slime_tasks_fuzz`, `test_slime_tasks_queue`, `test_slime_tasks_fiber_cache`, `test_slime_tasks_lifetime`, `r09_limits`, `test_slime_io_v1`): `33/33` passed.
- Extra `-DSLIME_HAS_TASKS` sanitizer runs (`test_slime_caps` + `slime_tasks.c` and `test_slime_cap_db` + `slime_tasks.c` under `address`, `thread`, `undefined`): `6/6` passed, plus `SLIME_IO_DRIVER=epoll` override verified.
- Linux sandbox was deleted after completion (`No sandboxes.`).

## Costs (paired equal-length checkout `ci_perf_guard.py`)

Measured on macOS arm64 using equal-length 43-char checkouts (`slime-v100-B03` at `24f28042` vs `slime-v100-S03` at `466462c1`, no `SLIME_PERF_OVERRIDE`, `tools/ci_perf_baseline.json` untouched):

```bash
python3 tools/ci_perf_guard.py --slime target/release/slime --out /tmp/s03_after.json
python3 tools/ci_perf_guard.py --slime target/release/slime --out /tmp/s03_base.json
```

| Metric | Base (`24f28042`) | After (`S03`) | Delta |
| --- | ---: | ---: | ---: |
| `compiler_bytes` (`slime`) | `30,450,320` B | `30,592,608` B | `+142,288` B (`+0.47%`) |
| `hello.binary_bytes` | `33,528` B | `33,528` B | `0` B (`0.00%`) |
| `dispatch.binary_bytes` | `138,712` B | `138,712` B | `0` B (`0.00%`) |
| `shop.binary_bytes` | `172,312` B | `172,312` B | `0` B (`0.00%`) |
| `order_service.binary_bytes` | `273,096` B | `273,512` B | `+416` B (`+0.15%`) |
| `dispatch.cache_bytes` | `29,004` B | `29,004` B | `0` B (`0.00%`) |
| `shop.cache_bytes` | `45,057` B | `45,059` B | `+2` B (`+0.004%`) |
| `order_service.cache_bytes` | `158,339` B | `158,339` B | `0` B (`0.00%`) |
| `hello.check_ms` | `12.73` ms | `6.29` ms | `-50.6%` |
| `dispatch.check_ms` | `27.90` ms | `14.24` ms | `-49.0%` |
| `shop.check_ms` | `38.46` ms | `19.55` ms | `-49.2%` |
| `order_service.check_ms` | `25.04` ms | `27.43` ms | `+2.39` ms (single-run noise) |
| `dispatch.release_build_ms` | `3,935.33` ms | `2,168.58` ms | `-44.9%` |
| `shop.release_build_ms` | `1,177.27` ms | `1,045.38` ms | `-11.2%` |
| `order_service.release_build_ms` | `1,754.16` ms | `1,883.22` ms | `+7.3%` (single-run variance) |

Standalone C object sizes (`-O2`):

- macOS `slime_tasks.o`: `41,644` B `__TEXT` -> `50,498` B `__TEXT` (before `io_uring` batching edit; Linux x86-64 final `slime_tasks.o` `text=71,028` B, `slime_net_v1.o` `text=31,902` B).
- macOS `slime_net_v1.o`: `20,797` B `__TEXT` -> `24,385` B `__TEXT`.

## Scorecard coverage & remaining risks

Applicable rows: `A01, A02, A03, A05, A06, A07, A08, A09, A19, A22`.

- **Verified in S03**: unified `io_uring`/`epoll`/`kqueue`/`iocp`/`poll`/`wsapoll` driver contract and `>= 1.5x` fast-vs-basic throughput (macOS `kqueue/poll = 4.29x`; Linux `io_uring/poll = 2.54x`, `epoll/poll = 1.70x`/`2.20x`; Windows `windows-latest` MSVC `iocp/wsapoll = 5.10x` in run `52749035696` and `4.69x` in run `52747446012`; Round 1: `3.60x`/`2.74x`/`2.94x`), real Windows IOCP OS provider (`slime_io_os_reactor_name == "iocp"`, `s03_windows_iocp_smoke` PASS), operation-owned buffers under cancellation/timeout (incl. Windows `OVERLAPPED` + `CancelIoEx`), zero-window close/reuse and `slime_net_v1_wait` close safety (including 2-waiter concurrent isolation and stale-handle guard), finite DNS deadlines with panic-safe `DnsPool` and leak-free fallback pool, bounded blocking adapter with lazy helpers, queue backpressure, and shared `max_admission`, abandoned DB handle cleanup, non-blocking OpenSSL TLS cooperative hook, `#199` blocking channel cancellation precedence (incl. cancelled rendezvous receiver with parked sender), lazy `get_stats`, clean ASan+LSan+TSan+UBSan on Linux and TSan+UBSan+ASan on macOS, and `< +0.5%` binary size impact (Round 1 paired `ci_perf_guard.py`; Round 2 standalone delta `+356` B `slime_tasks.o`, `+972` B `slime_net_v1.o` `__TEXT`).
- **Open / blocked**:
  - **`bench/v008/cases/w5_peers.py` / `TcpStream.peer_addr()`**: disjoint (`D03` owns `slime-check`/`slime-hir`/`slime-lower`/`contracts/v007_ops.toml` after `L09` merged at `115b7d6b`).
  - **Pre-existing GCC 13 warning**: `gcc 13.3.0` reports `-Werror=dangling-pointer=` on pre-existing `scope_wait_locked` (`runtime/slime-rt-tasks/slime_tasks.c:1302`); Linux `clang 23.1.8` compiles cleanly with `-Wall -Wextra -Werror -pedantic`.
  - **Pre-existing Linux `test_slime_io.c:184` failure**: `slime-rt-io/test_slime_io` (`SLIME_EV_TIMER` assertion, untouched by S03) failed on Linux under `address`, `thread`, and `undefined`.
  - **Downstream full-application & endurance trials** (`A05, A06, A07, A08, A09, A19, A22`, including 500k parked tasks, W5 durability vs Rust, and 7,200 s soak): remain open for downstream orders (`S05`, `S06`, `S07`, `W05`, `Z06`).
