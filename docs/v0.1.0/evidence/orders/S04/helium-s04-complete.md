# S04: Native Compact `NetWait`, Zero-Fiber Scope Deadlines, and Nested `TaskSpawn`

- **Branch:** `v0.1.0/fix/helium-s04-complete`
- **Base:** `8e17be57` (`v0.1.0/fix/jan-progress`)
- **Author:** `helium-s04-net`
- **Commits (TDD order):**
  - `2e8652ba` — `test(s04): add failing parity suite for native NetWait, zero-fiber deadlines, and nested TaskSpawn`
  - `fe488375` — `feat(s04): compact native NetWait, fiber-free scope deadlines, and nested TaskSpawn`
  - `8cb9c5ef` — `test(s04): update control tests for zero-fiber deadlines, compact NetWait, and inventory`
  - `72ff2c8f` — `docs(s04): record macOS and E2B Linux evidence for helium-s04-complete`
  - `240d2d04` — `test(S04): add adversarial review tests for helium-s04-complete` (ff-merged verbatim from `origin/v0.1.0/review/helium-s04-complete`)
  - Round-2 commit — `fix(s04): match SLIME_IO_ERR_CLOSED (15) and check heap rbuf malloc in compact NetWait`
- **Environment:**
  - macOS: `Darwin 27.3.0 arm64`, `rustc 1.100.1 (20ddd0171 2026-11-25)`, `Homebrew clang version 23.1.8`, `Python 3.15.3`
  - Linux (E2B `slime-linux-x64-v2`, auto-killed): `Linux 6.1.190+ x86_64`, `cc (Ubuntu 13.3.0-6ubuntu2~24.04.2) 13.3.0`, Clang/LLVM 23

## Summary of Changes

1. **Fiber-free scope deadlines (`slime_task_scope_arm_deadline`)**:
   - Tracks deadline-armed scopes in `pool->dl_scopes` inside `slime_tasks.c` and expires them in `slime_task_pool_fire_expired_timers` (reusing the existing timer poll loop on macOS kqueue, Linux epoll/io_uring/poll, and Windows IOCP/WSAPoll).
   - Removes `@__slime_scope_dl_watch` and the 40-byte heap scope wrapper indirection in `crates/slime-llvm/src/runtime/conc/scope.rs` and `conc.rs`. `TaskScopeNew` inherits the parent task's pool when called inside a running task (`slime_task_scope_create_closed(null)`).
   - Keeps `slime_task_scope_set_dl` unchanged for `runtime/slime-rt-tasks/tests/s07_scope_stat.c`.
   - Updates `closed_deadlock_locked` to treat `e->scope->dl_active` as a live timer so a deadline-armed closed scope is not falsely reported as deadlocked.
2. **Compact `TaskSpawn` inside native coroutines (`slime_task_scope_poll_spawn`)**:
   - Factors shared task creation/admission helpers in `04_pool_scope_api.inc` and adds `slime_task_scope_poll_spawn` (supports unbounded and bounded `max_in_flight` admission, parks the parent on `scope->submitters`, cancels the child scope and returns `0` cleanly if the parent is cancelled including during the post-allocation lock re-acquire window).
   - Lowers `MirIntrinsic::TaskSpawn` inside native compact coroutines without OS fibers, and spills operand locals re-read at resume labels in `plan.rs`.
3. **Compact native `NetWait` (`slime_task_poll_fds`, `slime_task_poll_fds_cancel`, `slime_net_v1_wait_probe`, `slime_cap_net_wait_probe`)**:
   - Adds non-blocking poll-and-probe APIs so `slime-rt-io` stays decoupled from `slime-rt-tasks`, wired together by `@__slime_nwait_poll` and `@__slime_nwait_oc` on non-Windows targets for the 7-arg `NetWait` ABI.
   - Preserves `st_cur_scope` around `run_on_cancel_lifo` so `slime_task_poll_fds_cancel` disarms synchronously during `on_cancel`.
   - Fixes a pre-existing `%slime.Table` indirection bug in both `native_coro.rs` and fiber fallback `conc.rs` (dereferencing `cols[0]` for scalar `u64` handle arrays rather than passing the `cols` pointer table directly).
   - Fixes `close_stream_internal` and `slime_net_v1_listener_close` to invoke `g_cancel_fd_hook(fd)` unconditionally before `close(fd)` so parked compact `NetWait` wakes cleanly instead of hanging on kqueue/epoll.
   - Frees heap-allocated `rbuf` on `NetWait` error/OOM paths and spills `NetWait` operand locals re-read at resume labels in `plan.rs`.
