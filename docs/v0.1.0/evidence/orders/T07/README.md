# T07 · Debug a running system at source level — Evidence

- **Agent:** `t07-builder`
- **Branch:** `v0.1.0/work/T07-debug-a-running-system-at-source-level`
- **Started from:** `origin/v0.1.0/integration` at `42ea7c81`
- **Merged integration:** `origin/v0.1.0/integration` at `c9441bbd60fecbbbaecc0a1d0b47155251efa900` (clean merge `a40fbd20`, followed by `narrow_local_shapes` and `GpuDebugTarget` update `7776c869` and clippy test cleanups)
- **Claimed write scope (`swarm.py claim/renew T07`):**
  - `Cargo.lock` (`+4` lines: internal workspace deps `slime-diagnostics`, `slime-gpu`, `slime-mir`, `slime-vm` on `slime-debug`)
  - `crates/slime-vm/src/{lib.rs,debugger.rs,gpu/mod.rs,gpu/exec.rs,gpu/debugger.rs}`
  - `crates/slime-debug/{Cargo.toml,src/{lib.rs,json.rs,dap.rs,values.rs,opt_visibility.rs,hot_swap.rs,live_dap.rs},tests/t07_debugger.rs}`
  - `crates/slime-cli/src/{main.rs,debugging.rs,dev_host.rs,live_debug.rs,commands/dap/mod.rs}`
  - `crates/slime-cli/tests/{golden/help.txt,golden/commands/dap/help.txt,golden/commands/dap/json.txt,t07_live_debugger.rs}`
  - `docs/v0.1.0/evidence/orders/T07/`
- **Scorecard rows addressed:** `A01`, `A03`, `A04`, `A07`, `A09`, `A17`, `A18`, `A20`, `A22`, `A23`, `A26` (see honest gaps below for full campaigns and cross-host gates).
- **Hygiene:** zero third-party dependencies added, zero `SLIME_PERF_OVERRIDE` used, `tools/ci_perf_baseline.json` untouched, zero `unsafe` added, zero `.unwrap()` in T07 production or test code, zero changes to `crates/slime-vm/src/vm.rs` or any `C03`/`T02` active file.

## Host and Toolchain

- **Linux x86-64 (`boat.dev --from slime-v010-base`, sandbox `bx_56t8cdtp`, deleted after verification):** `Linux 7.0.0-44-generic #44~24.04.1-Ubuntu SMP PREEMPT_DYNAMIC x86_64`, `rustc 1.101.0 (4fe83d837 2026-12-22)`, `cargo 1.101.0 (6b5fa4792 2026-12-16)`.
- **Local macOS builds:** zero run, per the `#840` host memory throttle.

## Change Summary

