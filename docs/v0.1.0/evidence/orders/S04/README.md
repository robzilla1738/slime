# S04 Evidence — Scale scopes without a memory cliff

- **Work order:** S04 (`docs/v0.1.0/work/S04.md`)
- **Branch:** `v0.1.0/work/S04-scale-scopes-without-a-memory-cliff`
- **Base commit:** `f2bd76e62da44937e9343fd0334c57ce01971d71`
- **Merged integration commit:** `ecfcb32ea2305ab10cbc39ad30544849b02d336e` (`opt-stdlib-dedup`, `P04`, `G03`, `C01`, `G06`)
- **Proof-first commit:** `a01c2669`
- **Implementation commit:** `649ae3ef` (merged with `ecfcb32e` and ratchet update `43,958 -> 45,078` in final PR tip commit; see PR head for exact submitted SHA)
- **Full-runtime C ratchet:** `43,958 -> 45,078` (`+1,120` non-test lines across `runtime/slime-rt-tasks` and `runtime/slime-rt-io`; core `runtime/slime-rt-c/` untouched at `4,126 / 8,000`)

## Environments

- **Primary (macOS ARM64):** Apple M5 Max, hardware page size `16,384 B`, Homebrew Clang `23.1.8`, `rustc` via Homebrew rustup.
- **Secondary (Linux x86-64):** Ubuntu 24.04 (`7.0.0-44-generic`), 8 vCPU, 15 GiB RAM, `PAGESIZE=4096`, `ulimit -n=524288`, `vm.max_map_count=1048576`, Ubuntu Clang `23.1.8`, `rustc 1.101.0`.

## Deliverables & Root-Cause Changes

1. **Eliminated O(N^2) channel, timer, and wait-graph scaling (C & Rust):**
   - `runtime/slime-rt-tasks/parts/slime_tasks/{05a_channels_queue_wait,05b_channels_ops_close}.inc`: added open-addressed `st_id_map_t` with backward-shift deletion (zero tombstones, zero allocations after waiter registration), doubly-linked waiter slab arenas, shared binary min-heap (`st_wait_heap_*`) for timed senders/receivers, `earliest_deadline_atomic` fast skip, and `blk_timed_count` tracking so untimed blocking waiters are skipped in O(1).
   - `runtime/slime-rt-tasks/parts/slime_tasks/03_scheduler_workgroups.inc`: O(1) `wg_set_wait_locked`/`wg_clear_wait_locked` via `e->wait_idx`, wait-free `shutdown_flag`/`earliest_timer_atomic`/`ready_gen_atomic` checks, and Dekker-fenced `blk_engaged` fast path removing the double `blk_mu` lock/unlock per `run_one_task` (S03 minor).
   - `crates/slime-tasks/src/sync.rs`: replaced O(N^2) `VecDeque` linear scans/rebuilds with slab-backed O(1) `WaitQueue<T>` + `HashMap<TaskId, usize>` and `BinaryHeap<Reverse<(u64, TaskId)>>` deadline heaps (`expire_waiters` is O(K log N)).
   - `crates/slime-tasks/src/{frame,scheduler,lib}.rs`: added `TaskPriority` (`High`, `Normal`, `Low`) with 3-lane FIFO queues and `FAIR_PRIORITY_BURST = 16` anti-starvation, `ScheduleMode::Seeded { seed }`, `HashMap` task shards, `TaskScope::spawn_with_priority`, and lock-free atomic counters.
2. **Demand-backed guarded stacks, bounded per-worker fiber cache, and exhaustion traces:**
   - `runtime/slime-rt-tasks/parts/slime_tasks/{02_fibers,04_pool_scope_api}.inc`: added `slime_task_pool_set_stack_size` (default `256 KiB` preserved for `test_slime_tasks_fiber_cache.c`, min `max(64 KiB, 4*page)`), `slime_task_pool_configure_fiber_cache` (default cap `1` per worker preserved), per-fiber `stack_bytes` tracking on Windows to avoid underflow on resize, `mincore()` resident byte reporting (`st_fiber_resident_bytes`), `e->frame.trap_msg = "task stack exhausted"` on allocation failure, and async-signal-safe POSIX `SIGSEGV`/`SIGBUS` guard-page overflow reporting with `sigaltstack` printing `slime task stack overflow: task=<id> call_site=<site> stack_bytes=<sz> guard_bytes=<gz>` (exiting `134`; chains previous `sigaction`).
3. **Exposed scheduler & memory counters:**
   - C (`slime_tasks.h`, `07_timers_io_poll.inc`): appended `ready_count`, `running_count`, `runnable_count`, `live_tasks`, `reserved_bytes`, `committed_bytes`, `fiber_cache_count`, `fiber_cache_cap`, `stack_bytes` to `slime_task_pool_stats_t`.
   - Rust (`scheduler.rs`): added `PoolStats` and `TaskPool::stats()` exposing `ready`, `parked`, `runnable`, `live`, `frame_bytes_live`, `total_switches`.
   - Also capped `slime_par_for_reduce` worker count at `64u` (`07_timers_io_poll.inc`, G03 review note).
4. **Removed fixed stream ceilings & added signal wake hook:**
   - `runtime/slime-rt-io/parts/slime_net_v1/{02_grant_rules_hooks,03_lifecycle_limits,04_listen_accept_connect,05_stream_io,06_wait_reactor}.inc`, `slime_io_v1.h`, `slime_cap_net.c`: replaced fixed flat arrays with chunked exponential `net_slot_table_t` (`NET_MAX_CHUNKS=24`, stable slot addresses on growth), added `slime_net_v1_create_with_grant_dynamic` and `slime_net_v1_stream_capacity`, preserved fixed cap enforcement on `create_loopback`/`create_with_grant`, switched `slime_cap_net.c` from hardcoded `4096u` to dynamic growth starting at `256u` (optional `SLIME_NET_MAX_CONNS`), and added `slime_net_v1_set_signal_wake_hook` checked on `EINTR` in `wait_fd_closing`, `kevent`, `epoll_wait`, and `poll` returning `SLIME_WAIT_TIME_UP` (requested by D08).
5. **Runtime contracts & code-size discipline:**
   - Registered all 5 new C APIs in `runtime/slime_runtime_contracts.h`.
   - Eliminated duplicate `parse_grant_entry` paths, unified `sw_heap_*`/`rw_heap_*` via `offsetof` helpers, unified `blk_timed_count` handling inside `blk_push_tail`/`blk_pop_head`/`blk_unlink`, and marked cold/shared helpers `noinline` (`-7,312 B` in `slime_tasks.o`, `-1,595 B` in `slime_net_v1.o`), bringing `order_service.binary_bytes` from `+3.76%` down to `+1.925%` (`<= 2.0%`).

## Proof-First Before vs After (`a01c2669` vs S04)

