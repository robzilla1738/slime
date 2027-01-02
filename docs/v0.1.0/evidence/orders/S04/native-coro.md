# S04 Native LLVM Compact Coroutine Parity

- **Branch:** `v0.1.0/fix/helium-s04-native` (base: `ff3f0ad0`)
- **Commits:**
  - `4196c98b` — `test(s04): add failing native coroutine parity suite (discard, select, scope join/run)`
  - `50818def` — `feat(s04,rt-tasks,llvm): compact native coroutines for discard, select, and scope join/run`
  - `a69c67cc` — `test(s04): switch fiber-fallback controls from ChanSelectWait to NetWait`
  - evidence commit: this file (added in HEAD on this branch)
- **Author:** `helium-s04-net`
- **No nerfs:** `FULL_RUNTIME_RATCHET_LINES = 46_397` untouched (`46,392 / 46,397`, `5` lines headroom), no limits loosened, no tests skipped or weakened (`s04_native_heap_frames.rs` and `s04_review_birch_adversarial.rs` kept identical fiber-fallback assertions by switching the representative non-pollable intrinsic from newly pollable `ChanSelectWait` to still-fiber-only `NetWait` in separate commit `a69c67cc`).

## Environment

- **macOS host:** macOS `27.3.1` (`26C91`), `arm64`, `rustc 1.100.1 (20ddd0171 2026-11-25)`, Homebrew `clang 23.1.8`
- **Linux x86-64 E2B (`slime-linux-x64-v2`, auto-killed `i6h9twvw8r4kcg6hkunzb`):** `Linux e2b.local 6.1.190+ #1 SMP PREEMPT_DYNAMIC x86_64`, Ubuntu `clang 23.1.8`

## Summary of Changes

1. **Guarded compact spawn (`discard` + `on_cancel`, zero OS fibers):**
   - Added `slime_task_scope_spawn_guarded` in `runtime/slime-rt-tasks/` reusing `task_scope_spawn_internal(..., false, discard)`.
   - Removed `discard: None` guards in `crates/slime-llvm/src/calls/wasm_coro/plan.rs`, `native_coro.rs`, `runtime/conc.rs`, and `runtime/conc/scope.rs`.
   - Admitted tasks run `discard` once on pre-start cancel, `on_cancel` once on post-start cancel, never both, and neither on admission rejection or normal completion.
2. **Compact `ChanSelectWait`:**
   - Added watch-only `st_sel_waiter_t` list on `slime_chan_t`, `slime_chan_poll_select` (`SLIME_CHAN_PENDING = -5`), and `slime_chan_select_disarm` in `runtime/slime-rt-tasks/`.
   - Wakes select waiters from `chan_signal_wake_locked`, expires timed select waiters in `chan_expire_waiters_and_min`, and registers `@__slime_nsel_oc` on the task frame so cancelled/trapped tasks disarm all channels before `join_all` returns.
   - Deduplicates repeated channel pointers (`[c0, c0]`) without leaks or double frees.
3. **Compact `TaskScopeJoin` (including deadline-wrapped scopes) and `TaskScopeRun`:**
   - Added `bool heap` to `st_scope_waiter_t`, `slime_task_scope_t *waiting_scope` to `st_task_entry_t`, and `slime_task_scope_poll_join` (`SLIME_SCOPE_PENDING = -1`).
   - Added non-blocking cancel-drain in `run_one_task` so a cancelled compact parent cancels `waiting_scope` and stays parked until `remaining == 0` before running LIFO `on_cancel` and freeing its frame (preventing premature free/UAF).
   - Made `slime_task_scope_create_closed(NULL)` resolve `st_cur_scope->pool` when called inside a running task so `TaskScopeRun` spawns child tasks on the parent task's own pool (fixing cross-pool wakeup hangs on custom pools while preserving `NULL` return outside tasks).
   - Lowered `TaskScopeJoin` (both direct and `module_uses_task_deadlines` watcher-scope phase) and `TaskScopeRun` (with per-site `@__slime_nsrun_oc_*` LIFO unwind helper and frame-resident `sctx`) in `crates/slime-llvm/src/calls/native_coro.rs`.
4. **Runtime contracts & line ratchet:**
   - Added `SLIME_RT_CONTRACT` entries for all 4 new C APIs in `runtime/slime_runtime_contracts.h`, regenerated `runtime/slime-rt-bindings/src/lib.slime` (`712` functions), and re-amalgamated `runtime/slime-rt-tasks/slime_tasks.c`.
   - Reclaimed duplicated code cleanly in `03_scheduler_workgroups.inc` (shared `publish_wakes_queue_locked` / `pool_notify_pref_locked`), `04_pool_scope_api.inc` (`scope_status_locked`), `05a_channels_queue_wait.inc` (`st_wait_buf_grow`, `chan_set_waiter_dl_locked`, `chan_pop_ring_promote_locked`), and `05b_channels_ops_close.inc` so `full_lines = 46,392` stays `5` lines under `FULL_RUNTIME_RATCHET_LINES = 46,397`.

## Before vs After

Baseline TDD run on `ff3f0ad0` (`4196c98b`):

```sh
cargo test --locked --offline -p slime-llvm --test s04_native_parity -- --nocapture
```

- `native_net_wait_control_stays_on_fiber`: **PASS** (control)
- `native_discard_and_on_cancel_use_compact_frames_and_run_exactly_once`: **FAIL** (`st.reserved_bytes == 0`, fell back to fiber)
- `native_chan_select_wait_uses_compact_frames`: **FAIL** (`atomic_load(&cn_hits) == 1`, fell back to fiber and returned `SLIME_POLL_COMPLETED` instead of `SLIME_POLL_CANCELLED`)
- `native_task_scope_join_and_run_use_compact_frames`: **FAIL** (`cc=1 parent_ok=1 rc=0`, fell back to fiber and skipped `parent_cancel`)

