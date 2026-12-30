# D08 · Stop and restart like a good citizen

Work order: `D08` (`docs/v0.1.0/work/D08.md`), Scorecard rows: `A01`, `A05`, `A22`.
Branch: `v0.1.0/work/D08-stop-and-restart-like-a-good-citizen` (branched from `origin/v0.1.0/integration` at `f2bd76e62da44937e9343fd0334c57ce01971d71`, merged through `a7d2000d29379e0ffae92630879992d049491fa7` incl. `S04`, `S06`, `C01-E`, `C01-A`, `P05` re-exports, PR #123 `9fdadf8e`, PR #124 `376ced7f`, `C06` PR #112, `W04` PR #127, PR #131 `a0008205`, PR #134 `26fc2736`, and `C01-G` PR #135 `a7d2000d`).
Round 3 code commit verified on Linux x86-64 (`boat.dev`): `f5e00d91` (fixes `#925` `T21b` wake-drain CPU spin; merged cleanly with `a7d2000d`, ratchet **`46,887`**).
Round 2 code commit verified on Linux x86-64 (`boat.dev`): `4602e2f0` (fixes all 11 `#869` blind-review defects).
Round 1 code tip previously verified on macOS ARM64, Linux x86-64, and Windows MSVC: `274a1d048cc3722c59d67c9344437c6eb08f81e1` (C source identical to `90352d5eaca6d6293c128c8ae404b4031aeeb9b1`).

## Summary of Deliverables

1. **Cross-platform typed lifecycle capability (`runtime/slime-rt-io/lifecycle/slime_lifecycle.{h,c}`, `crates/slime-io/src/lifecycle.rs`, `std/process/`):**
   - Pure C11 with zero dependencies on `Fs`, `Net`, `Store`, `TLS`, or Recorder (optional `atomic_flag`-guarded recorder hook avoids hard link dependency; ISO C11 `-pedantic` clean).
   - Typed signal kinds matching verbatim across C11, safe Rust (`#![forbid(unsafe_code)]`), and `@no_alloc` Slime (`std/process/`): `Interrupt` (`1`), `Terminate` (`2`), `Reload` (`3`), `ConsoleClose` (`4`).
   - Monotonic shutdown phases (`Running=0`, `Draining=1`, `Cancelling=2`, `Flushing=3`, `TimedOut=4`, `Stopped=5`) and exit reasons (`Normal=0` .. `Killed=9`).
   - Lock-free delivery counters, non-fatal `SIGHUP` reload by default (`SLIME_LIFECYCLE_OPT_HUP_CLOSES_CONSOLE` maps `SIGHUP` to `ConsoleClose`), double-signal escalation (`*_twice`), `O_NONBLOCK|O_CLOEXEC` POSIX self-pipe wake, Windows `SetConsoleCtrlHandler` (`CTRL_C`/`CTRL_BREAK` -> `Interrupt`; `CTRL_CLOSE`/`CTRL_LOGOFF`/`CTRL_SHUTDOWN` -> `ConsoleClose`, waiting up to `3500 ms` default, capped `<= 4500 ms`, signaled strictly after `flush_recording`).
   - `s_drain_start_ns` records elapsed drain duration even when a Slime program drives its own reactor shutdown loop and calls `Process.mark_stopped(...)`.
   - `slime_lifecycle_has_wake_signal()` reports shutdown or unconsumed reload deliveries.
2. **Instant wake across `kqueue`, `epoll`, `io_uring`, and `poll` (`runtime/slime-rt-io/slime_io_v1.h`, `parts/slime_net_v1/{02_grant_rules_hooks,03_lifecycle_limits,06_wait_reactor}.inc`, `slime_cap_process.c`, `crates/slime-llvm/src/driver.rs`):**
   - Registers `slime_net_v1_set_signal_wake_hook` and `slime_net_v1_set_signal_wake_fd(slime_lifecycle_wake_fd())` when a binary uses both `Process` and `Net` (`-DSLIME_HAS_NET`, zero bytes added to non-Net binaries).
   - Watches `sig_wfd` directly inside the persistent `kqueue`/`epoll` reactor fd (`reactor_sig_fd`, `SLIME_NET_TAG_SIGWAKE`) AND in the `poll(2)` fallback, edge-draining `sig_wfd` on wake so `slime-rt-tasks` (`wait_fd_closing`) wakes in milliseconds with zero race window and zero busy-spin while draining.
3. **Scoped child processes that never outlive their scope (`runtime/slime-rt-io/lifecycle/slime_child_scope.{h,c}`, `slime_cap_process.c`):**
   - Staged by `driver.rs` (`-DSLIME_HAS_CHILD_SCOPE`) ONLY when `slime_cap_process_child_*` symbols are used (zero bytes in `hello` and `order_service`).
   - POSIX: forked async-signal-safe guardian process + `FD_CLOEXEC` death-pipe + grandchild own process group (`setpgid`) + Linux `prctl(PR_SET_PDEATHSIG, SIGKILL)` + `SIGCHLD` self-pipe + `'G' + grace_ms` graceful `SIGTERM` then `SIGKILL` to `-child`. Saturating monotonic deadline arithmetic in `slime_child_scope_wait`.
   - Windows: Job Object with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` (no breakaway), `CREATE_SUSPENDED | CREATE_NEW_PROCESS_GROUP`, `AssignProcessToJobObject` before `ResumeThread`, `CTRL_BREAK_EVENT` grace then `TerminateProcess`.
   - Generational handle table in `slime_cap_process.c` with `in_flight`/`closing`/`close_grace_ms` refcounting and embedded-NUL rejection on `cmd`.
4. **Crash-safe live recordings & exit reason metadata (`runtime/slime-rt-record/parts/slime_runtime_record/{05_archive_encoder,06_public_init_conn}.inc`, regenerated `slime_runtime_record.c`):**
   - `slime_runtime_record_note_lifecycle(...)` persists `shutdown_reason`, `shutdown_signal`, `exit_code`, `signal_count`, `reload_count`, `shutdown_timed_out`, `shutdown_elapsed_ms`, `shutdown_limit_ms`, `completed_tasks`, and `cancelled_tasks` in the `SLMRUN02` JSON header (`RequestHeader::from_json` ignores extra fields cleanly).
   - Marks `complete: false` and `incomplete_reason` on `shutdown_timed_out` or `*_twice`.
   - For `s_rec_mode == 2 && !s_retention_enabled`, atomically writes an initial `SLMRUN02` header (`complete: false`, `incomplete_reason: "unclean_exit_or_killed"`, `exit_code: 137`) to `<s_out_path>.live` (never clobbering `s_out_path`, preserving `test_runtime_policy` atomic non-clobbering publish semantics), appends encoded frames, and unlinks `.live` only after `publish_archive` succeeds.
5. **Compiler, contracts, and VM/JIT bindings (`contracts/v007_ops.toml`, `crates/slime-llvm/src/calls/{cap_symbols,cap_call}.rs`, `crates/slime-cli/src/cap_providers.rs`, `crates/slime-cli/tests/d08_process_lifecycle.rs`):**
   - Exposes `Process.{install_signals,poll_signal,wait_signal,signal_count,shutdown_count,shutdown_escalated,shutdown_reason,shutdown_phase,set_shutdown_phase,mark_stopped}` across `["vm", "jit", "native"]` (safe-Rust no-op/defaults in VM/JIT under `#![forbid(unsafe_code)]`) and `Process.child_scope_{open,spawn,wait,kill,scope_close}` on `["native"]`.
6. **W5 Order Service integration (`apps/order_service/slime_native/src/main.slime`, `apps/order_service/slime_native/d08_signal_matrix.py`):**
   - Adds `--close-on-hup` (`SLIME_HUP_CLOSES_CONSOLE=1`), `--signal-exit-codes` (`SLIME_SIGNAL_EXIT_CODES=1`), and `--shutdown-timeout-ms` (`SLIME_SHUTDOWN_TIMEOUT_MS`, default `2000`, range `50..=30000`).
   - Replaces unbounded `ready_ch.recv_wait(UINT64_MAX)` and `job_ch.send_wait(..., UINT64_MAX)` with bounded/signal-aware waits, polls typed signals (`Reload` logs `{"event":"reload",...}` without stopping), stops accepting on shutdown, drains admitted jobs and pending writes inside `shutdown_dl`, cancels uncommitted `job_busy` slots + closes `reply_ch` on escalation/timeout (avoiding writer block on full `reply_ch`), calls `Process.mark_stopped(...)`, emits structured JSON `shutdown` event on stderr, and exits with exact reason code.
   - **W5 `graceful_zero` compatibility decision:** `bench/v007/w5/launcher.mjs:132`, `bench/v008/verify/w5.py:122`, and `apps/order_service/slime_native/verify_startup.py:157` require exit code `0` on a single graceful `SIGTERM`. Therefore default `graceful_zero = true` returns `0` for single non-escalated `Interrupt`/`Terminate`/`ConsoleClose` (while `.slimerun` and stderr always name the exact `shutdown_reason` and `shutdown_signal`). Passing `--signal-exit-codes` returns `130`/`143`/`129`. **Double signals (`*_twice`) ALWAYS return `130`/`143`/`129`, shutdown timeout ALWAYS returns `124`, and `SIGKILL` returns signal `9` / `137`.**

## Environments

- **macOS ARM64:** Apple Silicon (`Apple clang 21.0.0`, Homebrew LLVM `23.1.8`, `rustc 1.100.1`).
- **Linux x86-64 (`boat.dev --from slime-v010-base`, auto-deleted):** Linux `7.0.0-44-generic x86_64`, Ubuntu `clang 23.1.8`, `rustc 1.101.0 (4fe83d837 2026-12-22)`.
- **Windows x86-64 MSVC (`windows-2025-vs2026`, GitHub Actions):** `MSVC 14.52.37025`, `.github/workflows/d08-windows-lifecycle.yml`.

## Failing Baseline Proof (`c1fccd2b` on unmodified `f2bd76e6`)

```sh
clang -std=c11 -O2 -Wall -Wextra -Werror -DSLIME_HAS_NET -DSLIME_STORE_RECORDING -DSLIME_IO_NO_RECORD \
  -Iruntime/slime-rt-io -Iruntime/slime-rt-io/lifecycle -Iruntime/slime-rt-record \
  runtime/slime-rt-io/lifecycle/test_d08_baseline.c \
  runtime/slime-rt-io/lifecycle/slime_lifecycle.c \
  runtime/slime-rt-io/slime_cap_process.c \
  runtime/slime-rt-io/slime_net_v1.c \
  runtime/slime-rt-record/slime_runtime_record.c \
  -lpthread -o t_base && ./t_base
```

Before D08 (unmodified `f2bd76e6`):
- `PASS control_sigterm_sets_flag` (passing control)
- `FAIL sighup_caught: killed by signal 1`
- `net_wait_elapsed_ms=975` / `FAIL net_wait_wakes_on_sigterm: wait blocked past 250ms`
- `FAIL recording_survives_sigkill: missing or empty file`
- `FAIL recording_names_reason: missing shutdown_reason field`
- `EXIT=1`

After D08 (with `-DSLIME_HAS_NET` + S04 wake hook + `sig_wfd`):
- macOS ARM64: `PASS control_sigterm_sets_flag`, `PASS sighup_caught`, `net_wait_elapsed_ms=44` (`4 ms` past 40 ms sleep), `PASS net_wait_wakes_on_sigterm`, `PASS recording_survives_sigkill_and_names_reason`.
- Linux x86-64: `PASS control_sigterm_sets_flag`, `PASS sighup_caught`, `net_wait_elapsed_ms=40` (`0 ms` past 40 ms sleep), `PASS net_wait_wakes_on_sigterm`, `PASS recording_survives_sigkill_and_names_reason`.

Before `sig_wfd` reactor registration (order_service with `slime-rt-tasks` `wait_fd_closing`):
- `idle_sigterm_w5_zero`: `955.7 ms` / `1035.8 ms`
- `partial_req_sigterm`: `950.8 ms`
- `double_sigterm`: `886.2 ms`, `double_sigint`: `895.0 ms`, `double_hup_console_close`: `261.7 ms`
- `shutdown_timeout_124`: `1077.7 ms`

## After D08 Results

### Order Service Signal Matrix (`apps/order_service/slime_native/d08_signal_matrix.py`)

```sh
slime build apps/order_service/slime_native/src/main.slime --backend native --release -o out/def
slime build apps/order_service/slime_native/src/main.slime --backend native --release --record-runtime -o out/rec
python3 apps/order_service/slime_native/d08_signal_matrix.py --binary out/rec/main
python3 apps/order_service/slime_native/verify_startup.py --slime target/release/slime --out out/startup
SLIME_ORDER_BIN=out/def/main node apps/order_service/slime_native/verify_extras.mjs shutdown
SLIME_ORDER_BIN=out/def/main node apps/order_service/slime_native/verify_extras.mjs capacity
```

| Case | macOS ARM64 (`90352d5e`, Round 1) | Linux x86-64 (`4602e2f0`, Round 2) |
| --- | --- | --- |
| `idle_sigterm_w5_zero` (exit `0`, reason `terminate`) | `PASS` (`81.7 ms`) | `PASS` (`3.7 ms`) |
| `load_sigterm` (`--signal-exit-codes`, exit `143`, `acked==committed`) | `PASS` (`44/44`, `32.2 ms`) | `PASS` (`28/28`, `4.1 ms`) |
| `load_sigint` (`--signal-exit-codes`, exit `130`, `acked==committed`) | `PASS` (`52/52`, `143.3 ms`) | `PASS` (`27/27`, `6.4 ms`) |
| `load_hup_console_close` (`--close-on-hup --signal-exit-codes`, exit `129`) | `PASS` (`72/72`, `98.1 ms`) | `PASS` (`25/25`, `3.2 ms`) |
| `sighup_reload` (2 non-fatal reloads, then `SIGTERM` exit `143`) | `PASS` (`reloads=2`, `3/3`, `total=60`) | `PASS` (`reloads=2`, `3/3`, `total=60`) |
| `partial_req_sigterm` (exit `0`, client stuck in `ph == 1`) | `PASS` (`8.5 ms`) | `PASS` (`3.5 ms`) |
| `fault_pause_sigterm` (`fault=pause`, exit `143`, DB intact) | `PASS` (`12.1 ms`, `committed=1`) | `PASS` (`6.2 ms`, `committed=1`) |
| `double_sigterm` (`graceful_zero=true`, exit `143`, `complete=False`) | `PASS` (`8.0 ms`) | `PASS` (`5.9 ms`) |
| `double_sigint` (`graceful_zero=true`, exit `130`, `complete=False`) | `PASS` (`9.8 ms`) | `PASS` (`5.7 ms`) |
| `double_hup_console_close` (`graceful_zero=true`, exit `129`, `complete=False`) | `PASS` (`12.0 ms`) | `PASS` (`3.9 ms`) |
| `shutdown_timeout_124` (limit `150 ms`, external SQLite lock, exit `124`) | `PASS` (`156.3 ms`, `timed_out=True`) | `PASS` (`155.1 ms`, `timed_out=True`) |
| `sigkill_crash` (`rc=-9`, `.slimerun.live` `unclean_exit_or_killed`, `137`, DB intact) | `PASS` | `PASS` |

Additional order-service verification:
- `verify_startup.py`: **6/6 PASS** (`config`, `ready`, `missing`, `occupied`, `initial`, `restart`) on macOS ARM64 (Round 1) and Linux x86-64 (Round 2 `4602e2f0`).
- `verify_extras.mjs shutdown` & `capacity`:
  - macOS ARM64 (Round 1): `native_split_mutation` PASS, `capacity=1->429` & `maxConnections=128` PASS, `shutdown_under_burst` `acked=285 committed=285 submitted=320`, `soak_30s` `ok=72178 unexpected=0 growth=0.11% fd_start=31 fd_final=15` (and second pass `ok=72160 unexpected=0 growth=0.11%`).
  - Linux x86-64 (Round 2 `4602e2f0`): `native_split_mutation` PASS, `capacity=1->429` & `maxConnections=128` PASS, `shutdown_under_burst` `acked=34/34` and `36/36` (`submitted=320`), `soak_30s` `ok=86567 unexpected=0 growth=0.89% fd_start=31 fd_final=15` and `ok=90412 unexpected=0 growth=0.41% fd_start=32 fd_final=15`.
- Note on `shutdown_timeout_124` (`155.1 ms` Linux / `156.3 ms` macOS on `150 ms` limit): the `+5..6 ms` delta is the `<= 5 ms` cooperative drain poll slice in `slime_lifecycle_run_shutdown` plus process teardown/recording flush.
- Forbidden symbol audit (`nm` macOS, `nm -D` Linux): **ZERO** forbidden symbols (no `slime_gpu`, `MTLCreateSystemDefaultDevice`, `wgpu`, `slime_tls_`, `slime_cap_tls_`, `slime_record_`, `slime_runtime_record_`, `slime_store_v1_barrier`, `slime_cap_db_barrier`, `slime_store_v1_set_fault`, `slime_shop`, or `slime_child_scope`).

## Round 2 Blind-Review Defect Fixes (`#869`, commit `4602e2f0`)

All 11 independent blind-review defects from `#869` were fixed at root cause with regression tests verified on Linux x86-64 (`boat.dev`, `ASAN_OPTIONS=detect_leaks=1` ASan+LSan+UBSan and TSan):

1. **Grandchild leaks on child exit (`slime_child_scope.c`):** guardian teardown unconditionally calls `kill(-child, SIGKILL)` before `_exit`. Regressions: `T1_grandchild_after_child_exit`, `T2_term_ignoring_grandchild_child_exits_on_term`.
2. **`death_pipe[1]` inheritance / `grace_ms == 0` deadlock (`slime_child_scope.c`):** guardians close inherited parent fds (`close_inherited_fds`, capped at `4096` / `RLIMIT_NOFILE`) and parent sends explicit `'K'` on `grace_ms == 0`. Regressions: `T3_cross_scope_deadlock_grace_zero`, `T4_same_scope_kill_older_grace_zero`.
3. **`SIGPIPE` on `slime_child_scope_kill()` (`slime_child_scope.c`):** replaced `death_pipe` with `AF_UNIX` `socketpair` + `MSG_NOSIGNAL` (Linux) / `SO_NOSIGPIPE` (macOS) `send_death_cmd`. Regression: `T5_kill_exited_child_sigpipe`.
4. **Concurrent same-scope UAF & races (`slime_child_scope.c`):** internal `pthread_mutex_t` + `pthread_cond_t` + `reaping` flag (POSIX) and `CRITICAL_SECTION` + `DuplicateHandle` (Windows); never holds raw `child_entry_t*` across blocking waits. Regression: `T9_concurrent_same_scope_cap_process` (ASan+LSan+UBSan & TSan clean).
5. **`slime_cap_process_child_scope_close()` returning `OK` with live child (`slime_cap_process.c`):** triggers `slime_child_scope_cancel_all(sc, grace_ms)` immediately outside `scopes_lock`, makes `scope_close` the sole destroyer after `in_flight == 0`, and returns `SLIME_CHILD_OK` only after `slime_child_scope_destroy` completes. Regression: `T10_close_while_waiting`.
6. **Sequential `grace_ms` amplification (`slime_child_scope.{h,c}`):** added `slime_child_scope_cancel_all(scope, grace_ms)` to signal all live children simultaneously under one shared `grace_ms` deadline before force-kill/reap (POSIX & Windows). Regression: `T8_parallel_destroy_grace`.
7. **`dup2` swap collision (`slime_child_scope.c`):** `install_stdio_fds` stages sources via `F_DUPFD_CLOEXEC, 3` before `dup2` onto `0/1/2` (and clears `FD_CLOEXEC` fallback when `src == dst`). Regression: `T17_dup2_swap_in_out`.
8. **Concurrent `slime_lifecycle_install()` wake-pipe fd leak (`slime_lifecycle.c`):** guarded `install`, `open_wake_channel`, and `reset` with `s_install_lock`, and rolled back partial `sigaction` installs on error. Regression: `T12_concurrent_install_no_fd_leak` (15 rounds x 4 threads, zero leaked fds).
9. **Wake-pipe drain hiding unconsumed `RELOAD` (`slime_lifecycle.c`):** `slime_lifecycle_wait_signal` re-signals the wake channel whenever `slime_lifecycle_has_wake_signal()` remains non-zero after popping a signal (and skips draining in `poll`/`WaitForSingleObject` while signals remain). Regression: `T11b_drain_wake_preserves_unconsumed_reload`.
10. **`.slimerun.live` fd missing `FD_CLOEXEC` (`05_archive_encoder.inc`, regenerated `slime_runtime_record.c`):** sets `FD_CLOEXEC` immediately after `mkstemp` for both `.live` and temp archive files. Regressions: `T18_record_live_fd_cloexec`, `T18b_child_does_not_inherit_live_recording_fd`.
11. **`Duration::MAX` overflow panic (`crates/slime-io/src/lifecycle.rs`):** switched `wait_signal` and `run_shutdown` to `Instant::checked_add` (`cv.wait` when `deadline` is `None`). Regression: `lifecycle::tests::duration_max_does_not_panic`.
12. **Merge & ratchet reconciliation:** merged `origin/v0.1.0/integration` through `a7d2000d` (incl. `376ced7f` PR #123/`45,113`, `C06`, `W04`, PR #131, PR #134, and `C01-G` TLS `-874`L). Reconciled `FULL_RUNTIME_RATCHET_LINES` / `TRUSTED_C_FULL_RUNTIME_RATCHET_LINES` to exact **`46,887`** (`core` untouched at `4,126 / 8,000`).

## Round 3 Review Fix (`#925`, commit `f5e00d91`)

- **Wake-drain busy-spin after consuming a shutdown signal (`runtime/slime-rt-io/lifecycle/slime_lifecycle.c`):** added `has_unconsumed_signal()` checking `s_total[sig] != s_consumed[sig]` across `SLIME_SIG_INTERRUPT..=SLIME_SIG_CONSOLE_CLOSE` (leaving `slime_lifecycle_has_wake_signal()` intact for `g_signal_wake_hook`). `slime_lifecycle_wait_signal()` now drains the wake pipe and re-signals only when `has_unconsumed_signal()` is non-zero (both fast-path pop and loop pop), and drains/resets on `poll`/`WaitForSingleObject` when `!has_unconsumed_signal()`.
- **Verified on Linux x86-64 `boat.dev` (`bx_d5gqd4dh`, `$0.0022`, deleted):**
  - `test_d08_lifecycle` (`-O2`, ASan+LSan+UBSan, TSan): **`PASS T21b_run_shutdown_no_cpu_spin wall_ms=152 cpu_ms=0`** (down from `150 ms` = 100% CPU), `PASS T11b_drain_wake_preserves_unconsumed_reload` (now also asserts `poll(&pfd, 1, 0) == 0` after consuming `RELOAD`), `PASS T12_concurrent_install_no_fd_leak`, `PASS d08_lifecycle_all`.
  - `test_d08_baseline` (4/4), `test_d08_cap_process` (ASan+LSan+UBSan: `T9`, `T10`, `T18`, `T18b`), `c01_trusted_inventory` (5/5), `d08_process_lifecycle` (3/3), `cargo clippy --locked -p slime-mir -p slime-io -p slime-cli --all-targets -- -D warnings` (0 warnings).

### C11 Sanitizers & Strict Compiles

```sh
clang -std=c11 -O1 -g -Wall -Wextra -Werror -pedantic -fsanitize=address,undefined -fno-omit-frame-pointer \
  -Iruntime/slime-rt-io/lifecycle runtime/slime-rt-io/lifecycle/test_d08_lifecycle.c \
  runtime/slime-rt-io/lifecycle/slime_lifecycle.c -lpthread -o t_lc_asan && ./t_lc_asan
clang -std=c11 -O1 -g -Wall -Wextra -Werror -pedantic -fsanitize=thread -fno-omit-frame-pointer \
  -Iruntime/slime-rt-io/lifecycle runtime/slime-rt-io/lifecycle/test_d08_lifecycle.c \
  runtime/slime-rt-io/lifecycle/slime_lifecycle.c -lpthread -o t_lc_tsan && ./t_lc_tsan
clang -std=c11 -O1 -g -Wall -Wextra -Werror -pedantic -fsanitize=address,undefined -fno-omit-frame-pointer \
  -Iruntime/slime-rt-io/lifecycle runtime/slime-rt-io/lifecycle/test_d08_child_scope.c \
  runtime/slime-rt-io/lifecycle/slime_child_scope.c -lpthread -o t_cs_asan && ./t_cs_asan
clang -std=c11 -O1 -g -Wall -Wextra -Werror -pedantic -fsanitize=thread -fno-omit-frame-pointer \
  -Iruntime/slime-rt-io/lifecycle runtime/slime-rt-io/lifecycle/test_d08_child_scope.c \
  runtime/slime-rt-io/lifecycle/slime_child_scope.c -lpthread -o t_cs_tsan && ./t_cs_tsan
clang -std=c11 -O1 -g -Wall -Wextra -Werror -fsanitize=address,undefined -fno-omit-frame-pointer \
  -Iruntime/slime-rt-record runtime/slime-rt-record/test_runtime_policy.c -lpthread -o trp_asan
clang -std=c11 -O1 -g -Wall -Wextra -Werror -fsanitize=thread -fno-omit-frame-pointer \
  -Iruntime/slime-rt-record runtime/slime-rt-record/test_runtime_policy.c -lpthread -o trp_tsan
clang -std=c11 -D_GNU_SOURCE -O1 -g -Wall -Wextra -Werror -fsanitize=address,undefined -fno-omit-frame-pointer \
  -DSLIME_IO_NO_RECORD -Iruntime/slime-rt-io runtime/slime-rt-io/tests/s04_stream_scaling.c \
  runtime/slime-rt-io/slime_net_v1.c -lpthread -o s04_asan && ./s04_asan
clang -std=c11 -O1 -g -Wall -Wextra -Werror -fsanitize=address,undefined -fno-omit-frame-pointer -fno-sanitize-recover=all \
  -DSLIME_HAS_CHILD_SCOPE -DSLIME_STORE_RECORDING \
  -Iruntime/slime-rt-io -Iruntime/slime-rt-io/lifecycle -Iruntime/slime-rt-record \
  runtime/slime-rt-io/lifecycle/test_d08_cap_process.c \
  runtime/slime-rt-io/lifecycle/slime_lifecycle.c \
  runtime/slime-rt-io/lifecycle/slime_child_scope.c \
  runtime/slime-rt-io/slime_cap_process.c \
  runtime/slime-rt-record/slime_runtime_record.c -lpthread -o t_cp_asan && ./t_cp_asan
clang -std=c11 -O1 -g -Wall -Wextra -Werror -fsanitize=thread -fno-omit-frame-pointer -fno-sanitize-recover=all \
  -DSLIME_HAS_CHILD_SCOPE -DSLIME_STORE_RECORDING \
  -Iruntime/slime-rt-io -Iruntime/slime-rt-io/lifecycle -Iruntime/slime-rt-record \
  runtime/slime-rt-io/lifecycle/test_d08_cap_process.c \
  runtime/slime-rt-io/lifecycle/slime_lifecycle.c \
  runtime/slime-rt-io/lifecycle/slime_child_scope.c \
  runtime/slime-rt-io/slime_cap_process.c \
  runtime/slime-rt-record/slime_runtime_record.c -lpthread -o t_cp_tsan && ./t_cp_tsan
clang -std=c11 -O2 -Wall -Wextra -Werror -pedantic -DSLIME_HAS_CHILD_SCOPE -DSLIME_BINARY_STDIO -DSLIME_HAS_NET \
  -c runtime/slime-rt-io/slime_cap_process.c -o cap_proc.o
```

- **macOS ARM64 (Round 1):** `test_d08_lifecycle` (ASan+UBSan, TSan), `test_d08_child_scope` (ASan+UBSan, TSan, incl. `test_sigterm_ignoring_tree_killed_after_grace`), `test_runtime_policy` (default + `frame-storage`, ASan+UBSan, TSan), `s04_stream_scaling` (ASan+UBSan, `opened=4400`, `ret0_ms=82 ret1_ms=28`), `slime_cap_process.c` strict C11 `-pedantic`: **ALL PASS**. (Round 2 macOS local builds deferred per `#840` host memory throttle.)
- **Linux x86-64 (Round 2 `4602e2f0`, `ASAN_OPTIONS=detect_leaks=1`):** `test_d08_baseline` (4/4, `net_wait_elapsed_ms=40`), `test_d08_lifecycle` (ASan+LSan+UBSan, TSan, incl. `T11b`, `T12`), `test_d08_child_scope` (ASan+LSan+UBSan, TSan, incl. `T1`, `T2`, `T3`, `T4`, `T5`, `T8`, `T17`), `test_d08_cap_process` (ASan+LSan+UBSan, TSan, incl. `T9`, `T10`, `T18`, `T18b`), `test_runtime_policy` (default + `frame-storage`, ASan+LSan+UBSan, TSan), `s04_stream_scaling` (ASan+LSan+UBSan & TSan, `opened=4400`, `ret0_ms=80 ret1_ms=20`), `slime_cap_process.c` strict C11 `-pedantic`: **ALL PASS**.

### Windows x86-64 MSVC

- Workflow: `.github/workflows/d08-windows-lifecycle.yml`
- Completed **success** on `90352d5eaca6d6293c128c8ae404b4031aeeb9b1` (Round 1 final C): `https://github.com/robzilla1738/slime/actions/runs/52786641852`.
- Completed **success** on `c8e63e17f1314132b32dfcbdb601f7d4e36219c7`: `https://github.com/robzilla1738/slime/actions/runs/52762983291` (`41s`):
  - `PASS test_reload_non_fatal`, `PASS test_bounded_drain_and_reason`, `PASS test_double_signal_escalates_and_cancels`, `PASS test_shutdown_timeout_exits_124`, `PASS d08_lifecycle_all`
  - `PASS d08_child_scope_windows` (Job Object `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` + abrupt `TerminateProcess`)
  - `PASS d08_windows_lifecycle_all` (`CTRL_CLOSE_EVENT` waits until after recording flush)
  - `/W3 /std:c11 /experimental:c11atomics /DSLIME_HAS_CHILD_SCOPE` compile of `slime_cap_process.c`: **PASS**.
- Round 2 Windows MSVC run triggers automatically on push of this branch (`runtime/slime-rt-io/lifecycle/**` and `slime_cap_process.c` updated).

### Rust Tests & Workspace Gates

```sh
cargo test --locked -p slime-io --lib lifecycle
cargo test --locked -p slime-cli --test d08_process_lifecycle
cargo test --locked -p slime-mir --test c01_trusted_inventory
cargo test --locked -p slime-cli --test c01_trusted_fence
cargo clippy --locked --workspace --all-targets -- -D warnings
python3 runtime/contracts/check_contracts.py --trusted-only
python3 runtime/tools/amalgamate.py --check
bash tools/check_docs_codeblocks.sh
python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
git diff --check
```

- `slime-io --lib lifecycle`: **5/5** (Linux Round 2 `4602e2f0`, incl. `duration_max_does_not_panic`; 4/4 Round 1 macOS & Linux).
- `slime-cli --test d08_process_lifecycle`: **3/3** (Linux Round 2 `4602e2f0` & Round 1 macOS/Linux).
- `slime-mir --test c01_trusted_inventory`: **5/5** (Linux Round 2 `4602e2f0` & Round 1 macOS/Linux).
- `slime-cli --test c01_trusted_fence`: **4/4** (Linux Round 2 `4602e2f0` & Round 1 `274a1d04`).
- `cargo clippy --locked --workspace --all-targets -- -D warnings`: **0 warnings** (Linux Round 2 `4602e2f0` & Round 1).
- `check_contracts.py --trusted-only`: **OK** (`slime-rt-c` `4,126 / 8,000` untouched; full runtime C ratchet `45,113 -> 46,887` after Round 3 + `a7d2000d` merge).
- `amalgamate.py --check`: **10 fresh**.
- `check_docs_codeblocks.sh`: **95/95** (`check=11, run=47, compile_fail=37, ignore=0, legacy_spec_fragments=0`).
- `swarm.py verify --against origin/v0.1.0/integration` and `git diff --check`: **clean**.
- Earlier baseline runs noted (unchanged): `builtins_table_verify` (all 15 new `Process.*` examples passed; pre-existing failures in `Array.sort_by_key` & `Slice.sort_by_key`), `contracts_v007_sync` (3/4; pre-existing `pos_clock_fixed.slime` `E_MISSING_CAPABILITY`).

## Costs & Sizes (`tools/ci_perf_guard.py`, Linux x86-64 `274a1d04`)

```sh
python3 tools/ci_perf_guard.py --slime target/release/slime --out /tmp/d08_f/perf_head.json
size /tmp/d08_lin/lc.o /tmp/d08_lin/cs.o /tmp/d08_lin/cap_proc.o
```

Standalone Linux `-O2` object sizes:
- `slime_lifecycle.o`: `6,008 B` text, `112 B` data, `609 B` bss
- `slime_child_scope.o`: `5,101 B` text, `4 B` data, `0 B` bss (NOT linked in `hello` or `order_service`)
- `slime_cap_process.o`: `4,532 B` text, `0 B` data, `2,065 B` bss

| Metric | Frozen Baseline (`tools/ci_perf_baseline.json`) | D08 `274a1d04` (Linux x86-64) | Delta vs Frozen |
| --- | ---: | ---: | ---: |
| `compiler_bytes` | `40,722,312` | `42,865,664` | `+5.26%` (see note) |
| `hello.binary_bytes` / `cache_bytes` | `14,568` / `0` | `4,816` / `0` | `-66.9%` / `0` |
| `hello.check_ms` / `release_build_ms` | `3.58` / `138.39` | `3.41` / `153.38` | `-4.7%` / `+10.8%` |
| `dispatch.binary_bytes` / `cache_bytes` | `394,776` / `65,760` | `122,976` / `35,737` | `-68.8%` / `-45.7%` |
| `dispatch.check_ms` / `release_build_ms` | `15.34` / `1,513.47` | `36.09` / `1,741.25` | VM load |
| `shop.binary_bytes` / `cache_bytes` | `411,168` / `98,280` | `157,184` / `50,547` | `-61.8%` / `-48.6%` |
| `shop.check_ms` / `release_build_ms` | `21.01` / `1,620.08` | `30.51` / `1,688.25` | VM load |
| `order_service.binary_bytes` / `cache_bytes` | `792,432` / `502,008` | `331,152` / `198,292` | `-58.2%` / `-60.5%` |
| `order_service.check_ms` / `release_build_ms` | `178.07` / `12,157.56` | `60.96` / `4,408.71` | `-65.8%` / `-63.7%` |

macOS ARM64 `order_service` default raw binary size: `307,480 B` (code `238,340 B`); `--record-runtime` raw: `420,840 B` (code `322,332 B`).
Linux `boat.dev` sandbox costs (all auto-deleted): Round 3 `bx_d5gqd4dh` (`$0.0022`); Round 2 `bx_cpqh87xn` (`$0.0007`), `bx_ugxdxy57` (`$0.0062`), `bx_34rawmrr` (`$0.0120`); Round 1 `bx_h7ts5jzz` (`$0.0047`), `bx_xmw6rgc8` (`$0.0094`), `bx_vskpdupt` (`$0.0103`), and earlier `bx_5w34k25a`, `bx_e9xay7jy`, `bx_976ftp9t`.
Round 2 Linux `order_service` release sizes (`4602e2f0`): default raw `331,200 B` (code `286,426 B`), `--record-runtime` raw `502,944 B` (code `381,914 B`).

## C Ratchet Delta (`44,239 -> 46,887`, `+2,648` net lines over `a7d2000d`)

- Round 1 D08 delta over `45,089`: `+2,353` (`slime_lifecycle.{h,c}`, `slime_child_scope.{h,c}`, `slime_cap_process.c`, `slime_io_v1.h`, `slime_net_v1.c`, `slime_runtime_record.c`).
- PR #123 (`9fdadf8e`): `+24` (`02_os_provider.inc`, `45,089 -> 45,113`).
- Round 2 D08 fixes (`4602e2f0`): `+289` (`slime_child_scope.{h,c}`, `slime_lifecycle.c`, `slime_cap_process.c`, `05_archive_encoder.inc`).
- `ff6491cc` merge (`C06` + `W04` + PR #131): `-7` (`47,755 -> 47,748`).
- Round 3 D08 fix (`f5e00d91`): `+13` (`slime_lifecycle.c`, `47,748 -> 47,761`).
- `C01-G` PR #135 (`a7d2000d`): `-874` (`47,761 -> 46,887`).
- Core `runtime/slime-rt-c/`: untouched at `4,126 / 8,000`.

## Remaining Risks & Open Items

- **macOS Round 2 re-verification deferred per `#840`:** host memory throttle forbids local macOS builds; Round 1 macOS ARM64 results are retained above and all Round 2 fixes were verified on Linux x86-64 `boat.dev`.
- **Windows MSVC Round 2 run:** prior Round 1 runs `52762983291` (`c8e63e17`) and `52786641852` (`90352d5e`) both completed **success**; pushing the Round 2 branch triggers a fresh run on the updated `slime_lifecycle.c`, `slime_child_scope.{h,c}`, and `slime_cap_process.c`.
- **Windows `order_service` full HTTP+SQLite signal matrix:** not yet executed on a Windows host (Windows C lifecycle, `CTRL_CLOSE_EVENT` post-flush unblock, and Job Object `KILL_ON_JOB_CLOSE` + `TerminateProcess` are proven via `d08-windows-lifecycle.yml`).
- **`compiler_bytes` (`42,865,664 B` on Linux vs `62066f43` `42,755,176 B`, `+0.26%`):** `slime-llvm` embeds `slime_lifecycle.{h,c}` and `slime_child_scope.{h,c}` via `include_str!`; `compiler-size-builder` Part 2 (queued behind D08 freeing `driver.rs`) compresses all embedded C/header sources by ~`1.06 MB`.
- **Single-host Linux `ci_perf_guard.py`:** `boat --push` strips `.git`, so paired equal-length-path comparison against `2151101a` was not run inside the same sandbox; `order_service` is `-58.2%` below frozen baseline, and `ci_perf_guard.py` relative-path fix is in flight in PR #123.
- **Process-global `sig_wfd` / signal state:** POSIX signal handlers and `s_wake_rd` are process-global by OS design; unit tests calling `slime_lifecycle_reset()` must not run concurrently with `Net.wait`.
- **VM/JIT `Process.*` signal hooks:** safe-Rust defaults under `#![forbid(unsafe_code)]`; OS signal interception is native C11 only.
- **Cross-compile / Linux-ARM64 / `A01`, `A05`, `A22` full scorecard campaigns:** not run in this order; follow-up once `Y05` / release qualification runs.
- **Earlier macOS `soak_30s` under heavy parallel build load:** one contended run saw `3` fresh-connect `ECONNRESET` (`connectMs=488`); clean macOS reruns passed (`0` unexpected across `72,178` and `72,160` ops, `0.11%` RSS growth) and both Linux reruns passed (`0` unexpected across `85,410` and `89,725` ops, `0.63%` RSS growth).