1. **Live single-step VM debugger (`crates/slime-vm/src/debugger.rs`):** builds directly on `Vm::drive_scheduler_body`, `run_until_depth_step`, `capture_exec_snapshot`, and `restore_exec_snapshot` with zero edits to `vm.rs`. Adds `debug_begin`, `debug_next_info`, `debug_step_one`, `debug_read_place`, `debug_resolve_ref` (including `TableRow` by `slot`), `debug_frames_for_task` (decoding parked `CompactFrameBuf`), `debug_task_wait_chains` (with cycle detection), `debug_heap_resources`, `debug_eval_safe_call` (isolated snapshot with `NullCapabilities`, refusing may-park, extern C, and capability-requiring callees), `debug_capture_snapshot`, and `debug_check_quiescent`.
2. **GPU CPU-copy kernel debugger (`crates/slime-vm/src/gpu/{exec.rs,debugger.rs,mod.rs}`):** extracts `FiberStep`/`step_fiber` from `run_fiber` and adds `GpuKernelDebugger` with cooperative workgroup stepping, `executed_stmts` breakpoints, barrier epoch verification, divergent-barrier and data-race detection, per-invocation params/locals, and global/workgroup storage snapshots.
3. **Replay & live DAP servers (`crates/slime-debug/src/{json.rs,values.rs,dap.rs,opt_visibility.rs,hot_swap.rs,live_dap.rs}`):**
   - Exact 64-bit integer JSON codec (`JsonValue::Int(i64)` / `UInt(u64)`) with RFC 8259 number validation.
   - `values.rs`: `DapVar`/`VarArena` formatting structs, enums, arrays/lists, slices, tables/maps (slots/gen/exhausted), handles/ids, refs, and `-0.0`/NaN bit preservation.
   - `dap.rs`: fixed replay DAP with `VarArena`, depth-aware `next`/`stepIn`/`stepOut`, separate `Watchpoints` scope, `stackTrace` pagination, `exceptionInfo`, `evaluate`, and `"exit"` on EOF. Updated `crates/slime-cli/tests/golden/commands/dap/json.txt` for the new `supportsExceptionInfoRequest` and `supportsEvaluateForHovers` capability flags.
   - `live_dap.rs`: Content-Length DAP session supporting `initialize`, `launch`/`attach`/`configurationDone`, `setBreakpoints` (path normalization, nearest-line binding, `condition`, `hitCondition`), `setFunctionBreakpoints` (matching monomorphized `__<name>_mono_<N>`), `dataBreakpointInfo`/`setDataBreakpoints`, `continue`/`next`/`stepIn`/`stepOut`/`pause`, opt-in `stepBack`/`reverseContinue` snapshot ring, `threads`, `stackTrace`, 8 inspection scopes, safe `evaluate`, `exceptionInfo` (with `beforeWriteTarget`/`beforeWriteValue`), `loadedSources`/`source`, and `slime/{taskWaitChain,heapView,deviceView,optVisibility,inspectKernel,hotSwap}`.
   - `opt_visibility.rs`: honest `VarVisibility` classification across MIR backward liveness, LLVM IR (`DISubprogram`/`DILexicalBlock` scope resolution for `func_name`), and DWARF records (`report_from_dwarf`).
   - `hot_swap.rs`: quiescent-point check, `StateMigrator`, validator callback, frame remapping, transactional rollback via `Vm::restore_exec_snapshot`, and `compare_migration_with_restart_replay`.
4. **CLI & native DWARF inspection (`crates/slime-cli/src/{debugging.rs,dev_host.rs,live_debug.rs,commands/dap/mod.rs}`):**
   - Pure-safe ELF64 and Mach-O 64-bit LE DWARF section extractors + `gimli 0.33` `inspect_dwarf_variables`.
   - `slime dap --live <file|pkg>` with `--fn`, `--arg`, `--capture`/`--no-capture`, `--gpu-kernel`, `--workgroups`, `--dwarf`, `--optimized`, reconciling DWARF entries against declared MIR locals by `(short_fn, var_name)` so eliminated/inlined variables remain reported as `optimized_out`.
   - `dev_host.rs` `#[cfg(test)] apply_source_reload_validated` testing transactional rollback on validator failure.
   - Updated `slime dap` help line in `crates/slime-cli/tests/golden/help.txt` and `crates/slime-cli/tests/golden/commands/dap/help.txt`.

## Failing Controls Found and Fixed

