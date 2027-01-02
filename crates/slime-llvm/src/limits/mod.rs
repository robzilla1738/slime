//! LLVM IR call-depth, stack-byte, and scope memory-budget emission helpers (`C03`).

use std::fmt::Write as _;

use slime_mir::limits::{CallDepthPlan, DEFAULT_MAX_CALL_DEPTH, DEFAULT_MAX_STACK_BYTES};
use slime_mir::{Function, Module, Statement, Terminator, TrapCode, Type};

/// Returns `true` iff `f` makes zero outgoing calls, cleanups, drops, or intrinsic callbacks.
/// Such leaf functions still check the caller's depth against `DEFAULT_MAX_CALL_DEPTH`,
/// but never need to bump or restore TLS `@__slime_depth` / `%__slime_task_depth`.
pub(crate) fn is_call_free_leaf(f: &Function) -> bool {
    if f.intrinsic.is_some() || !f.call_cleanup.is_empty() {
        return false;
    }
    f.blocks.iter().all(|bb| {
        !matches!(bb.terminator, Terminator::Call { .. })
            && bb.stmts.iter().all(|stmt| {
                matches!(
                    stmt,
                    Statement::Assign { .. }
                        | Statement::WriteGlobal { .. }
                        | Statement::StorageLive { .. }
                        | Statement::StorageDead { .. }
                        | Statement::Nop { .. }
                        | Statement::Assert { .. }
                        | Statement::Swap { .. }
                        | Statement::TableReserve { .. }
                        | Statement::TableRemove { .. }
                        | Statement::TableSwapRemove { .. }
                        | Statement::ColumnsReserve { .. }
                        | Statement::ColumnsClear { .. }
                        | Statement::ColumnsPush { .. }
                        | Statement::ColumnsSetAt { .. }
                        | Statement::ColumnsPop { .. }
                        | Statement::ColumnsRemove { .. }
                        | Statement::ColumnsSwapRemove { .. }
                )
            })
    })
}

use crate::emit::{llvm_type_size_align, CodegenOptions, Target, TrapMode};

// The worker pointer travels down the entire specialized call chain. The
// first field remains the error code read by the task and cleanup paths.
// The other fields follow the task when its fiber parks or changes workers.
const WORKER_STATE: &str = "{ i32, i32, i64 }";

pub(crate) fn emit_worker_state(out: &mut String, slot: &str) {
    let _ = writeln!(out, "  {slot} = alloca {WORKER_STATE}, align 8");
    let _ = writeln!(out, "  store {WORKER_STATE} zeroinitializer, ptr {slot}, align 8");
}

fn counter_slots(worker: bool) -> (&'static str, &'static str) {
    if worker {
        ("%__slime_task_depth", "%__slime_task_stack")
    } else {
        ("@__slime_depth", "@__slime_stack_bytes")
    }
}

/// Native/Wasm32 stack-tracking threshold (`8 KiB`): even at `DEFAULT_MAX_CALL_DEPTH = 512`,
/// frames below `8 KiB` total `< 4 MiB < DEFAULT_MAX_STACK_BYTES (6 MiB)`, so small app
/// functions pay zero code-size or compile-time overhead while big frames stay guarded.
pub(crate) const LLVM_STACK_FRAME_TRACK_THRESHOLD_BYTES: u64 = 8192;

/// Compute conservative alloca byte footprint for a MIR function on `target`.
pub(crate) fn function_frame_bytes(m: &Module, f: &Function, target: Target) -> u64 {
    f.locals.iter().fold(0u64, |acc, l| {
        let (sz, align) = llvm_type_size_align(m, &l.ty, target);
        if matches!(l.ty, Type::Unit) || sz == 0 {
            acc
        } else {
            let a = u64::from(align.max(1));
            let padded = u64::from(sz).checked_add(a - 1).map_or(u64::MAX, |v| v & !(a - 1));
            acc.saturating_add(padded)
        }
    })
}

/// Returns `true` when `f` needs a cumulative stack-byte guard in addition to call depth.
pub(crate) fn needs_stack_guard(_plan: &CallDepthPlan, frame_bytes: u64, _f: &Function) -> bool {
    frame_bytes >= LLVM_STACK_FRAME_TRACK_THRESHOLD_BYTES
}

/// Emit thread-local (native) or global (wasm32) depth and stack-byte counters
/// only when at least one emitted function requires checking.
pub(crate) fn emit_depth_globals(
    out: &mut String,
    target: Target,
    trap_mode: TrapMode,
    emit_depth: bool,
    emit_stack: bool,
) {
    let tls = if target == Target::Native {
        "thread_local "
    } else {
        ""
    };
    if trap_mode != TrapMode::TrapSite && emit_depth {
        let _ = writeln!(out, "@__slime_depth = internal {tls}global i32 0, align 4");
    }
    if emit_stack {
        let _ = writeln!(out, "@__slime_stack_bytes = internal {tls}global i64 0, align 8");
        if target == Target::Wasm32 {
            let _ = writeln!(
                out,
                "@__slime_max_stack_bytes = weak global i64 {DEFAULT_MAX_STACK_BYTES}, align 8"
            );
        }
    }
}