After (`50818def` + `a69c67cc`):

```sh
python3 -B runtime/tools/amalgamate.py --check
python3 -B runtime/contracts/gen_slime_binding.py --check
cargo test --locked --offline -p slime-llvm --test s04_native_parity --test s04_native_heap_frames --test s04_review_birch_adversarial --test s04_wasm_heap_frames --test s07_wasm_select_park --test t12b_concurrency_llvm
cargo clippy --locked --offline -p slime-llvm --all-targets -- -D warnings
python3 -B docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
```

- `runtime amalgamations fresh: 10 files`
- `Slime binding fresh: 712 functions`
- `s04_native_heap_frames`: **4/4 pass** (`2.27s`; `100k`: `426 B/task`, `10k`: `429 B/task` observed prior to final control edit)
- `s04_native_parity`: **5/5 pass** (`2.08s`, incl. `native_deadline_wrapped_scope_join_uses_compact_frames`, zero fiber stacks on non-deadline paths)
- `s04_review_birch_adversarial`: **3/3 pass** (`1.14s`)
- `s04_wasm_heap_frames`: **7/7 pass** (`2.42s`)
- `s07_wasm_select_park`: **1/1 pass** (`0.88s`)
- `t12b_concurrency_llvm`: **3/3 pass** (`3.94s`)
- `cargo clippy --locked --offline -p slime-llvm --all-targets -- -D warnings`: **exit 0** (0 warnings)
- `swarm.py verify --against origin/v0.1.0/integration`: **PASS**

### C Runtime Tests (macOS ARM64 ASan+UBSan, Linux x86-64 E2B ASan+LSan+UBSan & TSan)

macOS ARM64 (`-Wall -Wextra -Werror` on `s04_native_coro_apis.c`, `ASAN_OPTIONS=halt_on_error=1 UBSAN_OPTIONS=halt_on_error=1`):

```sh
clang -std=c11 -O1 -g -pthread -fsanitize=address,undefined -fno-omit-frame-pointer -Wall -Wextra -Werror \
  -Iruntime/slime-rt-tasks -Iruntime/slime-rt-c \
  runtime/slime-rt-tasks/tests/s04_native_coro_apis.c runtime/slime-rt-tasks/slime_tasks.c runtime/slime-rt-c/slime_rt.c -o "$T/api"
```

- All **11/11** `slime-rt-tasks` tests passed (`s04_native_coro_apis`, `test_slime_tasks_queue`, `test_slime_tasks_nested`, `s03_cancel_blk_waiters`, `s04_scale_suite`, `r09_compact_waits`, `r09_limits`, `s04_review_timer_race`, `s07_scope_stat`, `test_slime_tasks`, `test_slime_tasks_v007`).
- macOS `100k parked`: `approx_bytes=23448576 (22.36 MiB), rss_delta=66.45 MiB`.

E2B Linux x86-64 (`slime-linux-x64-v2`, `6.1.190+`, `clang 23.1.8`, auto-killed `i6h9twvw8r4kcg6hkunzb`):

```sh
ASAN_OPTIONS=detect_leaks=1:halt_on_error=1 UBSAN_OPTIONS=halt_on_error=1:print_stacktrace=1 "/tmp/out_asan/$name"
TSAN_OPTIONS=halt_on_error=1:second_deadlock_stack=1 "/tmp/out_tsan/$name"
```

- **ASan+LSan+UBSan (`detect_leaks=1`):** **11/11 pass** (`E2B_EXIT=0`, `100k parked`: `approx_bytes=23448576 (22.36 MiB), rss_delta=68.30 MiB`).
- **TSan (`halt_on_error=1:second_deadlock_stack=1`):** **6/6 pass** (`s04_native_coro_apis`, `test_slime_tasks_queue`, `test_slime_tasks_nested`, `s03_cancel_blk_waiters`, `r09_limits`, `s04_review_timer_race`).

### Costs & Line Ratchet

- Dev `libslime_llvm-067ffb9f7ee860cd.rlib`: `20,657,992 B` -> **`20,809,680 B`** (`+151,688 B`, **`+0.734%`**, `< +1.0%`)
- Runtime C lines (`check_contracts.py` metric): `46,397` -> **`46,392`** (`-5` lines vs `FULL_RUNTIME_RATCHET_LINES = 46,397`)

## Remaining Open Items

- **`NetWait` compact native lowering:** `slime_cap_net_wait` / `slime_net_v1_wait` live in `runtime/slime-rt-io/` (outside this slice's write scope) and remain fiber-only until a pollable step API is added there.
- **Deadline watcher fiber:** `TaskScopeSetDeadline` (`runtime/conc/scope.rs:329`) still spawns one fiber running `slime_chan_recv_wait_blocking` while the joining parent and child scopes poll compactly.
- **`TaskSpawn` inside a compact coroutine:** remains on fibers so bounded admission (`max_in_flight`) keeps blocking cleanly in `scope_wait_locked`.
- **Trusted inventory entries:** `check_contracts.py` reports 4 missing rows in `crates/slime-mir/src/trusted/inventory.tsv` for the 4 new `slime-rt-tasks` APIs (`slime_chan_poll_select`, `slime_chan_select_disarm`, `slime_task_scope_poll_join`, `slime_task_scope_spawn_guarded`) plus the pre-existing stale `crates/slime-mir/src/trusted/inventory.tsv.gz` (handled separately in `helium-prov-perf` to avoid merge conflict).
- **Broader S04 campaign items:** `100k` real sockets, `1M`-task sanitizer run, Windows/Linux native LLVM E2B `cargo test` run, and qualified release binary comparison against `cdc18ee3`.