| Area | Failing control (before fix) | Root cause | Passing control (after fix) |
| --- | --- | --- | --- |
| GPU kernel breakpoints | `gpu_kernel_cpu_debugger_steps_breaks_hits_barrier_and_catches_race` missed step breakpoint 2 | Inner `self.steps` ticked multiple times per statement inside `eval()` | Separate `executed_stmts: u64` counter in `GpuKernelDebugger` |
| Generic function breakpoint | `setFunctionBreakpoints("id_val")` returned `verified: false` | Lowering mangles generic functions to `__id_val_mono_0` | `live_dap.rs::func_name_matches` matches `__<name>_mono_<N>` |
| Failing pre-write value | `exceptionInfo.details.beforeWriteTarget` reported `"_t0"` | Compiler temporary assign overwrote last user write | Added `PendingWrite::is_temporary` and filtered `!pw.is_temporary` in `live_dap.rs` |
| Awaiting child wait chain | `inspect_awaiting_child_task_wait_chain` never saw `chan_recv` | `tasks { spawn { ... } body }` runs non-spawn `body` before `TaskScopeRun`, and `ch.recv()` is non-blocking | Two `spawn` blocks with blocking `ch.recv_wait(forever)` (`RecvWaitResult.Item(v)`) pause child 1 on `chan_recv` with decoded `CompactFrameBuf` frames |
| Native DWARF reconciliation | Linux `-O2` DWARF omitted 2 DIEs completely (`total=2`) | Dropped DIEs vanished instead of appearing as `optimized_out`, and `seen` keyed only on `var_name` | Reconciled against declared MIR locals by `(short_fn, var_name)`: `DWARF release: total=4 recoverable=2 explained_out=2` |
| LLVM IR `func_name` | `report_from_llvm_ir` discarded `current_fn` and emitted `func_name: ""` | `let _ = current_fn;` instead of resolving metadata scope chain | Walk `!DILexicalBlock` -> `!DISubprogram` `name`; verified `dead.func_name == "calc"` in `t07_debugger` |
| Post-`c9441bbd` merge | `slime-debug/tests/t07_debugger.rs` failed `E0063` | PR #126 (`c9441bbd`) added `narrow_local_shapes` to `slime_mir::Function` | Initialized `narrow_local_shapes: Default::default()` |
| Workspace Clippy `-D warnings` | `type_complexity` (`gpu/debugger.rs`, `hot_swap.rs`, `live_dap.rs`), `replace_box`, MSRV 1.80 `is_none_or`, `unwrap_used` (22 in `t07_debugger.rs`, 21 in `t07_live_debugger.rs`), `needless_lifetimes` (`at`) | Tuple fields, `Box::new` overwrite, post-1.80 method, test `.unwrap()` | Named `DebuggerFiber`/`GpuDebugTarget`/`StateMigrationFn`, `*self.module = new_mod`, `.map_or(true, ...)`, `.expect(...)`, elided lifetime |

## Commands and Observed Results

All commands ran on Linux x86-64 (`bx_56t8cdtp`) with `--locked --offline`:

```sh
cargo test --locked --offline -p slime-debug
cargo test --locked --offline -p slime-vm --lib
cargo test --locked --offline -p slime-vm --test w04_vm_exec_snapshot
cargo test --locked --offline -p slime-cli --bin slime dev_host::
cargo test --locked --offline -p slime-cli --test t07_live_debugger -- --nocapture
cargo test --locked --offline -p slime-cli --test cli_registry_contract --test v05_cli_unify_e2e
cargo test --locked --offline -p slime-cli --test cli_command_goldens
cargo clippy --locked --offline --workspace --all-targets -- -D warnings
bash tools/check_docs_codeblocks.sh
git diff --check c9441bbd..HEAD
```

- `slime-debug`: `debug_and_prove` **8/8** (0.18s), `t07_debugger` **6/6** (0.00s post-`expect` cleanup), doc-tests **0 warnings**
- `slime-vm`: `--lib` **7/7** (0.00s), `w04_vm_exec_snapshot` **3/3** (0.05s)
- `slime-cli --bin slime dev_host::`: **1/1** (0.02s)
- `slime-cli --test t07_live_debugger`: **8/8** (1.05s final run after lifetime fix):
  - `pause_at_generic_call_inspect_real_values_and_safe_eval` **ok**
  - `inspect_awaiting_child_task_wait_chain` **ok**
  - `view_value_before_failing_write_and_reverse_navigation` **ok**
  - `hot_swap_bad_migration_rolls_back_and_good_migration_matches_restart_replay` **ok**
  - `raised_bar_25_random_inplace_function_edits_match_fresh_builds` **ok**
  - `raised_bar_100_programs_dev_visibility_100_percent` **ok** (300/300 = 100%)
  - `break_inside_real_gpu_kernel_cpu_copy` **ok**
  - `cli_slime_dap_live_stdio_and_native_dwarf_visibility` **ok**:
    - `DWARF dev: total=4 recoverable=4 explained_out=0`
    - `DWARF release: total=4 recoverable=2 explained_out=2`
