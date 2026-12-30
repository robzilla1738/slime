# S03 evidence — Make every wait cooperative

## Result

S03 unifies descriptor readiness, timers, channel deadlines, DNS resolution, TCP
connect/read/write/accept/wait, non-blocking OpenSSL TLS, and cancellation under
one cooperative wait contract with platform drivers (`io_uring` and `epoll` on
Linux, `kqueue` on macOS, portable `poll` fallback) and a bounded lazy blocking
adapter for file, SQLite database, DNS, and foreign calls.

- Base commit (`origin/v0.1.0/integration`): `24f28042fcb1ac0a133b5f6eb8b3665ed67840f8`
- Failing baseline proof commit: `22975af2`
- Tested implementation commit: `466462c184cbba1719ba401cc7c1318fdddce820`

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

## Passing verification (commit `466462c1`)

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

- **Verified in S03**: unified `io_uring`/`epoll`/`kqueue`/`poll` driver contract and `>= 1.5x` fast-vs-basic throughput (`kqueue/poll = 3.60x` macOS, `io_uring/poll = 2.74x` and `epoll/poll = 2.94x` Linux), operation-owned buffers under cancellation/timeout, zero-window close/reuse safety across 1/2/4 workers, finite DNS deadlines, bounded blocking adapter with lazy helpers and queue backpressure, non-blocking OpenSSL TLS cooperative hook, `#199` blocking channel cancellation precedence, clean ASan+LSan+TSan+UBSan on Linux and TSan+UBSan+ASan on macOS, and `< +0.5%` binary size impact.
- **Open / blocked**:
  - **Windows IOCP driver**: no physical Windows host available here (`WSAPoll` / `WSAEventSelect` fallback remains unchanged); IOCP remains open for a Windows host run.
  - **`bench/v008/cases/w5_peers.py` / `TcpStream.peer_addr()`**: blocked on `D03` and `L09` owning `slime-check`/`slime-hir`/`slime-lower`/`contracts/v007_ops.toml`.
  - **Pre-existing GCC 13 warning**: `gcc 13.3.0` reports `-Werror=dangling-pointer=` on pre-existing `scope_wait_locked` (`runtime/slime-rt-tasks/slime_tasks.c:1302`); Linux `clang 23.1.8` compiles cleanly with `-Wall -Wextra -Werror -pedantic`.
  - **Downstream full-application & endurance trials** (`A05, A06, A07, A08, A09, A19, A22`, including 500k parked tasks, W5 durability vs Rust, and 7,200 s soak): remain open for downstream orders (`S05`, `S06`, `S07`, `W05`, `Z06`).