4. **Contracts, amalgamation, bindings, and tests**:
   - Added 6 new contract entries (`slime_task_scope_arm_deadline`, `slime_task_scope_poll_spawn`, `slime_task_poll_fds`, `slime_task_poll_fds_cancel`, `slime_cap_net_wait_probe`, `slime_net_v1_wait_probe`) in `runtime/slime_runtime_contracts.h` and `crates/slime-mir/src/trusted/inventory.tsv` (+ deterministic `.gz`).
   - Added `runtime/slime-rt-tasks/tests/s04_complete_apis.c`, `runtime/slime-rt-io/tests/s04_complete_net_probe.c`, and `crates/slime-llvm/tests/s04_complete_parity.rs` (including concurrent stream `close()` while parked).
   - Updated control tests in `8cb9c5ef`: `s04_native_parity.rs`, `s04_native_heap_frames.rs`, `s04_review_birch_adversarial.rs`, and `crates/slime-mir/tests/c01_trusted_inventory.rs` (`810 -> 820`, accounting for 4 pre-existing rows on `8e17be57` plus 6 added here).

## Before / After (`s04_complete_parity`)

- **Before (`2e8652ba` on `8e17be57`):** `1 passed` (`native_compact_chan_recv_control`), `3 failed` (`native_scope_deadline_uses_zero_fibers` emitted `@__slime_scope_dl_watch`; `native_task_spawn_inside_compact_coro_uses_zero_fibers` used fibers; `native_net_wait_uses_compact_frames` used fibers and failed `kind == 1 && rcnt == 1`).
- **After (`fe488375` + `8cb9c5ef`):** `4 passed; 0 failed` under `-fsanitize=address,undefined` with `st.reserved_bytes == st.approx_bytes && st.fiber_cache_count == 0`, zero `@__slime_scope_dl_watch`, zero `slime_task_scope_spawn_fiber`, and Case 5 concurrent `close()` returning `kind == 3` without hanging.

## Verification Commands & Results

```sh
python3 -B runtime/tools/amalgamate.py --write
python3 -B runtime/contracts/gen_slime_binding.py --check
python3 -B runtime/contracts/check_contracts.py
python3 -B docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
```

- `Slime binding fresh: 718 functions`
- `contracts OK: 720 exported functions across 11 services; slime-rt-c 4151 / 8000 lines; ownership/errors/threads complete; C declarations compile; amalgamations, Slime binding, inventory and wrappers fresh`
- Runtime line ratchet: `core=4151/4151`, `full=46381/46397` (`headroom=16`)
- `swarm.py verify --against origin/v0.1.0/integration`: `Nothing was dropped or reworded since origin/v0.1.0/integration.`

### macOS ARM64 Rust & Clippy

```sh
cargo test --locked --offline -p slime-llvm \
  --test s04_complete_parity --test s04_native_parity --test s04_native_heap_frames \
  --test s04_review_birch_adversarial --test s04_wasm_heap_frames \
  --test s07_wasm_select_park --test t12b_concurrency_llvm
cargo test --locked --offline -p slime-cranelift --test s04_review_nested_chain
cargo test --locked --offline -p slime-mir --test c01_trusted_inventory
cargo clippy --locked --offline --no-deps -p slime-llvm --all-targets -- -D warnings
```

- `s04_complete_parity`: **4/4 passed** (`0.94s`)
- `s04_native_heap_frames`: **4/4 passed** (`0.90s`)
- `s04_native_parity`: **5/5 passed** (`0.97s`)
- `s04_review_birch_adversarial`: **3/3 passed** (`0.30s`)
- `s04_wasm_heap_frames`: **7/7 passed** (`0.41s`)
- `s07_wasm_select_park`: **1/1 passed** (`0.45s`)
- `t12b_concurrency_llvm`: **3/3 passed** (`2.22s`)
- `slime-cranelift::s04_review_nested_chain`: **1/1 passed** (`0.05s`)
- `slime-mir::c01_trusted_inventory`: **5/5 passed** (`0.02s`)
- `slime-mir::c01_review_trusted_inventory_adversarial`: **4/4 passed** (`1.66s`)
- `cargo clippy --locked --offline --no-deps -p slime-llvm --all-targets -- -D warnings`: **0 warnings, 0 errors**

### macOS ARM64 C Runtime Tests (`-fsanitize=address,undefined`)

- `s04_complete_apis.c` (`-Wall -Wextra -Werror`): **PASS** (`S04_COMPLETE_APIS_OK`)
- `s04_complete_net_probe.c` (`-Wall -Wextra -Werror`): **PASS** (`S04_COMPLETE_NET_PROBE_OK`)
- `s04_native_coro_apis.c`, `s04_scale_suite.c`, `s04_review_helium_native_coro.c`, `s04_review_timer_race.c`, `s07_scope_stat.c`, `test_slime_tasks.c`, `test_slime_tasks_io.c`, `test_slime_tasks_lifetime.c`: **ALL PASS**
- `s03_review_wait_close_hang.c`, `s04_review_net_adversarial.c`, `test_net_wait_tasks.c`: **ALL PASS**