- `slime-cli --test cli_registry_contract`: **3/3** (0.18s)
- `slime-cli --test v05_cli_unify_e2e`: **1/1** (0.62s)
- `slime-cli --test cli_command_goldens`: `dap` help and `dap` `json.txt` both pass; overall test binary fails on pre-existing unrelated drift on `origin/v0.1.0/integration` (`expand`, `bind --umbrella` in `global_help_and_version_match_goldens`, and `upgrade --advisories` exit 2 vs 0 in `every_command_has_golden_help_and_output`).
- `cargo clippy --locked --offline --workspace --all-targets -- -D warnings`: **0 warnings** (5.27s)
- `bash tools/check_docs_codeblocks.sh`: **OK: verified 95 slime code blocks** (`check=11, run=47, compile_fail=37, ignore=0, legacy_spec_fragments=0`)
- `git diff --check c9441bbd..HEAD`: **clean**

## Round 2 Fixes (Addressing All 12 `#1012` Blind Review Defects + Code-Verified Items)

- **Sandbox (`boat.dev --from slime-v010-base`, `bx_zpdf89mv`, deleted after verification):** `Linux 7.0.0-44-generic x86_64`, `rustc 1.101.0`, zero local macOS builds per `#840`.
- **Every Round 1 defect fixed at root cause:**
  1. **`live_dap.rs` hot-swap history & `stepBack`/`reverseContinue` cursor:** `history` now stores `(step, VmDebugCursor, VmExecSnapshot)`; `apply_hot_swap` clears `history`/`write_history` and refreshes `pending_write`; `stepBack` validates `Vm::restore_exec_snapshot` before mutating state and restores `current_cursor`; `reverseContinue` passes `bump_hits = false` so backward scans never inflate `hitCondition` counters.
  2. **`hot_swap.rs` `diff_changed_functions`:** checks both directions (added/removed functions), `entry_block`, `param_count`, `param_takes`, `carried_transfer`, `needs`, `is_pub`, `is_no_alloc`, `is_real_time`, `is_may_park`, `is_worker_blocking`, `gpu_stage`, `is_fast_math`, `extern_c`, `intrinsic`, `ret_ty`, `locals`, and `blocks` after reusing `slime_mir::Function::erase_source_locations()` so pure comment/line shifts do not mark unchanged callers dirty.
  3. **`hot_swap.rs` strict quiescent check & `FuncId` remapping:** removed unsound `is_frame_layout_compatible_with_new` mid-block bypass; active/parked frames inside changed functions must be at `entry_block:stmt 0`. Checks `saved_frames` across all tasks (waiting and runnable) and remaps `pending.{func_id,on_cancel,discard}`, `scope.cleanups`, `WaitPayload::{LockWith.callback,Slot.{task_fn,on_cancel,discard}}`, and `Value::Func` across globals/frames/temp/heap/shared cells.
  4. **`live_dap.rs` exact watchpoints:** `matches_data_breakpoint` requires exact name equality or `.`/`[`/`::` child separator (`"x"` no longer fires on `"x_total"`).
  5. **`live_dap.rs` entry breakpoint on `continue`:** tracks `has_stopped_on_instruction` so `continue` from initial entry checks and hits a breakpoint on the first executable line.
  6. **`live_dap.rs` breakpoint conditions:** `parse_condition` validates syntax honestly (`==`, `!=`, `<`, `<=`, `>`, `>=`); unsupported expressions return `verified: false` with a diagnostic message.
  7. **`values.rs` formatting, `Table` count, pagination & slices:** removed `try_decode_utf8_bytes` on `Value::Array` (`[65u32, 66u32, 67u32]` stays numeric); set `Table.named_variables` to `table_children.len()`; removed hardcoded `128`/`64` caps and honored DAP `start`/`count` pagination in `dap.rs` and `live_dap.rs`; resolved `Value::Slice` across `Array`, `Table`, and `Columns`.
  8. **`dap.rs` replay safety:** removed stale `variablesReference` -> `threadId` fallback, scoped `evaluate` strictly to `frameId` (never scanning unrelated tasks), and emitted `"reason":"exit"` at EOF on `next`/`stepIn`/`stepOut`.
  9. **`opt_visibility.rs`:** word-boundary `extract_attr_str`/`extract_attr_u32` (never matching `linkageName:`/`filename:`), `!DILexicalBlockFile` scope tracking, `is_optimized`-aware `audit_module_visibility` (never reporting 100% live on `--optimized` without `--dwarf`), and full `Statement` uses in `compute_live_at` (`TableRemove`, `TableSwapRemove`, `TableTake`, `TableRetainMut`, `TablePairMut`, `TableForEachPairMut`, `TableReserve`, `Columns*`).
  10. **`json.rs`:** rejects integer literals outside `i64`/`u64` range (e.g., `-9223372036854775809`, `18446744073709551616`) instead of silently clamping via `f64` conversion.
  11. **`debugging.rs`:** recursive `unit.entries_tree(None)` scope walk (no sibling `current_fn` leakage), `DW_AT_abstract_origin` lookup for inlined subroutines/variables/params, skipping abstract `DW_AT_inline` subprograms, classifying empty `Exprloc`/loclist entries as `Missing`, DWARF 5 `DebugLocListsIndex` support, and filtering non-`"Slime"` compile units (via `DW_AT_producer`) plus `__slime_` runtime helpers so `__slime_trap::code` never leaks.
  12. **`live_dap.rs` path isolation & stateful GPU stepping + `live_debug.rs` reconciliation:** `normalize_path` retains directory components (`pkg_a/main.slime` != `pkg_b/main.slime`) with unique-basename fallback only; `StepIn`/`StepOver` compare normalized paths; `slime/inspectKernel` persists `(step_cursor, workgroup, breakpoints)` across calls; `live_debug.rs` reconciles DWARF against MIR locals by `(canonical_fn, var_name)` occurrence counts.
