# Compact JIT continuation frames for `NetWait`

- **Branch:** `v0.1.0/fix/helium-s04-net`
- **Base commit:** `63495054` (`origin/v0.1.0/fix/jan-progress`)
- **Proof-first commit:** `fed530f7` (`crates/slime-cranelift/tests/s04_net_wait.rs`)
- **Implementation commit:** `4ca21be9` (`6` files in `crates/slime-cranelift/src/`, zero `unsafe`, zero `runtime/` edits)
- **Machine & tools:** macOS `27.3.1` (`26C91`) `arm64`, `rustc 1.100.1 (20ddd0171 2026-11-25)`, Homebrew `clang 23.1.8`

## Root-Cause Changes

1. **Non-blocking task-waking poller handle (`crates/slime-cranelift/src/net_wait.rs`):**
   - Added `NetPoller::start_task(fds, deadline_ns, task)`, `WaitHandle::take_result()`, and `WaitHandle::unregister()` sharing `unregister_waiter` with `NetPoller::unregister`.
2. **Compact `NetWait` poll helper & shared logic (`crates/slime-cranelift/src/conc/channels.rs`):**
   - Extracted shared `read_u64_ref`, `read_net_wait_args`, `try_recv_net_chan`, `try_accept_net_listener`, `probe_net_streams`, and `push_net_ready_indices` used by both fiber/blocking `rt_net_wait` and compact `rt_coro_poll_net_wait`.
   - Added `PendingNetWait` stored in `PendingWait::Net(Box<PendingNetWait>)`; its `Drop` cancels any retry timer, unregisters the `NetPoller` handle, and removes the `WaitNotify::net_waiters` entry on completion, trap, cancellation, or discard.
   - Re-checks channel state, cancellation, and immediate poller outcome after registering `NetPoller::start_task`, and re-checks channel state and cancellation after arming the `500 us` timer fallback used when no Unix descriptor poll plan is available.
3. **Planner, runtime registration, and frame-resume argument bug (`crates/slime-cranelift/src/conc/coro.rs`, `imports.rs`, `runtime.rs`, `calls/terminator.rs`):**
   - Added `CoroSuspendKind::NetWait`, `PendingWait::Net`, `Helper::CoroPollNetWait`, and `slime_rt_coro_poll_net_wait`; included `NetWait` in `is_pollable_wait_intrinsic`, `collect_suspend_blocks`, and resume-argument frame spilling.
   - Fixed a latent bug in `lower_coro_call_term`: `eval_operand_scalar` zeroes `Operand::Move` slots on first evaluation, which cleared spilled `&`/`&mut` arguments (such as `conns_ref`, `out_stream`, `out_ready`, and `out_msg`, emitted as `Operand::Move` by `lower_net_wait`) to `0x0` before resume polls. `emit_poll` now reads re-evaluated poll operands via `Operand::Copy` while keeping consumed `ChanSendWait` value argument `args[1]` on `!is_resume` evaluation.

## Verification Commands & Results

```sh
export PATH="/opt/homebrew/opt/rustup/bin:/opt/homebrew/opt/llvm@23/bin:/opt/homebrew/opt/lld@23/bin:$PATH"
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2
cargo test --locked --offline -p slime-cranelift --test s04_net_wait -- --test-threads=1
cargo test --locked --offline -p slime-cranelift --test s04_net_wait --test s04_array_select --test s04_direct_lock --test s04_discard --test s04_jit_heap_frames --test s04_lock_callback --test s04_nested --test s04_review_aspen_jit_coro_adversarial --test s04_review_discard_boundaries --test s04_review_jan_select --test s04_review_january_reacquire --test s04_review_leaf_chain --test s04_review_nested_chain --test t12b_concurrency_jit -- --test-threads=1
cargo test --locked --offline -p slime-cranelift --lib conc::
cargo clippy --locked --offline -p slime-cranelift --all-targets -- -D warnings
git diff --check
find "$CARGO_TARGET_DIR/debug" -name 'libslime_cranelift*.rlib' -exec wc -c {} +
```