| Test | Baseline (`f2bd76e6`) | Post-fix |
| --- | --- | --- |
| C `control_bounded_scope_flat` | PASS | PASS |
| C `control_single_worker_switch_under_100ns` | PASS | PASS |
| C `proof_single_channel_linear_scaling` | FAIL (`t5k=6.96ms t20k=115.75ms ratio=16.63x`) | PASS |
| C `proof_timed_waiters_linear_scaling` | FAIL (`t5k=6.73ms t20k=103.43ms ratio=15.37x`) | PASS |
| C `proof_guard_page_source_trace` | FAIL (`status=0xa stderr=''`) | PASS |
| C `proof_stack_exhaustion_trap_msg` | FAIL (`status=1 trap_id=1 trap_msg='trap'`) | PASS |
| Rust `control_10k_parked_roundtrip` | PASS (`19.36 ms`) | PASS (`4.48 ms` Linux / `4.24 ms` macOS) |
| Rust `proof_single_chan_linear_scaling` | FAIL (`t5k=5.56ms t20k=67.28ms ratio=12.11x`) | PASS (`t5k=2.36ms t20k=7.06ms ratio=2.99x` Linux; `2.43x` macOS) |
| Rust `proof_timed_chan_linear_scaling` | FAIL (`t5k=9.85ms t20k=134.07ms ratio=13.61x`) | PASS (`t5k=3.63ms t20k=11.81ms ratio=3.25x` Linux; `2.90x` macOS) |

## Concurrency Scorecard (`bench/v010/s04_concurrency_scorecard.c`)

### C Synthetic Tasks, Timers, Chain, Storms, Bursts

| Metric | macOS ARM64 (`16 KiB` page) | Linux x86-64 (`4 KiB` page) |
| --- | --- | --- |
| Raw fiber switch (`per_switch` / `roundtrip`) | `5.85 ns` / `11.69 ns` | `2.80 ns` / `5.60 ns` |
| Stackless yield (`threads=0` / `threads=1`) | `15.61 ns` / `15.08 ns` | `25.45 ns` / `22.84 ns` |
| `mw_4w_2.5M_steps` | `915.10 ms` (`366.04 ns/step`) | `679.25 ms` (`271.70 ns/step`) |
| `100,000` parked (`park` / `drain` / `approx` / `max_rss`) | `16.05 ms` / `19.01 ms` / `21.60 MiB` (`226.5 B/t`) / `40.52 MiB` | `31.06 ms` / `22.18 ms` / `21.60 MiB` (`226.5 B/t`) / `36.16 MiB` |
| `500,000` parked (`park` / `drain` / `approx` / `max_rss`) | `98.14 ms` / `177.35 ms` / `107.00 MiB` (`224.4 B/t`) / `174.48 MiB` | `210.19 ms` / `214.46 ms` / `107.00 MiB` (`224.4 B/t`) / `167.16 MiB` |
| `1,000,000` parked (`park` / `drain` / `approx` / `max_rss`) | `223.26 ms` / `356.49 ms` / `213.99 MiB` (`224.4 B/t`) / `340.59 MiB` | `482.43 ms` / `366.17 ms` / `213.99 MiB` (`224.4 B/t`) / `333.28 MiB` |
| `100,000` timers (`park` / `drain` / `approx`) | `21.59 ms` / `36.52 ms` / `21.60 MiB` | `32.51 ms` / `47.57 ms` / `21.60 MiB` |
| `500,000` timers (`park` / `drain` / `approx`) | `121.86 ms` / `284.88 ms` / `107.00 MiB` | `215.65 ms` / `355.96 ms` / `107.00 MiB` |
| `1,000,000` timers (`park` / `drain` / `approx` / `max_rss`) | `246.26 ms` / `638.30 ms` / `213.99 MiB` / `460.36 MiB` | `534.56 ms` / `835.74 ms` / `213.99 MiB` / `341.28 MiB` |
| `1,000,000` task chain | `41.12 ms` (`41.12 ns/link`, idle `256 B`) | `85.51 ms` (`85.51 ns/link`, idle `256 B`) |
| `100,000` wake storm (`workers=1` / `workers=4`) | `30.22 ms` / `93.83 ms` (idle `256 B`) | `60.30 ms` / `139.64 ms` (idle `256 B`) |
| `5 x 100,000` repeated bursts plateau | `256 B` (PASS) | `256 B` (PASS) |

Note: The Linux `1M` full scorecard rows above are from the `blk_*` `ST_NOINLINE` run immediately prior to marking `st_fiber_free` `noinline` (`-346 B`); the final `st_fiber_free` `noinline` binary was re-verified on Linux via `s04_proof_first`, `s04_scale_suite`, `test_slime_tasks_queue`, `s03_cancel_blk_waiters`, ASan+LSan+UBSan, TSan, and `ci_perf_guard.py`.

### Stackful OS Fibers (Measured Separately)

- **Linux x86-64 cold standalone `100,000` fibers (`4,096 B` pages, `256 KiB` virtual stack):** `rss_before=1.97 MiB`, `rss_after=436.52 MiB`, **`rss_delta=434.55 MiB` (`4,556.6 B/fiber`, `<= 8 KiB` PASS)**, `reserved=25,410.70 MiB`, `mincore committed=410.70 MiB` (`4,306.5 B/fiber`). After join: `rss=44.96 MiB`, `reserved=260.2 KiB`, `committed=4.2 KiB`, `approx=256 B`.
- **macOS ARM64 `4,096` fibers (`16,384 B` hardware page floor, `256 KiB` virtual stack):** `reserved=1,088.81 MiB`, `committed=64.81 MiB`, `rss_delta=65.78 MiB` (`16,840.0 B/fiber`, bounded by the 16 KiB OS page floor), `idle_reserved=272.2 KiB`.

### Rust Synthetic Tasks (`crates/slime-tasks`)