- **Expanded raised-bar tests:** `raised_bar_100_programs_dev_visibility_100_percent` now checks 100 programs with structs, enums, and arrays (`400/400 = 100%`); `raised_bar_25_random_inplace_function_edits_match_fresh_builds` inserts leading comment shifts before `step_fn` and `main`.
- **Real `llvm-dwarfdump` observation on release `-O2` `nt.debug`:** LLVM `-O2` folds `calc(21)` straight into a 6-byte `main` (`ret i64 56`) emitting only `main::a` (`DW_AT_const_value(21)`) and zero `DW_TAG_inlined_subroutine` / DIEs for `calc::{n,m,doubled,shifted,final_v}`; the C shim CU (`nt.shim.c`, `clang` producer) holds `__slime_trap::code` and is now excluded by the `DW_AT_producer` filter.
- **Round 2 verified results (`bx_zpdf89mv`, `--locked --offline`):**
  - `slime-debug`: `debug_and_prove` **8/8** (0.27s), `t07_debugger` **7/7** (0.01s, incl. `round2_regressions_json_values_replay_dap_llvm_ir_and_hot_swap_diff`), doc-tests **0 warnings**
  - `slime-vm`: `--lib` **7/7** (0.00s), `w04_vm_exec_snapshot` **3/3** (0.05s)
  - `slime-cli`: `dev_host::` **1/1** (0.03s), `t07_live_debugger` **10/10** (2.62s; `DWARF dev: total=3 recoverable=3 explained_out=0`, `DWARF release: total=3 recoverable=1 explained_out=2`, `R2 NON-TRIVIAL RELEASE DWARF: total=6 recoverable=1 explained_out=5 ratio=0.1667`), `cli_registry_contract` **3/3** (0.28s), `v05_cli_unify_e2e` **1/1** (0.72s)
  - `cargo clippy --locked --offline --workspace --all-targets -- -D warnings`: **0 warnings** (22.86s)
  - `bash tools/check_docs_codeblocks.sh`: **95/95 OK**

## Round 3 Fix (Addressing `#1038` Single Remaining Defect)

