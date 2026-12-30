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

## Costs and Remaining Risks / Open Items

- **Costs:** `Cargo.lock` adds 4 internal workspace dependency edges on `slime-debug` (0 external crates). `slime-cli` test binaries compile cleanly with zero warnings; `t07_live_debugger` runs in `1.05s`.
- **Composite native DWARF types (`crates/slime-llvm/src/debug.rs`):** not modified by T07; native DWARF currently emits `DIBasicType` scalars only. Rich Slime values (structs, enums, lists/arrays, tables/maps, handles/ids, tasks) are rendered in live and replay DAP, not yet as composite DWARF DIEs for LLDB/GDB.
- **Release optimized visibility target (>= 90% across 100 programs):** `raised_bar_100_programs_dev_visibility_100_percent` tests 100 scalar programs in dev live DAP (300/300 = 100%). The real Linux `-O2` DWARF fixture honestly reports `total=4 recoverable=2 explained_out=2` (50% recoverable, 100% honestly accounted for after LLVM inlining/folding). Expanding native LLVM `-O2` debuginfo retention across 100 programs with lists/maps/enums/ids/tasks on every OS remains open.
- **Hot-swap timing & editor wiring:** `raised_bar_25_random_inplace_function_edits_match_fresh_builds` validates correctness on 25 seeded random edits while paused; `Q08` owns the 50 ms budget, and `apps/slime_editor` UI integration is not yet wired to `slime dap --live`.
- **Multi-platform verification:** macOS ARM64 (Mach-O `.dSYM` inspection) was deferred per `#840`; Windows x86-64, Linux ARM64, and macOS x86-64 were not run.
- **Scorecard campaigns & pre-existing goldens:** full `A01`/`A03`/`A04`/`A07`/`A09`/`A17`/`A18`/`A20`/`A22`/`A23`/`A26` campaigns and release `ci_perf_guard.py` measurements remain for downstream qualification. Pre-existing `cli_command_goldens` drift (`expand`, `bind --umbrella`, `upgrade --advisories`) is untouched and outside T07.