- **Before (`fed530f7` on `63495054`):** `s04_net_wait` `1 passed; 8 failed` (`0.40s`). Control `net_wait_verify_mode_control_uses_fiber` passed (`coro=0, fiber=2, live=0`); all 8 compact-frame proof cases returned the expected runtime result or status and failed solely on `coro_spawned_count()` (`0` instead of `1`/`3`, `1` instead of `2`, `16` instead of `32`).
- **After (`4ca21be9`):**
  - `s04_net_wait`: **9/9 PASS** (`0.40s`) — channel wake (`coro=2, fiber=0, live=0`), nested helper (`coro=2, fiber=0, live=0`), scripted timer fallback (`coro=1, fiber=0, live=0`), real loopback `TcpListener` accept (`coro=1, fiber=0, live=0`), real loopback `TcpStream` readiness (`coro=1, fiber=0, live=0`), real TCP deadline timeout (`coro=1, fiber=0, live=0`), 16 concurrent channel-vs-real-socket waiters (`coro=32, fiber=0, live=0`), bounded `running: 1` cancel+discard (`I32(17)`, hooks `["1", "2", "2"]`, `coro=3, fiber=0, live=0`), and `--jit-verify` fiber control (`coro=0, fiber=2, live=0`).
  - Existing Cranelift S04 & concurrency suites: `s04_array_select` **2/2**, `s04_direct_lock` **2/2**, `s04_discard` **1/1**, `s04_jit_heap_frames` **3/3**, `s04_lock_callback` **4/4**, `s04_nested` **4/4**, `s04_review_aspen_jit_coro_adversarial` **4/4**, `s04_review_discard_boundaries` **2/2**, `s04_review_jan_select` **1/1**, `s04_review_january_reacquire` **1/1**, `s04_review_leaf_chain` **1/1**, `s04_review_nested_chain` **1/1**, `t12b_concurrency_jit` **3/3**, `conc::` unit tests (including `net_park_tests`) **10/10** — all PASS.
  - `cargo clippy --locked --offline -p slime-cranelift --all-targets -- -D warnings`: exit `0` (0 warnings, 0 errors).
  - `git diff --check`: exit `0`.
- **Diagnostic development archive size:** `libslime_cranelift-8c6f09f463bacc93.rlib` `14,826,296 B` -> `14,895,152 B` (`+68,856 B`, `+0.464%`; unoptimized dev diagnostic only, not a qualified release size comparison).

## Remaining Open S04 Items

- **Native LLVM (`crates/slime-llvm/src/calls/native_coro.rs`):** `discard` hooks still fall back because `slime_task_scope_spawn` has no `discard` callback (only `slime_task_scope_spawn_fiber_guarded` does); `ChanSelectWait`, `TaskScopeJoin`, `TaskScopeRun`, `TaskSpawn`, and `NetWait` still use fibers on native because `slime-rt-io` exposes `@slime_cap_net_wait` as a blocking/fiber call rather than a pollable step helper.
- **Cranelift JIT intentional safety fallbacks:** unbounded scalar-pointer `ChanSelectWait`, indirect calls, `extern_c`, `ParForReduce`, `CapabilityCall`, `--jit-verify`, and hot-swapped epochs keep OS fiber fallback.
- **VM:** already executes `NetWait` via compact `WaitPayload::NetWait(Box<NetWaitArgs>)` with zero OS fibers.
- **Freestanding Wasm32 (`wasm_coro.rs`):** zero-import target has no host sockets (`NetWait` unavailable on `--target web`).
- **External / scale / sanitizer proof:** Linux x86-64 `s04_net_wait` run, `100,000`-socket multi-host test, `1M`-task sanitizer run, and release `ci_perf_guard.py` comparison remain open.