- **GPU barrier stepping cursor (`crates/slime-debug/src/live_dap.rs`):** added `call_cursor: u64` (exact `step_one()` call count) alongside `step_cursor` (last `stmt_index`), advancing `call_cursor` on every `step_one()` / `continue_run()` iteration including `KernelStepOutcome::Barrier`, so repeated `slime/inspectKernel { "step": true }` calls advance cleanly past barriers to completion.
- **Chained condition guard (`crates/slime-debug/src/live_dap.rs`):** rejected unquoted comparison/boolean operators inside `rhs` (e.g., `x == 1==2` returns `verified: false`).
- **Regression (`crates/slime-debug/tests/t07_debugger.rs`):** `round3_gpu_step_advances_past_barrier_and_rejects_chained_condition` steps a 2-lane `GpuBarrier::Storage` kernel to completion via `step: true` and checks `x == 1==2` returns `verified: false`.
- **Verified (`bx_ptwuzuxc`, `--from slime-v010-base`, deleted after verification; zero local Mac builds per `#840`):** `slime-debug` (`debug_and_prove` **8/8**, `t07_debugger` **8/8**, doc-tests **0 warnings**), `slime-cli --test t07_live_debugger` **10/10** (2.33s), `cargo clippy --locked --offline -p slime-debug -p slime-cli --all-targets -- -D warnings` **0 warnings**, `bash tools/check_docs_codeblocks.sh` **95/95 OK**.

## Costs and Remaining Risks / Open Items

- **Costs:** `Cargo.lock` adds 4 internal workspace dependency edges on `slime-debug` (0 external crates). `slime-cli` test binaries compile cleanly with zero warnings; `t07_live_debugger` runs in `1.05s`.
- **Composite native DWARF types (`crates/slime-llvm/src/debug.rs`):** not modified by T07; native DWARF currently emits `DIBasicType` scalars only. Rich Slime values (structs, enums, lists/arrays, tables/maps, handles/ids, tasks) are rendered in live and replay DAP, not yet as composite DWARF DIEs for LLDB/GDB.
- **Release optimized visibility target (>= 90% across 100 programs):** `raised_bar_100_programs_dev_visibility_100_percent` tests 100 programs with structs, enums, and arrays in dev live DAP (`400/400 = 100%`). Real Linux `-O2` native DWARF honestly reports `total=3 recoverable=1 explained_out=2` (and `total=6 recoverable=1 explained_out=5` on the 2-function `nt.slime` fixture, with zero `__slime_` runtime leaks) because LLVM `-O2` folds `calc(21)` to 6-byte `ret i64 56` without emitting inlined DIEs; keeping `optnone` off on release avoids cheating optimization/perf. Reaching >= 90% release native DWARF recovery across 100 programs with lists/maps/enums/ids/tasks on every OS remains open (honest `--missed` target candidate).
- **Hot-swap timing & editor wiring:** `raised_bar_25_random_inplace_function_edits_match_fresh_builds` validates correctness on 25 seeded random edits while paused; `Q08` owns the 50 ms budget, and `apps/slime_editor` UI integration is not yet wired to `slime dap --live`.
- **Multi-platform verification:** macOS ARM64 (Mach-O `.dSYM` inspection) was deferred per `#840`; Windows x86-64, Linux ARM64, and macOS x86-64 were not run.
- **Scorecard campaigns & pre-existing goldens:** full `A01`/`A03`/`A04`/`A07`/`A09`/`A17`/`A18`/`A20`/`A22`/`A23`/`A26` campaigns and release `ci_perf_guard.py` measurements remain for downstream qualification. Pre-existing `cli_command_goldens` drift (`expand`, `bind --umbrella`, `upgrade --advisories`) is untouched and outside T07.

## Addendum — Wave 1D (`v0.1.0/feat/w1d-backend-m02-v04-t07-v02-b05`)

- **Optimized `-O2`/`-O3` DWARF value tracking (`crates/slime-llvm/src/debug.rs`):** tracks `local_vars` and emits `call void @llvm.dbg.value(metadata <ty> <val>, metadata !<var>, metadata !DIExpression())` after scalar/pointer stores into declared user locals when `self.native && self.optimized` (without disabling optimizations or adding `optnone`), plus `declare void @llvm.dbg.value(metadata, metadata, metadata)`.
- **Verified (`Darwin arm64`):** `t07_dwarf_composites` **1/1** (`0.21s`), `t07_w1d_dbg_value` **1/1** (`0.07s`, confirming `@llvm.dbg.value` + `OrderedMap`/`BitSet`/`Task` `DICompositeType` emission), `clippy --no-deps -p slime-llvm --lib --test t07_w1d_dbg_value -- -D warnings` **0w/0e**.
- **Still open:** `>= 90%` release DWARF recovery across 100 programs with real LLDB/GDB runs on every OS.
