# R09 — Admit the next JIT child immediately (blocked before full submission)

**Agent:** cedar  
**Base:** `v0.1.0/integration` at `be386d0b9dade3ce6c16d885163c08ee14a66008`  
**Work branch:** `v0.1.0/work/R09-admit-the-next-jit-child-immediately`  
**Failing regression commit:** `4bdb6e480659a6f7804710db2dcf02b58328b07e`  
**Implementation commits:** `008bdfd3`, `e6c6556ddba27509dc5627d3eb51b361d98e66ec`

## Machine and tools

- macOS 27.3 ARM64, Rust 1.99.1, Cargo 1.99.1, LLVM/Clang/LLD 23.1.8,
  Apple Clang 21.0.0, Node 25.6.1, Python 3.14.6.
- Shared swarm host; wall-clock bounds are deliberately generous.

## Completed in this branch

`crates/slime-cranelift/src/conc.rs`:

- Replaced full-batch execution (`run_tasks_on_pool` / `run_batch_with_host_inputs`) with one
  persistent live `TaskScope` per JIT scope. Every `rt_task_spawn` admits its child immediately;
  when `max` is reached, the spawn waits for a freed slot and admits the next child immediately.
- Per-child state owns output capture, cleanup function, inherited snapshot inputs/capabilities
  and a `TaskWaitSlot`. Join waits for all live children, joins the scheduler scope, captures
  output in spawn order, runs cleanup callbacks in reverse spawn order once on failure, and
  returns the first trap code.
- Child inputs use copy-on-write shared buffer storage (`Buffer::share_for_scope` /
  `AlignedBuf::shared_clone` in `buffer.rs` and `trampoline.rs`), so parent hosts keep working
  on their own buffers while children read borrowed views without copying payload bytes.
- Deadlock diagnosis for JIT scopes: per-task wait records plus
  `TaskPool::all_nonterminal_tasks_parked_except` (`crates/slime-tasks/src/scheduler.rs`) detect
  when every admitted task is parked with no timer or socket pending and the root caller is
  waiting (slot or join). It cancels all live tasks, waits for cleanup, and traps with a report
  naming each task and its wait.
- JIT support for a separate tagged running-at-once limit (`RUNNING_LIMIT_TAG`): counts
  non-parked active child slices, releases a slot when a fiber parks, and reacquires before
  resuming. Verified in scratch with the internal `__slime_tasks(..., max: TAG|1)` encoding:
  receiver-park/sender-refill prints `41`; two CPU-bound children report peak active `1`.
  Public `tasks(..., running: N)` syntax and native running gate are not wired yet (see blocker).

## Before the fix (failing control)

On failing regression commit `4bdb6e48` (base `be386d0b`):

```sh
cargo test --locked -p slime-cli --test r09_task_admission -- --test-threads=1
```

Observed: 0 passed, 4 failed:

- `deadline max=2 jit` printed `1` instead of `42` (deadline 250ms, elapsed 331ms).
- `nested jit` timed out (4s watchdog).
- `true deadlock jit` timed out (4s watchdog).
- `true deadlock native` timed out (4s watchdog).

Direct CLI baseline at base for the audit reproductions:

| Case | Backend | Result |
| --- | --- | --- |
| `refill.slime` (max 2, 1s deadline) | JIT | `1` |
| `control.slime` (max 3) | JIT | `42` |
| `forever.slime` (max 2, no deadline) | JIT | watchdog at 3s |
| `controlforever.slime` (max 3) | JIT | `42` |
| `refill.slime` | native | `42` |
| `deadlock1.slime` (max 1) | JIT / native | hang |

## After the fix (what passes now)

- `cargo test --locked -p slime-cli --test r09_task_admission -- --test-threads=1`
  JIT assertions pass: refill max 2 and 3 with 250ms deadline and without deadline all print
  `42`; nested slot-release progress prints `42`; deadline waiter cancels without waiting 10s;
  failed sibling cancellation completes instead of hanging; nested bounded scopes print `93`;
  JIT spawn output order is `first\nsecond\nthird\n`; JIT deadlock cases report
  `task #N waits for ...` and exit nonzero. Native deadlock cases still fail because the native
  runtime file is locked (see blocker).
- Manual JIT sweep over slots 1..6 for pipeline, refill, fan-in and all-receivers graphs:
  finishable slot counts print `7`/`42`/`15`/`15`, deadlocking slot counts report tasks and waits
  and exit nonzero, none hang.
- `cargo test --locked -p slime-cranelift` — all tests pass (19 unit, 15 differential, plus
  concurrency, jit_verify, live_inputs, t10/t12b/t13/t15/t18).
- `cargo test --locked -p slime-tasks` — all 19 tests pass including 100k parked tasks,
  randomized channel/lock stress and new `r09_parked_query`.
- `cargo test --locked -p slime-cli --test fix_spawn_jit_chan --test task_trap_replay --
  --test-threads=1` — all pass (inherited capabilities, Net+Chan round trip, output capture,
  trap replay).
- `cargo test --locked -p slime-cli --test contracts_v007_sync
  chan_v007_wait_progress_and_non_scalar_payloads` — passes.
- `cargo clippy --locked -p slime-cranelift --lib --no-deps -- -D warnings` — clean.
- Loop-of-1000 spawns at `max:2` prints `1000` on JIT and native; failed loop sibling exits
  nonzero without hanging on both.

## Blocker: cannot complete native half or language plumbing while other orders hold files

`swarm.py renew R09 --agent cedar --writes ...` refuses every required path:

- `runtime/slime-rt-tasks/slime_tasks.c` and `.h`, `crates/slime-llvm/src/conc.rs` are held by
  **R08 (iris)**. Native true-deadlock reporting and the native running-limit gate require
  scheduler edits there; no allowed file can hook native task parking.
- `crates/slime-llvm/src/driver.rs` (alternative staging path for native runtime) is held by
  **R15 (pine)**.
- `crates/slime-syntax/src` (`parser.rs`/`format.rs`) is held by **R17 (jade)** in review.
- `crates/slime-lower/src/mir_lower.rs` is held by **R05 (dawn)**.
- `crates/slime-check/src/checker.rs` is held by **R03 (grove)** in review.

Consequently the public `tasks(max: N, running: M)` syntax, native running limit and native
deadlock report remain unimplemented; the committed `r09_task_admission` and `r09_task_graphs`
suites include failing native deadlock assertions as the required proof and are not weakened.
