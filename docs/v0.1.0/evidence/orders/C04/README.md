# C04 Evidence — Contain a failure to the task that failed

- **Work order:** C04 (`docs/v0.1.0/work/C04.md`)
- **Branch:** `v0.1.0/work/C04-contain-a-failure-to-the-task-that-faile`
- **Start base:** `298ecf592e9aa420120437535fa36504b038c572`; merged `origin/v0.1.0/integration` at `6194d74f724949665f67fe3d9f611d8c4ead8ce6` (after `B03` released `crates/slime-mir/src/lib.rs`).
- **Applicable scorecard rows:** `A01`, `A05`, `A22` (stricter inherited limits preserved; full multi-hour endurance/hardware rows remain separate campaigns)
- **Runtime C contract impact:** `runtime/slime-rt-tasks/`, `runtime/slime-rt-c/`, `runtime/slime-rt-record/`, `runtime/slime-rt-store/`, and `runtime/contracts/check_contracts.py` are untouched (`slime-rt-c` remains `4151 / 8000`).

## Environment

- **Build & test host:** Linux x86-64 (`boat.dev` sandbox `bx_ysp6rzbp`, Ubuntu `24.04`, isolated scratch copy outside the shared repo tree; sandbox kept alive for reuse per pool rules; `/usr/lib/llvm-23/bin` placed first on `PATH` for `wasm-ld-23`).
- **Toolchain:** `rustc 1.101.0 (4fe83d837 2026-12-22)`, `Ubuntu clang version 23.1.8`, `node v24.22.1`.
- **Host constraint:** Zero local macOS builds were executed during this order (macOS ARM64/x86-64, Windows x86-64, and Linux ARM64 validation are deferred to CI/cross-OS runs).

## Changes

1. **Shared containment model (`crates/slime-mir/src/containment/mod.rs`, `crates/slime-mir/src/lib.rs`):**
   - Exported `pub mod containment;` in `crates/slime-mir/src/lib.rs` (`+1` line after `B03` merged at `6194d74f`).
   - Added `ContainmentPolicy` (`IsolateTask`, `CancelSiblings`, `ProcessExit`, `BareMetalAbort`), `BareMetalTrapPolicy`, `TrapKind`, `CleanupTrapInfo`, `LockPoisonError`, `TaskFailureError`, `ContainmentReport`, `resolve_trap_location`, `main_exit_code`, and `format_main_trap_message`.
2. **Rust task containment & lock poisoning (`crates/slime-tasks/`):**
   - Added `#![forbid(unsafe_code)]` module `crates/slime-tasks/src/containment/mod.rs` (`TrapKind`, `LockPoisonInfo`, `CleanupTrapInfo`, `TaskFailureError`, `TaskOutcome`, `TaskGuardState`, `IsolatedTaskCtx`, `IsolatedHandle`, `run_isolated_task`, `IsolatedScope`), keeping `slime-tasks`'s dependency graph unchanged (only `slime-io`).
   - Added `TaskError::LockPoisoned(LockPoisonInfo)` in `crates/slime-tasks/src/frame.rs`.
   - Added `poisoned: Option<LockPoisonInfo>`, `is_poisoned`, `clear_poison`, `poll_acquire_checked`, and `release_poisoned` (wakes all waiters so none hang) in `crates/slime-tasks/src/sync.rs`.
   - Preserved structured `TaskScope` sibling-cancellation semantics (`s01_reference`, `s07_proof_first`, `tasks_suite`).
   - Exported containment types in `crates/slime-tasks/src/lib.rs`.
   - Boxed `TaskFailureError` on `TaskOutcome::Failed`, `CleanupCallback`, `with_lock`, `run_isolated_task`, and `IsolatedScope::spawn` (`clippy::result_large_err`).
3. **VM containment (`crates/slime-vm/`):**
   - Added `poisoned_locks: HashMap<u64, LockPoisonError>` on `Vm` (`crates/slime-vm/src/vm.rs`) without altering `VmLock` or snapshot layout.
   - Checked `poisoned_locks` on `LockAcquire`/`LockWith` and cleared on `LockDrop` (`crates/slime-vm/src/conc/intrinsics.rs`).
   - Added `unwind_task_locks_with_poison` in `crates/slime-vm/src/conc/scheduler.rs` (marks locks poisoned, restores `heap_cells`, wakes all live waiters via `WaitOutcome::LockGranted`, and checks poison on park/resume).
   - Added `crates/slime-vm/src/containment.rs` (`VmIsolatedTask`, `VmTaskOutcome`, `run_isolated_tasks`, `Vm::lock_poison_info`, `Vm::clear_lock_poison`).