- `100,000` parked tasks: `9.16 MiB` (`96.0 B/task`).
- `500,000` parked tasks: `45.78 MiB` (`96.0 B/task`).
- `1,000,000` parked tasks (Cand #6 `6788a5b2`, Linux x86-64 release, `one_million_parked_tasks_under_1gb`):
  - Isolated process: `approx=91.55 MiB` (`96.0 B/task`), `committed=91.55 MiB`, `rss_delta=405.79 MiB` (`425.5 B/task`), `hwm=406.90 MiB`, `park=1288.9ms`, `drain=1237.1ms` (`live == parked == ready == running == 0` after join).
  - Full `s04_scale_and_fairness` binary (`8/8`): `approx=91.55 MiB` (`96.0 B/task`), `committed=91.55 MiB`, `rss_delta=661.15 MiB`, `hwm=662.26 MiB`, `park=1494.3ms`, `drain=1151.9ms`.
- `t12_tcp_echo_bench` (Linux x86-64 release, 4 threads, 32 clients, 256 B): `slime_tasks=387,285 req/s` vs `baseline_rust=383,842 req/s` (`ratio=1.009x`; macOS `0.993x`).
- Priority lanes + `FAIR_PRIORITY_BURST = 16` anti-starvation, `ScheduleMode::Seeded` determinism, and `PoolStats` lifecycle verified (`s04_scale_and_fairness` 7/7 after Round 2 regressions; 8/8 on Linux x86-64 with `one_million_parked_tasks_under_1gb` in Closure PR-1 below).

## Actual TCP Sockets (Measured Separately from Synthetic Tasks)

### Dynamic Stream Ceiling & Signal Wake Hook (`s04_stream_scaling`)

- Fixed cap preserved: `create_loopback(4)` rejects 5th connect with `SLIME_IO_ERR_LIMIT_EXCEEDED`.
- Dynamic cap growth past old `4,096` ceiling: `opened=4400 capacity=8192` on both macOS ARM64 and Linux x86-64 (normal, ASan+LSan+UBSan, TSan).
- Dynamic `hard_cap=20` enforced cleanly (`capacity=20`, 21st rejected with `SLIME_IO_ERR_LIMIT_EXCEEDED`).
- `slime_net_v1_set_signal_wake_hook` verified with real `SIGUSR1` interrupting `slime_net_v1_wait`: Linux `ret0_ms=80 ret1_ms=20`, macOS `ret0_ms=81 ret1_ms=30` (returns `SLIME_WAIT_TIME_UP` immediately when hook returns non-zero instead of waiting out the `5,000 ms` deadline).

### `bench/v010/parked_readers.py` (Linux x86-64, Release, Loopback)

| Readers | Build | `park_ms` | `probe_ms` | `drain_ms` | `parked_rss_kib` | `drained_rss_kib` | `client_close_ms` | Verified |
| ---: | :--- | ---: | ---: | ---: | ---: | ---: | ---: | --- |
| 256 | `f2bd76e6` base | `49.418` | `0.418` | `5.649` | `4,264` | `3,276` | `3.416` | `259/259` ok |
| 256 | S04 candidate | `28.366` | `0.563` | `5.833` | `3,720` | `2,752` | `2.959` | `259/259` ok |
| 4,095 | `f2bd76e6` base | `187.169` | `0.568` | `82.980` | `21,488` | `5,140` | `49.927` | `4,098/4,098` ok |
| 4,095 | S04 candidate | `190.906` | `0.447` | `84.219` | `21,380` | `5,036` | `31.354` | `4,098/4,098` ok |

## Paired Equal-Length `tools/ci_perf_guard.py` (Linux x86-64, `/tmp/slime_base` vs `/tmp/slime_cand`, No `SLIME_PERF_OVERRIDE`)

| Metric | Baseline (`f2bd76e6`) | S04 Candidate | Delta |
| --- | ---: | ---: | ---: |
| `compiler_bytes` | `42,176,096 B` | `42,203,792 B` | `+27,696 B` (`+0.066%`) |
| `hello.binary_bytes` | `4,816 B` | `4,816 B` | `+0 B` (`0.000%`) |
| `dispatch.binary_bytes` | `117,904 B` | `119,440 B` | `+1,536 B` (`+1.303%`) |
| `shop.binary_bytes` | `154,880 B` | `156,400 B` | `+1,520 B` (`+0.981%`) |
| `order_service.binary_bytes` | `311,272 B` | `317,264 B` | `+5,992 B` (`+1.925%`) |
| `cache_bytes` (all 4 targets) | `0 / 35,737 / 54,848 / 190,097` | `0 / 35,737 / 54,848 / 190,097` | `+0 B` (`0.000%`) |

All binary sizes, compiler size, and cache sizes are strictly within `<= +2.0%` (`hello`, `shop`, `compiler`, and all caches are `<= +1.0%`). Single-shot `ci_perf_guard.py` timings varied under shared-host jitter (`task-564` had all 4 `release_build_ms` and `dispatch`/`shop`/`order_service` `check_ms` faster than baseline; 7-round interleaved medians on `shop` `25.14 -> 21.53 ms` `-14.36%` and `order_service` `45.57 -> 41.02 ms` `-9.97%`).

## Sanitizers & Test Summary

- **Linux x86-64 ASan+LSan+UBSan (`detect_leaks=1:halt_on_error=1`):** PASS on `s04_scale_suite`, `s03_cancel_blk_waiters`, `s03_review_tasks_adversarial` (`io_uring`/`epoll`/`poll`), `test_slime_tasks_{queue,fiber_cache,lifetime,nested,v007,wakeup,io}`, `s04_stream_scaling`, `s03_coop_waits` (`io_uring`/`epoll`/`poll`), `test_net_wait_tasks`, and `s04_concurrency_scorecard --max-tasks 100000 --fibers 256` (zero leaks, zero UB).
- **Linux x86-64 TSan (`halt_on_error=1:second_deadlock_stack=1`):** PASS on `s04_scale_suite`, `s03_cancel_blk_waiters`, `s03_review_tasks_adversarial` (`io_uring`/`epoll`/`poll`), `test_slime_tasks_{fiber_cache,lifetime,wakeup,io}`, `s04_stream_scaling`, `s03_coop_waits` (`io_uring`/`epoll`/`poll`), `test_net_wait_tasks`, and `s04_concurrency_scorecard --max-tasks 100000 --fibers 256` (zero races).
- **Linux x86-64 O2:** `s04_proof_first` 6/6, `s04_scale_suite` 4/4, `s04_stream_scaling` 3/3, all existing task/net tests (incl. `test_slime_tasks_fuzz` 50,000 trials), and `cargo test --locked -p slime-tasks --release` PASS.
- **macOS ARM64:** `s04_proof_first` 6/6, `s04_scale_suite` 4/4, `s04_stream_scaling` 3/3, `test_slime_tasks_*`, `r09_limits`, `bugfix_sweep_cancel_prec`, `s03_cancel_blk_waiters`, `s03_review_tasks_adversarial`, `test_slime_tasks_fuzz` 50,000 trials, `test_slime_io`, `test_slime_io_v1`, `test_slime_caps`, `test_net_wait_tasks`, `s03_net_close_reuse`, `s03_review_net_adversarial`, `s03_review_wait_close_hang`, `slime-mir::c01_trusted_inventory`, `slime-cli::c01_trusted_fence`, `cargo test --locked -p slime-tasks --release`, `amalgamate.py --check`, `check_contracts.py --trusted-only`, `cargo clippy --locked --workspace --all-targets -- -D warnings`, `check_docs_codeblocks.sh`, `swarm.py verify --against origin/v0.1.0/integration`, `git diff --check`.

## Reproduction Commands

```sh
python3 runtime/tools/amalgamate.py --check
python3 runtime/contracts/check_contracts.py --trusted-only
clang -std=c11 -O2 -Wall -Wextra -Werror -pthread -Iruntime/slime-rt-tasks runtime/slime-rt-tasks/tests/s04_proof_first.c -lm -o /tmp/s04_pf && /tmp/s04_pf
clang -std=c11 -O2 -Wall -Wextra -Werror -pthread -Iruntime/slime-rt-tasks runtime/slime-rt-tasks/tests/s04_scale_suite.c runtime/slime-rt-tasks/slime_tasks.c -lm -o /tmp/s04_sc && /tmp/s04_sc
clang -std=c11 -O2 -Wall -Wextra -Werror -pthread -Iruntime/slime-rt-io runtime/slime-rt-io/tests/s04_stream_scaling.c runtime/slime-rt-io/slime_net_v1.c -o /tmp/s04_net && /tmp/s04_net
clang -std=c11 -O2 -pthread -Iruntime/slime-rt-tasks bench/v010/s04_concurrency_scorecard.c -lm -o /tmp/s04_scorecard && /tmp/s04_scorecard --max-tasks 1000000 --fibers 4096
cargo test --locked -p slime-tasks --release
cargo clippy --locked --workspace --all-targets -- -D warnings
bash tools/check_docs_codeblocks.sh
python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
git diff --check
```

## Applicable Scorecard Rows & Honest Disclosures

- **A06 (High fan-out):** Met on Linux x86-64 (`100,000` real native fibers at `4,556.6 B/fiber` cold RSS delta / `4,306.5 B/fiber` `mincore`, `<= 8 KiB`; `500,000` synthetic parked tasks in `107.00 MiB` C / `45.78 MiB` Rust; `256` and `4,095` real TCP readers verified with prompt probes and clean join). On macOS ARM64, the `16 KiB` hardware page floor bounds any demand-backed OS stackful fiber to `>= 16 KiB` RSS (`16,840 B/fiber`). The raised bar (`100,000` live sockets) is not run on multi-host hardware; `s04_stream_scaling` proved `4,400` live loopback stream slots past the old `4,096` cap.
- **A31 (Tasks at rest):** Met on both C and Rust task runtimes (`1,000,000` waiting tasks in `213.99 MiB` approx / `333–341 MiB` max RSS C; `91.55 MiB` approx / `96.0 B/task` / `661.21 MiB` Linux RSS delta / `662.32 MiB` HWM Rust in Closure PR-1; raw switch `2.80 ns` Linux / `5.85 ns` macOS, `< 100 ns`; `1,000,000` timers, `1,000,000` chain, and `100,000` wake storms verified in non-sanitizer `-O2` C runs; ASan+LSan+UBSan and TSan ran `s04_concurrency_scorecard --max-tasks 100000 --fibers 256` [`100k` tasks, not `1M`], seeded deterministic mode, and priority lanes with anti-starvation).
- **Open / outside S04 claimed files:**
  - Freestanding `wasm32` (`--target web`) heap-frame coroutine lowering has **landed** in PR #268 R2 (`e3097115`, lifting `NO_WASM_PARKED_WAIT` / `E0426` on `ChanRecvWait`, `ChanSendWait`, and `TaskScopeSetDeadline`; `s04_wasm_heap_frames` **`7/7`**, `1M` parked in `151.98 MiB` / `151.98 B/task` / `522 ms`), with conformance and `QL` checks updated in PR #290 (`ebec74c3`: `library.op.408`/`409` `wasm` -> `works`) and PR #298 (`051c9f98`: `web_parked.wasm` `64/64` probes, `pass/delayed`, `trap/cancel`). The `crates/slime-wasm` browser VM also provides cooperative task parking, virtual deadlines, contended `Lock.with`, channel backpressure/close wake, and explicit `seed` scheduling parity with `slime-vm`. **Still open:** shared `slime-lower` heap-frame state-machine lowering for native LLVM and Cranelift JIT (both still run suspending functions on `slime-rt-tasks` / `slime-tasks`, though already `< 1 GiB` / `< 1,070 B/task` at `1M` parked tasks).
  - Pre-existing `s03_coop_waits` close/reuse race reproduced on untouched `f2bd76e6` baseline (`1/30` fails; `0/30` fails on S04; one intermittent macOS `nw=1` hit seen during testing).
  - Pre-existing Linux `runtime/slime-rt-io/test_slime_io.c:184` timer assertion reproduced identically on untouched `f2bd76e6` baseline.
  - Windows MSVC build/test execution was not run in this session (Windows `st_fiber_t::stack_bytes` resize accounting fix is in source).
  - Rows `A01, A02, A03, A05, A07, A08, A09, A19, A22` are cross-order / downstream endurance campaigns (full W5, 7,200 s soak, ownership/conformance corpora, Blood peer comparisons) owned by their respective work orders.

## Round 2 Fixes (Addressing All 6 Returned Defects + Advisory)

1. **Lost timer wakeup in C runtime (`01_platform_threads_types.inc`, `04_pool_scope_api.inc`, `05a_channels_queue_wait.inc`):**
   - Added `_Atomic size_t timer_scan_active` to `slime_task_pool_t`, updated `chan_set_earliest_locked` and `fire_expired_timers` to use `memory_order_seq_cst`, incremented `timer_scan_active` across the scan (decremented only after storing `earliest_timer_atomic`), and changed `chan_note_deadline_locked` to read `timer_scan_active` strictly **before** `earliest_timer_atomic` (eliminating a torn pre-scan/post-scan pair caught by a 25,000-iteration white-box stress test) and bump `pool->timer_epoch` under `pool->mu` whenever a scan is active or the deadline is earlier.
2. **TSan data races on `e->status` (`01_platform_threads_types.inc`, `03_scheduler_workgroups.inc`, `04_pool_scope_api.inc`, `07_timers_io_poll.inc`):**
   - Changed `st_task_entry_t::status` to `_Atomic uint32_t` with `memory_order_acquire`/`memory_order_release` across all reads/writes (preserving the lock-free `SLIME_POLL_YIELDED` fast path when `!scope->max_running`).
   - Marked `stage_wake_locked` `ST_NOINLINE`, shrinking `slime_tasks.o` by `1,800 B` vs Round 1.
3. **`slime_task_pool_set_stack_size` zero/overflow (`02_fibers.inc`, `04_pool_scope_api.inc`):**
   - Rejects `stack_bytes == 0` and sizes exceeding `SIZE_MAX - (2*page - 1)` (POSIX) / `SIZE_MAX - 8191` (Windows), returning `false` without altering `fiber_stack_bytes`.
4. **Rust `PoolStats::ready` / `runnable` underflow (`crates/slime-tasks/src/scheduler.rs`):**
   - Moved `ready_count.fetch_add(1, Ordering::Relaxed)` inside the queue mutex in both `push_ready` and `push_yielded` so a thief can never decrement before increment.
5. **Rust priority starvation (`crates/slime-tasks/src/scheduler.rs`):**
   - Extracted shared `WorkerQueues::lane_order` and `note_pop` used by both `pop_fair` and `pop_seeded`, advancing `fair_burst` on both `High` and `Normal` so neither `Normal` nor `Seeded` mode starves `Low`.
6. **Rust `rng_state` contention (`crates/slime-tasks/src/scheduler.rs`):**
   - Added immutable `seeded: bool` on `PoolShared` so `WorkStealing` and `Deterministic` never lock `rng_state`.
7. **Advisory (`06_wait_reactor.inc`):**
   - Checked the return value of `ensure_reactor_slot_arrays_locked` and consolidated reactor error cleanup (`SLIME_IO_ERR_IO` / `SLIME_IO_ERR_STALE_HANDLE`).
8. **Ratchet & regressions:**
   - Updated full-runtime C ratchet in `runtime/contracts/check_contracts.py` and `crates/slime-mir/src/trusted/mod.rs` to exact `47,734` lines (`45,229` post-`G11`/`P07` + `1,382` `M01` `runtime/gpu-tests/` left untouched for `C01-A` + `1,123` `S04`; `slime-rt-c` untouched at `4,126 / 8,000`).
   - Added regressions in `runtime/slime-rt-tasks/tests/s04_scale_suite.c` (`test_set_stack_size_rejects_zero_and_overflow`, `test_concurrent_yield_status_and_stats`, `test_concurrent_timer_registration_no_lost_wakeup`) and `crates/slime-tasks/tests/s04_scale_and_fairness.rs` (`normal_priority_does_not_starve_low`, `seeded_mode_high_priority_does_not_starve_low`, `concurrent_ready_count_never_underflows`).

### Round 2 Verification Commands & Results

```bash
python3 runtime/tools/amalgamate.py --write
python3 runtime/tools/amalgamate.py --check
python3 runtime/contracts/check_contracts.py --trusted-only
cargo test --locked -p slime-tasks --release
cargo test --locked -p slime-mir --test c01_trusted_inventory
cargo clippy --locked --workspace --all-targets -- -D warnings
bash tools/check_docs_codeblocks.sh
python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
git diff --check
```

- **macOS ARM64 (`clang -std=c11 -Wall -Wextra -Werror`):** `s04_proof_first`, `s04_scale_suite` (7/7), `s04_stream_scaling` (`opened=4400 capacity=8192`, `ret0_ms=82 ret1_ms=27..29`), `s03_cancel_blk_waiters`, `test_slime_tasks_{queue,fiber_cache,lifetime}`, `s04_concurrency_scorecard --max-tasks 100000 --fibers 256` (`5.95 ns` raw switch, `226.5 B/task`, `256 B` plateau), white-box timer-race stress (`25,000` iterations, Cases A+B), TSan (zero warnings), ASan+UBSan (zero warnings), `slime-tasks --release` (all suites incl. `s04_scale_and_fairness` 7/7, `500k` parked, `t12_tcp_echo_bench`), `c01_trusted_inventory` (5/5): **ALL PASS**.
- **Linux x86-64 (`boat.dev --from slime-v010-base`, `clang 23.1.8`, sandbox deleted):** `s04_proof_first`, `s04_scale_suite` (7/7), `s04_stream_scaling` (`opened=4400 capacity=8192`, `ret0_ms=80 ret1_ms=20`), `s03_cancel_blk_waiters`, `test_slime_tasks_{queue,fiber_cache,lifetime}`, `s04_concurrency_scorecard --max-tasks 100000 --fibers 256` (`2.54 ns` raw switch, `226.5 B/task`, `256 B` plateau), white-box timer-race stress (`10,000` iterations, Cases A+B), ASan+LSan+UBSan (`detect_leaks=1`, zero leaks/UB/ASan errors), TSan (zero races): **ALL PASS**.
- **Linux x86-64 `.o` text size (`clang -std=c11 -O2 -c`):**
  - `slime_tasks.o`: `71,964 B` (base `f2bd76e6`) -> `77,660 B` (Round 1) -> `75,860 B` (Round 2, `-1,800 B` vs Round 1).
  - `slime_net_v1.o`: `32,718 B` (base `f2bd76e6`) -> `34,406 B` (Round 1) -> `34,686 B` (Round 2, `+280 B` vs Round 1).
  - Combined `tasks + net`: `112,066 B` (Round 1) -> `110,546 B` (Round 2, **`-1,520 B` smaller than Round 1**).
- Note: `05a_channels_queue_wait.inc` ordering fix (`scan_active` read strictly before `earliest_timer_atomic`) was verified via 25,000 macOS + 10,000 Linux white-box iterations; `ci_perf_guard.py` was not re-run in Round 2 because combined `slime_tasks.o + slime_net_v1.o` text shrank by `1,520 B` relative to Round 1 (`order_service` was `+1.925%` in Round 1).

## Closure PR-1 (`v0.1.0/fix/s04-wasm-and-1m` off `dcf92ece`)

- **Scope:** Zero C lines added; zero overlap with `runtime/slime-rt-tasks` (PR #226), `S05` (PR #229), or `build/mod.rs`.
- **Current runtime C line counts on base `dcf92ece`:** `runtime/slime-rt-tasks` = **`9,360`** non-test C lines (post-`C03`/`C04`); `runtime/slime-rt-c` = `4,151 / 8,000`; `FULL_RUNTIME_RATCHET_LINES` = `46,609` (superseding historical `45,078` and `47,734` figures above).
- **Sanitizer wording reconciliation:** Every ASan+LSan+UBSan and TSan run of `s04_concurrency_scorecard` above used `--max-tasks 100000 --fibers 256` (`100k` tasks, not `1M`). The `1,000,000` parked, `1,000,000` timer, and `1,000,000` chain C rows are non-sanitizer `-O2` measurements.
- **Changes:**
  1. `crates/slime-wasm/src/engine.rs`: changed `Request::seed` to `Option<u64>` (`run_forall_in_browser` defaults to `req.seed.unwrap_or(0)`); when `seed` is explicitly supplied to `run_json`, runs via `TaskSchedule::seeded(seed)` (`vm.call_scheduled`) for deterministic seeded task scheduling parity with `slime-vm` and `slime-tasks`, while keeping `NullCapabilities` unchanged (no weakened capability checks).
  2. `crates/slime-wasm/src/lib.rs`: kept `runs_parked_waits_without_e0426` intact and added `covers_wasm_vm_task_parking_backpressure_deadlines_and_seeded_order` covering `controlforever.slime` (`tasks(max: 3u32)`), `Chan.bounded(1)` `send_wait` backpressure + `recv_wait` + `Chan.close()` wake (`RecvWaitResult.Closed`), contended `Lock.with` while holder parks on `Chan.recv_wait`, finite virtual deadline timeouts (`RecvWaitResult.TimedOut` and `SendWaitResult.TimedOut(v)` with zero host sleep), explicit `seed` determinism and distinct-order variation (`seed` in `0..16`), and `run_tests_json` with parked `Chan.rendezvous()` waits.
  3. `crates/slime-tasks/tests/s04_scale_and_fairness.rs`: added `one_million_parked_tasks_under_1gb` (keeping `five_hundred_thousand_parked_tasks_under_1gb` unchanged) with Linux `/proc/self/status` `VmRSS` delta and `VmHWM` reporting alongside `approx_task_bytes()` and `PoolStats::committed_bytes`.
- **Freestanding `wasm32` (`--target web`) safety boundary:** Intentionally **not** changed in PR-1. `NO_WASM_PARKED_WAIT` (`E0426`) in `crates/slime-mir/src/ops/table.rs:382-390` remains enforced by `v01_backend_check`, `contracts_v007_sync`, `v01_op_table`, `review_v01_check_vs_build_adversarial`, and `s02_loopback_and_cli` because compiled freestanding `wasm32` has neither stackful fibers nor heap-frame state-machine lowering yet.
- **E2B `slime-linux-x64-v2` verification (`ip8h1eozc39u3q6h6mjqa`, `E2B_EXIT=0`, auto-killed; earlier aborted `ihnj7nteiuh024ect9p9o` missing `--manifest-path crates/slime-wasm/Cargo.toml` also auto-killed):**
  - `cargo clippy --manifest-path crates/slime-wasm/Cargo.toml --no-deps --all-targets -- -D warnings`: **0 warnings, 0 errors**.
  - `cargo test --manifest-path crates/slime-wasm/Cargo.toml -- --nocapture`: **15/15 PASS** (`0.06s`).
  - `cargo check --manifest-path crates/slime-wasm/Cargo.toml --target wasm32-unknown-unknown --lib`: **PASS**.
  - `cargo clippy --locked -p slime-tasks --no-deps --all-targets -- -D warnings`: **0 warnings, 0 errors**.
  - `cargo test --locked --release -p slime-tasks --test s04_scale_and_fairness -- --nocapture`: **8/8 PASS** (`2.49s`):
    - `500k parked Rust tasks: approx=45.78 MiB (96.0 B/task) committed=45.78 MiB`
    - `1M parked Rust tasks: park=1134.2ms approx=91.55 MiB (96.0 B/task) committed=91.55 MiB rss_delta=661.21 MiB hwm=662.32 MiB` (drained in `951.0ms`, `live == parked == ready == running == 0` after join). Both `approx_task_bytes()` (`96.0 B/task`) and real OS RSS delta (`~693 B/task`, including `HashMap` shards, waiter slab, `Box<dyn FnMut>` closures, `Arc<Chan<u64>>`, cancel flags, and allocator overhead) sit well under the `1,070 B/task` / `1 GiB` ceiling.
  - `cargo test --locked --release -p slime-tasks`: **118/118 PASS** across `25` non-empty test binaries (`0` failed, `0` ignored, `0` doc-tests).

### PR-2 Scope Note: Growable Heap-Frame Lowering (`slime-lower` / LLVM / Cranelift)

To close the remaining raised-bar gap (same compiled program parking at `< 1,070 B/task` across `vm`, `jit`, `native`, and freestanding `wasm32`) without weakening `E0426` or mixing a multi-backend rewrite into PR-1:

1. **`crates/slime-lower/src/conc/` (`tasks.rs`, `channels.rs`, `env.rs`):** Drive suspension-point discovery from `EFF_SUSPEND` (`crates/slime-mir/src/ops/table.rs`) transitively across call edges. Split suspending functions into pollable state machines (`state_tag: u32` + spilled locals live across suspension points only + linked parent continuation pointer for growable nested call chains) keeping rest frames well under `1,070 B/task`.
2. **`crates/slime-llvm/src/runtime/conc.rs`:** Emit pollable state-machine frames on freestanding `wasm32` (backed by a small cooperative ready/waiter queue inside `slime-rt-web` / generated IR) and optionally on native for zero-fiber-stack `1M`-task mode. Remove `NO_WASM_PARKED_WAIT` (`E0426`) **only** after `ChanRecvWait`, `ChanSendWait`, `Lock.with` across yields, and `TaskScope` trap/cancel unwinding pass full cross-backend parity in Node 24.
3. **`crates/slime-cranelift/src/conc.rs`:** Share the same lowered MIR state-machine poll entry so `vm`, `jit`, `native`, and freestanding `wasm32` execute identical `1M` parked / timer / chain / wake-storm programs.

## Closure PR-2 (`v0.1.0/fix/s04-wasm-heap-frames` off Cand #3 `f5646d35`)

- **Scope:** Zero C lines added (`runtime/slime-rt-c` untouched at `4,151 / 8,000`, `FULL_RUNTIME_RATCHET_LINES` untouched at `46,181`). Removes `NO_WASM_PARKED_WAIT` (`E0426`) from `ChanRecvWait`, `ChanSendWait`, and `TaskScopeSetDeadline` in `crates/slime-mir/src/ops/table.rs` (keeping `TableGetMut` `E0426` checks untouched) after implementing full cooperative heap-frame coroutine lowering on freestanding `wasm32-unknown-unknown` with **zero host imports** (`WebAssembly.instantiate(buf, {})`).
- **Root-Cause Changes:**
  1. `crates/slime-llvm/src/runtime/wasm_sched.rs`: emits **0 bytes** unless a module uses `ChanRecvWait`, `ChanSendWait`, or `TaskScopeSetDeadline`. Implements a single-threaded cooperative scheduler over a deterministic monotonic virtual clock (`@__slime_ws_now_ns`, zero host clock imports): `96 B` `TaskNode` (doubly-linked `scope_next`/`scope_prev` for O(1) early unlink & adjacent `frame`+`TaskNode` free-list coalescing), `48 B` `ScopeNode` (with `dl_list` finite deadline tracking, double-deadline trap `5`, LIFO `on_cancel` unwind, and nested scope cancellation), `80 B` `Chan` header (bounded + rendezvous `cap == 0` FIFO waiter queues, `ChanClose` waking both queues with `-1` + rejected-item copy, real `ChanStat` waiter counts), `48 B` `Lock` header (FIFO ownership handoff + poison propagation), and deadlock trap `5` when `ready_queue` is empty with no finite deadline.
  2. `crates/slime-llvm/src/calls/wasm_coro.rs`: reverse-BFS transitive closure over `ChanRecvWait`, `ChanSendWait`, `LockAcquire`, `LockWith` (including callbacks so trapping callbacks poison/release locks cleanly instead of aborting Wasm), `TaskScopeJoin`, `TaskScopeRun`, and indirect `Func(sig)` candidates. Computes backward liveness + address-taken locals + params -> compact heap frames (`%l{id} = getelementptr i8, ptr %__slime_frame, i32 <off>`) with linked child-frame chains for arbitrary suspending call nesting and thin synchronous wrappers preserving original exports/ABI.
  3. Minimal hooks in `emit.rs`, `ops/{emitter,module,term,traps}.rs`, `calls/{function,intrinsics,mod}.rs`, `runtime/{conc,mod}.rs` (non-wait `wasm32` modules stay byte-identical with zero scheduler or allocator IR).
  4. Updated `crates/slime-mir/src/ops/table.rs` and the 4 former `NO_WASM_PARKED_WAIT` tests (`v01_op_table.rs`, `v01_backend_check.rs`, `s07_deadline_race.rs` executing `double_dl` trap in Node, `contracts_v007_sync.rs` executing `neg_chan_wasm_wait.slime` `--target web` `wait_once() === 0` in Node).
  5. Added `crates/slime-llvm/tests/s04_wasm_heap_frames.rs` (4 tests, zero host imports in Node).
- **Measured Freestanding `wasm32` Results (E2B `slime-linux-x64-v2`, `clang 23.1.8`, `node v22.24.0`, `-O2`):**
  - `100,000` concurrent parked + closed tasks: `rc=0`, **`15,138,816 B` (`151.39 B/task`, `7.07x` under `1,070 B/task`)**, **`17 ms`** (down from `122,429 ms` prior to O(1) `scope_unlink_task` coalescing).
  - `1,000,000` concurrent parked + closed tasks: `rc=0`, **`151,977,984 B` (`151.98 B/task`, `7.04x` under `1,070 B/task`)**, **`522 ms`** (`522 ns/task` spawn+park+close+wake+free).
  - Sandwiched rendezvous (`cap == 0`, 8 recv + 1 sender `1..=16` + 8 recv via nested `inner_recv` suspending call): `16136`.
  - Close + `ChanStat(send_waiters)` + rejected-item writeback: `778`; scope deadline expiry (`50 ns < 100 ns`): `3` (waiter saw `-3`); virtual recv timeout (`50 ns`): `-2`; LIFO `on_cancel`: `321`; contended `LockWith` across parked `ChanRecvWait`: `21`; trapping `LockWith` callback poisons/releases lock and second waiter sees trap `5`; true deadlock traps `5`.
- **E2B `slime-linux-x64-v2` Verification (`i1d7uxhzv4o3ghwk73h82` + `igq8ag5fxbx520f8ardd5`, `E2B_EXIT=0`, auto-killed; earlier runs all auto-killed: `imf6cik4vwdt8seslzjvu`, `ir87tbowtentg8kmwff5c`, `ibqlzblj5hulmk7jcplky`, `i0riam1n36usbxzlrwupr`, `ix6399wj37a03mobvlbo6`, `i3m4extc7n68ltg3moely`, `i3wq4ns76z3xusvl5kzoh`):**
  - `cargo clippy --locked -p slime-mir -p slime-llvm -p slime-lower -p slime-cli --no-deps --all-targets -- -D warnings`: **0 warnings, 0 errors**.
  - `slime-mir::v01_op_table`: **7/7 PASS**.
  - `slime-llvm`: `b02_cgu_soundness` **6/6**, `c04_wasm_containment` **1/1**, `s04_wasm_heap_frames` **4/4**, `t12b_concurrency_llvm` **3/3**, `v01_backend_check` **2/2**.
  - `slime-lower`: `s02_vm_parity` **4/4**, `s07_deadline_race` **6/6**.
  - `slime-cli`: `contracts_v007_sync` **4/4**, `review_v01_check_vs_build_adversarial` **6/6**, `s02_loopback_and_cli` **2/2**, `s02_review_cli_blind` **3/3**.
- **Remaining PR-3 Scope (Honest Disclosure):** Native LLVM and Cranelift JIT still lower suspending functions onto fiber/task runtimes (`slime-rt-tasks` / `slime-tasks`, already `224.4 B/task` C and `96.0 B/task` approx / `425.5 B/task` isolated RSS / `~693 B/task` full-suite RSS Rust at `1M` parked tasks) rather than shared `slime-lower` heap-frame state machines; moving `wasm_coro`-style heap-frame lowering up into `slime-lower` for native/JIT zero-fiber mode remains PR-3.

## Cand #6 / #7 Refresh

The one-million-task test at `6788a5b2` checked the pool's allocation estimate.
[PR #314](https://github.com/robzilla1738/slime/pull/314) added two Linux process measurements at `109df1ab`.
Review found that a missing or invalid `VmHWM` value could pass as zero.
The regression at `82e00221` reproduced the zero-reading error.

At `3de09376`, Linux must report a positive `VmRSS` before and after parking and a
positive `VmHWM` after parking. Missing fields, duplicate readings, invalid numbers,
zero, overflow, unexpected units and trailing tokens fail the test. The estimate,
RSS increase and process high-water mark must each stay strictly below 1 GiB.
The test still requires one million live parked tasks and an empty pool after draining.

### Linux measurements recorded before the review fix

The original E2B runs used `slime-linux-x64-v2`. The isolated run executes only
the one-million-task test. The full suite shares a process with other tests,
so its peak includes allocations from those tests. Each run estimated 91.55 MiB
and committed 91.55 MiB for the pool, or 96.0 B per task.

| Revision | E2B sandbox | Run | RSS increase (MiB) | Peak RSS (MiB) | Park (ms) | Drain (ms) |
| --- | --- | --- | ---: | ---: | ---: | ---: |
| `6788a5b2` | `ix9hpvul09eiplag5yidq` | Isolated | 405.79 | 406.90 | 1288.9 | 1237.1 |
| `6788a5b2` | `ix9hpvul09eiplag5yidq` | Full, 8/8 | 661.15 | 662.26 | 1494.3 | 1151.9 |
| `109df1ab` | `i7fj4vhcoktyt1aicvgob` | Isolated | 405.79 | 406.90 | 1181.1 | 1124.1 |
| `109df1ab` | `i7fj4vhcoktyt1aicvgob` | Full, 8/8 | 406.08 | 661.41 | — | — |

The isolated baseline RSS increase was 425.5 B per task. The full baseline suite
ran in 3.07 s. The second sandbox also passed strict Clippy.

### Candidate 7 verification

On macOS arm64, the parser test passed for both memory fields. The isolated
one-million-task run parked in 2693.9 ms and drained in 2160.8 ms. The complete
suite passed 9/9 in 5.59 s, including the 500,000-task control. The million-task
estimate and commitment were both 91.55 MiB. Strict Clippy passed. Fresh Linux
CI is still required to verify the live process measurements after the fix.

Run the same commands in each checkout to compare the isolated case and full suite.
Only Linux reads `/proc/self/status`.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=3
cargo test --locked -p slime-tasks --test s04_scale_and_fairness one_million_parked_tasks_under_1gb -- --exact --nocapture
cargo test --locked -p slime-tasks --test s04_scale_and_fairness -- --nocapture
cargo clippy --locked -p slime-tasks --all-targets -- -D warnings
```

### Wasm and runtime history

- PR #268 R2 (`e3097115`) added regression coverage for poisoned lock waiters,
  non-plain destinations after suspension, and cancellation with deadlines.
  All seven heap-frame tests passed again on macOS arm64.
- PR #290 (`ebec74c3`) marked `library.op.408` and `library.op.409` as working
  on Wasm for channel receive and send waits.
- PR #294 (`3d766101`) split Wasm coroutine planning and concurrency scopes
  into separate modules.
- PR #298 (`051c9f98`) replaced the stale `E0426` expectation with parked Wasm
  execution. The recorded result was 64 channel probes, 512 observations,
  a result of 13 for `pass/delayed` and an unreachable trap for `trap/cancel`.

The task runtime C sources are unchanged from Candidate 6. The full-runtime
limit at that revision was 46,397 lines. To inspect the history and run
the Wasm suite, use the repository root.

```sh
git diff --exit-code 6788a5b2 -- runtime/slime-rt-tasks
git grep TRUSTED_C_FULL_RUNTIME_RATCHET_LINES 6788a5b2 -- crates/slime-mir/src/trusted/mod.rs
git show --stat e3097115 ebec74c3 3d766101 051c9f98
grep -A 18 -E 'id = "library.op.40[89]"' conformance/table.toml
cargo test --locked -p slime-llvm --test s04_wasm_heap_frames
```

Reproduce the historical channel and semantics probes separately.

```sh
scratch=$(mktemp -d)
cargo build --locked -p slime-cli
python3 -B bench/v008/conformance/channels.py --slime target/debug/slime --out "$scratch/channels"
python3 -B bench/v008/conformance/channels_audit.py --slime target/debug/slime --out "$scratch/channels" --self-test
node bench/v008/semantics/run.mjs target/debug/slime "$scratch/semantics"
```

### Remaining S04 work

- Shared heap-frame state-machine lowering in `slime-lower` for native LLVM and Cranelift JIT (Cranelift JIT heap-frame lowering landed in Wave 2A below; native LLVM `native_coro.rs` and Wasm32 `wasm_coro.rs` were already present on `893c32c7`).
- A 100,000-socket run on multiple hosts. `s04_stream_scaling` covers 4,400 loopback slots past the previous 4,096 cap.
- Sanitizer evidence at one million tasks. Earlier `s04_concurrency_scorecard` runs used 100,000 tasks and 256 fibers.

## Wave 2A Addendum — Cranelift JIT stackless heap-frame coroutines (`v0.1.0/feat/w2a-s04-s07-v03-w01`)

- **Scope:** zero `runtime/` edits, zero `unsafe` added (new `crates/slime-cranelift/src/conc/coro.rs` compiles under `#![deny(unsafe_code)]`; `trampoline/mod.rs` adds `call_coro_child` / `call_coro_with_child` reusing `invoke_code_addr`).
- **Root-cause change:**
  - `crates/slime-cranelift/src/conc/coro.rs`: reverse-BFS `CoroPlan` over eligible `TaskSpawn { discard: None }` roots (`param_count <= 1`, direct arg) and transitive callees reaching `ChanRecvWait` / `ChanSendWait` (falling back cleanly to OS `TaskFiber` for `ChanSelectWait`, `NetWait`, `LockAcquire`/`LockWith`, `TaskScopeJoin`/`TaskScopeRun`, `ParForReduce`, `CapabilityCall`, indirect calls, `extern_c`, `--jit-verify`, and hot-swapped epochs).
  - Compact aligned `CoroFrame` (`AlignedBuf`) stores params, address-taken locals, and backward-liveness-spilled locals across suspension points; nested calls chain via `Option<Box<CoroFrame>>`; `CoroFrame::drop` cancels pending `Chan` waiters and decrements `coro_live_frame_bytes`.
  - Recycles clean `JitHostState`s into `JitSyncState::idle_hosts` (capped at `64`) on `CORO_PENDING` so parked tasks retain only compact heap frames.
  - Minimal hooks in `imports.rs`, `runtime.rs`, `conc.rs`, `conc/channels.rs`, `conc/scope.rs`, `lower.rs`, `patterns/places.rs`, `calls/terminator.rs`, `session/{mod,calls}.rs`, and `trampoline/mod.rs`.
  - Exposed inspection getters on `LiveSession`: `coro_spawned_count()`, `fiber_spawned_count()`, `coro_live_frame_bytes()`.
- **Verification (macOS `arm64`, `rustc 1.100.1`, LLVM `23.1.8`):**
  ```sh
  cargo clippy --locked --offline --no-deps -p slime-cranelift --lib --tests -- -D warnings
  cargo test --locked --offline -p slime-cranelift --test s04_jit_heap_frames --test t12b_concurrency_jit --test v03_cranelift_simd
  cargo test --locked --offline -p slime-cranelift --lib conc::tests
  cargo test --locked --offline -p slime-llvm --test s04_native_heap_frames
  ```
  - `clippy --no-deps -p slime-cranelift --lib --tests -- -D warnings`: **0 warnings, 0 errors**.
  - `slime-cranelift::s04_jit_heap_frames`: **3/3 PASS** (`0.17s`) — nested `recv_worker -> recv_inner -> chan_recv_wait` + `chan_send_wait` over rendezvous `cap == 0` matches `slime-vm` (`coro=2, fiber=0, live=0`); `10,000` simultaneously parked tasks (`coro=10000, fiber=0, live=0`); `ChanSelectWait` and `--jit-verify` fall back cleanly to OS fibers.
  - `slime-cranelift::t12b_concurrency_jit`: **3/3 PASS** (`0.17s`); `v03_cranelift_simd`: **3/3 PASS** (`0.02s`); `conc::tests`: **4/4 PASS** (`0.00s`).
  - `slime-llvm::s04_native_heap_frames`: **4/4 PASS** (`4.81s`).
- **Open at Wave 2A:** `slime-cranelift` heap-frame lowering did not yet handle `ChanSelectWait`, `LockAcquire`/`LockWith`, `TaskScopeJoin`/`TaskScopeRun`, or `NetWait`; subsequent S04 evidence pages record later coverage. The `100,000`-socket multi-host test and `1M`-task sanitizer run remain external.

The later [compact discard follow-up](discard.md) covers pollable nested
workers with discard and cancellation hooks. It also retains a fiber test
for an unsupported indirect-select worker with a discard hook.