/// Emit prologue check for `TrapMode::TrapCode` / `Unreachable` call depth and/or stack bytes.
/// When `is_leaf` is true, checks the limit identically without mutating or restoring TLS depth.
/// Returns `(saved_depth_reg, stack_bytes_added)`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn emit_entry_guards(
    out: &mut String,
    options: &CodegenOptions,
    worker: bool,
    need_depth: bool,
    is_leaf: bool,
    frame_bytes: u64,
    track_stack: bool,
    cold_trap_false: &str,
) -> (Option<String>, u64) {
    let mut saved_depth = None;
    let (depth_slot, stack_slot) = counter_slots(worker);
    if options.trap_mode != TrapMode::TrapSite && need_depth {
        if worker {
            let _ = writeln!(out, "  {depth_slot} = getelementptr {WORKER_STATE}, ptr %worker_failed, i32 0, i32 1");
        }
        let _ = writeln!(out, "  %__slime_saved_depth = load i32, ptr {depth_slot}, align 4");
        let _ = writeln!(
            out,
            "  %__slime_depth_ok = icmp ult i32 %__slime_saved_depth, {}",
            DEFAULT_MAX_CALL_DEPTH
        );
        let _ = writeln!(
            out,
            "  br i1 %__slime_depth_ok, label %__slime_depth_ok_bb, label %__slime_depth_bad{cold_trap_false}"
        );
        let _ = writeln!(out, "__slime_depth_bad:");
        let _ = writeln!(out, "  call void @__slime_trap(i32 {})", TrapCode::OutOfMemory as u32);
        let _ = writeln!(out, "  unreachable");
        let _ = writeln!(out, "__slime_depth_ok_bb:");
        if !is_leaf {
            let _ = writeln!(out, "  %__slime_next_depth = add i32 %__slime_saved_depth, 1");
            let _ = writeln!(out, "  store i32 %__slime_next_depth, ptr {depth_slot}, align 4");
            saved_depth = Some("%__slime_saved_depth".to_owned());
        }
    }
    let tracked = if track_stack {
        if worker {
            let _ = writeln!(out, "  {stack_slot} = getelementptr {WORKER_STATE}, ptr %worker_failed, i32 0, i32 2");
        }
        let _ = writeln!(out, "  %__slime_saved_stack = load i64, ptr {stack_slot}, align 8");
        let _ = writeln!(
            out,
            "  %__slime_stk_pair = call {{ i64, i1 }} @llvm.uadd.with.overflow.i64(i64 %__slime_saved_stack, i64 {frame_bytes})"
        );
        let _ = writeln!(out, "  %__slime_next_stack = extractvalue {{ i64, i1 }} %__slime_stk_pair, 0");
        let _ = writeln!(out, "  %__slime_stk_ovf = extractvalue {{ i64, i1 }} %__slime_stk_pair, 1");
        if options.target == Target::Wasm32 {
            let _ = writeln!(
                out,
                "  %__slime_stk_lim = load i64, ptr @__slime_max_stack_bytes, align 8"
            );
            let _ = writeln!(
                out,
                "  %__slime_stk_over = icmp ugt i64 %__slime_next_stack, %__slime_stk_lim"
            );
        } else {
            let _ = writeln!(
                out,
                "  %__slime_stk_over = icmp ugt i64 %__slime_next_stack, {DEFAULT_MAX_STACK_BYTES}"
            );
        }
        let _ = writeln!(out, "  %__slime_stk_bad = or i1 %__slime_stk_ovf, %__slime_stk_over");
        let _ = writeln!(
            out,
            "  br i1 %__slime_stk_bad, label %__slime_stk_bad_bb, label %__slime_stk_ok_bb"
        );
        let _ = writeln!(out, "__slime_stk_bad_bb:");
        let _ = writeln!(out, "  call void @__slime_trap(i32 {})", TrapCode::OutOfMemory as u32);
        let _ = writeln!(out, "  unreachable");
        let _ = writeln!(out, "__slime_stk_ok_bb:");
        let _ = writeln!(out, "  store i64 %__slime_next_stack, ptr {stack_slot}, align 8");
        frame_bytes
    } else {
        0
    };
    (saved_depth, tracked)
}

/// Emit epilogue depth/stack restoration before `ret`.
pub(crate) fn emit_return_restore(
    out: &mut String,
    trap_mode: TrapMode,
    worker: bool,
    saved_depth: Option<&str>,
    tracked_stack_bytes: u64,
) {
    let (depth_slot, stack_slot) = counter_slots(worker);
    if tracked_stack_bytes > 0 {
        let _ = writeln!(out, "  store i64 %__slime_saved_stack, ptr {stack_slot}, align 8");
    }
    if let Some(depth) = saved_depth {
        if trap_mode == TrapMode::TrapSite {
            let _ = writeln!(out, "  call void @__slime_frame_restore(i32 {depth})");
        } else {
            let _ = writeln!(out, "  store i32 {depth}, ptr {depth_slot}, align 4");
        }
    }
}

/// Emit checked `i64` byte-size multiplication jumping to `fail_lbl` on overflow.
pub(crate) fn emit_checked_mul_bytes(
    out: &mut String,
    prefix: &str,
    lhs: &str,
    rhs: u64,
    out_reg: &str,
    fail_lbl: &str,
    ok_lbl: &str,
) {
    let _ = writeln!(
        out,
        "  %{prefix}_pair = call {{ i64, i1 }} @llvm.umul.with.overflow.i64(i64 {lhs}, i64 {rhs})"
    );
    let _ = writeln!(out, "  {out_reg} = extractvalue {{ i64, i1 }} %{prefix}_pair, 0");
    let _ = writeln!(out, "  %{prefix}_ovf = extractvalue {{ i64, i1 }} %{prefix}_pair, 1");
    let _ = writeln!(out, "  br i1 %{prefix}_ovf, label %{fail_lbl}, label %{ok_lbl}");
    let _ = writeln!(out, "{ok_lbl}:");
}