4. **Cranelift JIT containment (`crates/slime-cranelift/`):**
   - Updated `lock_acquire` (`crates/slime-cranelift/src/conc.rs`) to use `poll_acquire_checked` and record poison diagnostics.
   - Updated `rt_lock_with` (`crates/slime-cranelift/src/conc/locks.rs`) to restore payload and call `release_poisoned` when `status != 0`.
   - Added `crates/slime-cranelift/src/containment.rs` (`JitIsolatedTask`, `JitTaskOutcome`, `run_isolated_jit_tasks`).
5. **LLVM native & Wasm32 containment (`crates/slime-llvm/` & `runtime/slime-rt-web/slime_host.mjs`):**
   - Added `crates/slime-llvm/src/containment.rs` (`native_containment_shim_c(uses_trap_site, include_task_runtime)`):
     - Emits only the slim `main` trampoline when `!include_task_runtime` (`0` bytes growth on non-task binaries).
     - Emits thread-local `SlimeTaskLanding` (`setjmp`/`longjmp`, LIFO cleanup stack with nested landing catching double-traps without skipping remaining cleanups, LIFO held-lock stack writing `poison_code`/`poison_meta` at offsets 16/24 before calling `release_fn`, `.traps.json` field lookup, `slime_frame_push(0)`/`slime_frame_restore` in `TrapSite` mode, and `limit_save`/`limit_restore` hooks) when `include_task_runtime` is true.
     - Preserves `_Exit(100 + code)` for `main` in `TrapCode` mode, `slime_trap_site` in `TrapSite` mode, and `__builtin_trap()` / `for (;;) {}` under `-DSLIME_FREESTANDING` (with `<stdlib.h>` and `<string.h>` guarded inside `#if !defined(SLIME_FREESTANDING)`).
   - Wired `native_containment_shim_c` into `crates/slime-llvm/src/driver.rs`.
   - Expanded LLVM `Lock` header from 16 to 32 bytes in `crates/slime-llvm/src/runtime/conc.rs` (`{ ptr raw_lock (0), i64 holder_tid (8), i64 poison_code (16), i64 poison_meta (24), payload at align_up(32, al) }`), zeroed on `LockNew`, checked on `emit_lock_acquire` and `emit_wasm_lock_acquire`, and populated on `LockWith` worker failure before `slime_lock_release`.
   - Exported `__stack_pointer` when defined in `TrapMode::TrapSite` (`crates/slime-llvm/src/runtime/driver/wasm.rs`).
   - Added `callIsolated(name, args, opts)` to `runtime/slime-rt-web/slime_host.mjs` (saves/restores `__stack_pointer`, resets `__slime_trap_code`, `__slime_trap_site_id`, `__slime_frame_depth`, executes LIFO cleanups catching double-traps, and marks held locks poisoned including linear-memory offsets 8/16/24 for non-zero `number` or `bigint` `ptr`).

## Real Bugs Found & Fixed

1. **`crates/slime-llvm/src/ops/emitter.rs:192`:** `resolve_site_loc(self.sources, span)` ignored `self.trap_sources`, dropping filenames and source lines (`line == 0`) when compiling with `emit_module_with_trap_sources` without DWARF. Fixed to `resolve_site_loc(self.trap_sources.or(self.sources), span)`.
2. **`runtime/slime-rt-web/slime_host.mjs` (`callIsolated`):** checking `typeof lk.ptr === "number"` skipped linear-memory lock poisoning for Wasm `i64` handles (returned as JS `BigInt`), and did not reject `ptr === 0`. Fixed to accept `number` or `bigint` and guard `off !== 0`.
3. **`crates/slime-llvm/src/containment.rs`:** `<stdlib.h>` and `<string.h>` were included outside `#if !defined(SLIME_FREESTANDING)`. Moved inside the hosted guard so bare-metal targets depend only on `<stdint.h>` and `<stddef.h>`.
4. **`crates/slime-tasks/src/containment/mod.rs`:** boxing `TaskFailureError` left `CleanupCallback` returning an unboxed 136-byte error (`clippy::result_large_err`). Boxed `CleanupCallback` return error as `Result<(), Box<TaskFailureError>>`.

## Round 2 Fixes (Addressing All 7 Review Defects)