### E2B Linux x86-64 (`slime-linux-x64-v2`, auto-killed)

- Sandbox `ilg139u122g78ekqfmw0a`: `E2B_EXIT=0`, `E2B_KILLED=ilg139u122g78ekqfmw0a`
- ASan+LSan+UBSan (`detect_leaks=1:halt_on_error=1`, `-Wall -Wextra -Werror` on `slime-rt-tasks` tests): `s04_complete_apis`, `s04_native_coro_apis`, `s04_review_helium_native_coro`, `s07_scope_stat`, `s04_complete_net_probe`, `s03_review_wait_close_hang`, `test_net_wait_tasks` — **7/7 PASS**
- TSan (`halt_on_error=1:second_deadlock_stack=1`): same **7/7 PASS**
- Linux IO driver matrix (`s04_complete_apis`): `epoll` **PASS**, `poll` **PASS**, `io_uring` **PASS**

## Runtime Object Size Impact (`clang -O2 -c`, macOS ARM64, vs `8e17be57`)

| Object | Base `8e17be57` | Current | Delta | `__TEXT` base → cur |
| --- | ---: | ---: | ---: | ---: |
| `slime_tasks.o` | `88,768 B` | `93,640 B` | `+4,872 B` | `56,738 → 60,214 B` |
| `slime_net_v1.o` | `42,664 B` | `45,088 B` | `+2,424 B` | `27,835 → 29,819 B` |
| `slime_cap_net.o` | `7,848 B` | `8,280 B` | `+432 B` | `2,264 → 2,492 B` |

*(No `cdc18ee3` full-compiler release binary comparison was run in this targeted branch.)*

## Still Open

- **Unpinned `close()` micro-window:** `slime_net_v1_wait_probe` releases slot locks before `slime_task_poll_fds` attaches the fd so handles are not pinned across arbitrary coroutine suspensions. A `close()` executing strictly between `wait_probe` unlocking and `io_attach_wait_locked` attaching (after `ch(fd)` ran and before OS `close(fd)` completes) is the same theoretical window `slime_net_v1_wait` avoids via `net_waiter_t`; post-attach `close()` is fixed and verified by Case 5.
- **Windows compact `NetWait`:** `plan.rs` keeps `NetWait` on the fiber path when targeting Windows (`!options.native_triple.contains("windows")`); fiber-free `slime_task_scope_arm_deadline` already integrates with `win_poll_channels`.
- **Campaign-level S04 items:** `100k` real sockets scale run, `1M`-task sanitizer run, full `cdc18ee3` release binary size/speed comparison, Windows CI proof, and full `tools/ci.sh`.

## Round-2 Review Fix (`240d2d04` → round 2)

Independent review (`helium-rev-s04-complete`, `s04_review_helium_complete.rs`) caught:
1. **Blocking:** `@__slime_nwait_poll` compared `slime_cap_net_wait_probe` against `2` (`SLIME_IO_ERR_ALREADY_EXISTS`) instead of `15` (`SLIME_IO_ERR_CLOSED`) at `native_coro.rs:243,285`, causing `compact_net_wait_closing_listener_must_return_promptly` to stall until the deadline (`1502 ms`). Fixed both comparisons to `15`.
2. **Hardening:** added a NULL check on `malloc` in `SuspendKind::NetWait` (`alloc_rb`, `clen > 128`) that disarms `nw_slot` and calls `@__slime_nwait_oc` before trapping `OutOfMemory` cleanly instead of passing `out_ready_indices = NULL`.

Re-verification (macOS ARM64, ASan+UBSan, `s04_review_helium_complete.rs` untouched):
- `s04_review_helium_complete`: **3/3 passed** (`0.96s`)
- `s04_complete_parity`: **4/4 passed** (`2.13s`)
- `s04_native_parity`: **5/5 passed** (`0.93s`)
- `cargo clippy --locked --offline --no-deps -p slime-llvm --all-targets -- -D warnings`: **0 warnings, 0 errors**

Remaining non-blocking reviewer notes: `switch i32 %wrc, label %ret_to` in `@__slime_nwait_poll` maps `slime_task_poll_fds` errors (`-1`) / unsupported (`1`) to `SLIME_WAIT_TIME_UP (3)`; `s04_complete_parity.rs` runs macOS ASan with `detect_leaks=0`.