1. **Atomic poison check on `Lock::poll_acquire_checked` (`crates/slime-tasks/src/sync.rs`):** extracted `poll_acquire_inner(task_id, reject_poisoned)` so poison checking and lock acquisition happen atomically under the same mutex guard (zero TOCTOU grants under `2,000`-iteration race test).
2. **Nested cleanup unwinding & `realloc` error safety (`crates/slime-llvm/src/containment.rs`):** iteratively drains any cleanups and held locks registered inside a cleanup callback in strict LIFO order before freeing `cl` (`0` bytes leaked under ASan+LSan `detect_leaks=1`+UBSan and TSan); `realloc` failure traps loudly with OOM `7` instead of silently dropping destructors or locks.
3. **`LockAcquire` + trap unwinding across VM, Cranelift JIT, and native LLVM:**
   - **VM (`conc/intrinsics.rs`, `conc/scheduler.rs`, `calls/invoke.rs`, `containment.rs`):** tracks `LockAcquire` guards via `frame_depth == usize::MAX` (untouched by frame returns, removed by `LockRelease`), unwinds held locks on root `Vm::call` traps and scheduler traps, and poisons only real locks present in `vm.locks`.
   - **Cranelift JIT (`runtime.rs`, `conc.rs`, `conc/locks.rs`, `conc/scope.rs`, `conc/tests.rs`, `session/calls.rs`, `session/mod.rs`, `containment.rs`):** tracks `held_locks` per `JitHostState`, unwinds them in LIFO poisoned order on every trap exit (`invoke_on_host`, `dispatch_host_args`, `call_raw_verified`, `TaskFiber`, `par_for_reduce`), and poisons only real locks via `JitSyncState::poison_lock` + `Lock::mark_poisoned` / `Lock::owner_task_id`.
   - **LLVM native (`runtime/conc.rs`, `containment.rs`):** emits weak `@__slime_task_push_lock` / `@__slime_task_pop_lock` / `@__slime_task_current_meta` stubs (overridden by `driver.rs`'s strong C shim while keeping hand-linked tests like `t12b_concurrency_llvm` self-contained) and `@__slime_lock_release_cb`, wired into `LockAcquire`, `LockRelease`, and non-worker `LockWith` so compiled `LockAcquire` traps automatically poison offsets 16/24 and release the lock.
4. **Honest source-line / header metadata:**
   - `LockPoisonError` (`crates/slime-mir/src/containment/mod.rs`) keeps `source_line: 0` when unresolved and stores `source_span: Option<Span>` (formatted honestly as `file#<id>@<offset>` instead of pretending byte offsets are line numbers), plus `Vm::resolve_lock_poison`.
   - Cranelift `LockPoisonInfo` stores `source_line: 0` with `file#<id> offset <start>` in `message` instead of raw byte offset `cap.span.start`.
   - LLVM `LockWith` writes `__slime_task_current_meta(code)` (`(task_id << 32) | line`) at header offset `24` instead of the lock ticket ID.
5. **Wasm `slime_host.mjs` `callIsolated` bounds & nested depth:** validates `lk.ptr` strictly fits in non-zero `1..=0xffffffff` (no `BigInt` truncation) and saves/restores entry `__slime_frame_depth` instead of zeroing it.
6. **String-aware `.traps.json` lookup (`crates/slime-llvm/src/containment.rs`):** `slime_json_find_site_fields` skips braces inside quoted strings and decodes backslash escapes.
7. **Freestanding `TrapSite` stubs (`crates/slime-llvm/src/containment.rs`):** `#else` (`SLIME_FREESTANDING`) emits `__slime_trap_site`, `__slime_set_trap_site_id`, `__slime_frame_push`, `__slime_frame_set_site`, and `__slime_frame_restore` when `uses_trap_site` is true.

## Round 3 Fix (Addressing Final `#1299` Leak)

- **`crates/slime-llvm/src/containment.rs`:** moved `free(cl->cleanups);` and `free(cl->locks);` unconditionally right before `free(cl);` so cleanup callbacks that push and pop back to `len == 0` leak `0` bytes (`free(NULL)` is a C11 no-op when already freed/moved). Added push-then-pop cleanup/lock coverage in `clean_ok` of `crates/slime-llvm/tests/c04_native_containment.rs`.
- Re-verified on Linux x86-64 (`bx_ysp6rzbp`, `/tmp/c04r3` removed): `slime-llvm --lib` **26/26** (`1.95s`), `c04_native_containment` **4/4** (`2.52s`, ASan+LSan `detect_leaks=1`+UBSan & TSan), `clippy -p slime-llvm --all-targets -- -D warnings` **0 warnings** (`25.80s`).

## Controls

- **Failing / preserved process-exit controls:**
  - `main` trapping directly with `TrapCode::OutOfBounds` in `TrapMode::TrapCode` still exits the process with code **`103`** (`main_trap_still_exits_100_plus_code_in_trap_code_mode`).
  - Bare-metal `-ffreestanding -DSLIME_FREESTANDING -Wall -Wextra -Werror` compiles cleanly to `__builtin_trap()` with zero libc dependency (`containment_shim_sanitizers_and_freestanding_compile_clean`).
  - Existing structured `TaskScope` sibling-cancellation tests continue passing untouched (`s01_reference`, `s07_proof_first`, `tasks_suite`, `t12b_concurrency_jit`, `t12b_concurrency_llvm`).
- **Passing containment controls:**
  - Across **VM, Cranelift JIT, LLVM native, Wasm32 (Node 24), and `slime-tasks`**, trapping 1 of **1,000 busy tasks** across every tested trap kind (12 `TrapCode`s plus stack-limit / real `CheckedDiv` / `CheckedAdd`), including a **secondary trap during cleanup** and a **trap while holding a lock**, finishes **999/999** sibling tasks correctly, runs remaining cleanups in LIFO order, delivers typed errors with exact source line, and poisons held locks so waiters observe a typed error without deadlock.

## Verification Commands & Results

### Test Suites (Linux x86-64, `CARGO_BUILD_JOBS=4`)

```bash
cargo test --locked --offline -p slime-mir --lib containment
cargo test --locked --offline -p slime-tasks --test c04_containment
cargo test --locked --offline -p slime-vm --test c04_vm_containment
cargo test --locked --offline -p slime-cranelift --test c04_jit_containment
cargo test --locked --offline -p slime-llvm --lib containment
cargo test --locked --offline -p slime-llvm --test c04_native_containment
cargo test --locked --offline -p slime-llvm --test c04_wasm_containment
```

| Suite | Result | Duration | Notes |
| --- | --- | --- | --- |
| `slime-mir --lib containment` | `2 passed; 0 failed` | `0.00s` | `resolve_trap_location`, `main_exit_code`, `BareMetalTrapPolicy` |
| `slime-tasks --test c04_containment` | `5 passed; 0 failed` | `0.31s` | 14 trap kinds × 1,000 tasks, double-trap cleanup, lock poisoning, nested scopes + LIFO multi-lock release, 2,000-iter `poll_acquire_checked` race (`0` poisoned grants) |
| `slime-vm --test c04_vm_containment` | `4 passed; 0 failed` | `0.05s` | 12 `TrapCode`s × 1,000 tasks, double-trap cleanup, `LockWith` poison + `resolve_lock_poison`, `LockAcquire` trap poison + waiter error, stack-limit kind |
| `slime-cranelift --test c04_jit_containment` | `4 passed; 0 failed` | `0.14s` | 12 `TrapCode`s × 1,000 tasks, double-trap cleanup, alloc/free balance, `LockWith` poison (honest `file#` offset), `LockAcquire` trap poison + waiter error, stack-limit kind |
| `slime-cranelift --lib` | `19 passed; 0 failed` | `0.07s` | Includes `conc::tests::lock_enforces_owner_and_clears_on_drop` |
| `slime-llvm --lib containment` | `1 passed; 0 failed` | `0.00s` | Shim preserves `_Exit(100 + code)`, `slime_trap_site`, and `SLIME_FREESTANDING` `__builtin_trap()` |
| `slime-llvm --test c04_native_containment` | `4 passed; 0 failed` | `2.92s` | 12 `TrapCode`s × 1,000 tasks w/ `.traps.json` lines + double-trap cleanup + lock-poison header + brace/escape JSON check; `main_oob` exit `103`; freestanding `TrapCode` & `TrapSite` `-Wall -Wextra -Werror` + 4×250 MT **ASan+LSan(`detect_leaks=1`)+UBSan** & **TSan** w/ nested cleanup-pushes-cleanup & cleanup-pushes-lock (`0` leaks); real compiled `LockNew`/`LockAcquire`/`holder_trap`/`waiter_acq` |
| `slime-llvm --test c04_wasm_containment` | `1 passed; 0 failed` | `0.48s` | Node `v24.22.1`: 12 `TrapCode`s × 1,000 tasks w/ `.traps.json` lines + double-trap cleanup + lock callback + `$__stack_pointer` exact restore + real `CheckedDiv`/0 (`code=2 line=163`) + real `CheckedAdd` overflow (`code=1 line=173`) + real `LockNew`/`LockAcquire` linear-memory poison via `BigInt` `ptr` (`hdr[2]=3`, waiter traps `code=5`) + invalid `0x100000020n` rejection + nested `__slime_frame_depth` restore (`7 -> 7`) |

### Regression Suites (Linux x86-64)

```bash
cargo test --locked --offline -p slime-tasks --test s01_reference --test s07_proof_first --test tasks_suite
cargo test --locked --offline -p slime-vm --test s02_parked_waits
cargo test --locked --offline -p slime-cranelift --test t12b_concurrency_jit
cargo test --locked --offline -p slime-llvm --test c03_review_llvm_adversarial --test t12b_concurrency_llvm --test b01_review_driver_adversarial --test c03_wasm_stack_units
```

- `slime-tasks`: `s01_reference` **14/14** (`0.04s`), `s07_proof_first` **2/2** (`0.01s`), `tasks_suite` **10/10** (`3.23s`)
- `slime-vm`: `s02_parked_waits` **16/16** (`0.02s`)
- `slime-cranelift`: `t12b_concurrency_jit` **3/3** (`0.86s`)
- `slime-llvm`: `b01_review_driver_adversarial` **3/3** (`0.21s`), `c03_review_llvm_adversarial` **5/5** (`5.86s`), `c03_wasm_stack_units` **3/3** (`1.14s`), `t12b_concurrency_llvm` **3/3** (`6.21s`)

### Static, Docs, Amalgamation & Contract Checks

```bash
cargo clippy --locked --offline --workspace --all-targets -- -D warnings
SLIME_BIN=<target>/debug/slime SLIME_BIN_PREBUILT=1 bash tools/check_docs_codeblocks.sh
python3 runtime/tools/amalgamate.py --check
python3 runtime/contracts/check_contracts.py --trusted-only
```

- Workspace `clippy --all-targets -- -D warnings`: **0 warnings** (`55.97s`)
- `tools/check_docs_codeblocks.sh`: `OK: verified 95 slime code blocks (check=11, run=47, compile_fail=37, ignore=0, legacy_spec_fragments=0)`
- `runtime/tools/amalgamate.py --check`: `runtime amalgamations fresh: 10 files`
- `runtime/contracts/check_contracts.py --trusted-only`: `trusted contracts OK: slime-rt-c (4151 / 8000 lines), inventory & witnesses verified, generated wrappers fresh`

## Costs

- **Non-task native binaries:** `0` bytes added (`native_containment_shim_c` emits the existing minimal trampoline when `include_task_runtime == false`).
- **Runtime C line count:** `0` lines added to `runtime/slime-rt-c/` (`4151 / 8000`) or `runtime/slime-rt-tasks/`.
- **LLVM `Lock` header:** expanded from `16` to `32` bytes (`+16` bytes per lock for `poison_code` and `poison_meta`).
- **Containment landing frame (task-only):** heap-allocated per isolated native task call (`SlimeTaskLanding` + dynamic cleanup/lock arrays), freed before `__slime_task_run_isolated` returns (`0` leaks under LSan `detect_leaks=1`).

## Remaining Risks & Open Items

1. **Raw OS SIGSEGV fiber guard-page overflow:** an unguarded C fiber overflowing past its hard OS guard page still terminates via `_exit(134)`. Every Slime-compiled call-depth / stack-byte / allocation-limit check traps through `@__slime_trap(7)` and is cleanly contained by `SlimeTaskLanding`.
2. **Automatic `@__slime_depth` / `@__slime_stack_bytes` reset hooks:** `native_containment_shim_c` provides `save_fn` / `restore_fn` hooks for caller-supplied limit save/restore, and `TrapSite` mode automatically restores `slime_frame_depth` via `slime_frame_push(0)` / `slime_frame_restore`. Exporting internal LLVM `@__slime_depth` and `@__slime_stack_bytes` globals for automatic zero-caller-wiring reset was left out to avoid conflicting with active `limits/mod.rs` work.
3. **Native LLVM `Lock` poison trap code:** `emit_lock_acquire` and `emit_wasm_lock_acquire` report `TrapCode::Panic (5)` on a poisoned lock while storing the original faulting trap code and `(task_id << 32) | line` in lock header offsets `16` and `24` (the wire `TrapCode` enum was kept unchanged).
4. **Cross-OS & scorecard campaigns:** macOS ARM64/x86-64, Windows x86-64, Linux ARM64 verification, and full `A01`/`A05`/`A22` endurance/hardware soak campaigns (`7,200 s`, `100,000` nested groups, `200,000` channel items) are separate from this unit/integration containment proof.
