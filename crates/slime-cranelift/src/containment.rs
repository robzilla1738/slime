//! Task-level trap containment for the Cranelift JIT backend.
//!
//! Runs a batch of compiled JIT tasks under `ContainmentPolicy::IsolateTask`:
//! every trap code returned by compiled code ends only the faulting task,
//! runs LIFO cleanup callbacks (recording secondary cleanup traps without
//! skipping remaining drops), releases held locks poisoned, and delivers a
//! typed [`TaskFailureError`] with exact source coordinates while healthy
//! siblings finish normally.

use slime_mir::containment::{CleanupTrapInfo, ContainmentReport, TaskFailureError, TrapKind};
use slime_mir::{FuncId, Span, TrapCode, TrapFrame};
use slime_vm::{NullCapabilities, Value};

use crate::session::{CraneliftError, LiveSession};

/// Specification for one isolated Cranelift JIT task.
#[derive(Clone, Debug)]
pub struct JitIsolatedTask {
    /// Caller-chosen logical task identifier.
    pub task_id: u64,
    /// Compiled MIR function ID to invoke.
    pub func_id: FuncId,
    /// Arguments passed to `func_id`.
    pub args: Vec<Value>,
    /// Cleanup callbacks `(func_id, args)` executed in LIFO order on exit or trap.
    pub cleanups: Vec<(FuncId, Vec<Value>)>,
    /// Lock handles attributed to this task if it traps while holding them.
    pub lock_ids: Vec<u64>,
}

/// Outcome of one isolated Cranelift JIT task.
#[derive(Clone, Debug, PartialEq)]
pub enum JitTaskOutcome {
    /// Task returned normally with value `Value`.
    Ok(Value),
    /// Task trapped and was contained to itself.
    Failed(TaskFailureError),
}

/// Execute a batch of JIT tasks on `session`, containing every trap to the
/// task that faulted and resolving exact source lines via `resolve_span`.
pub fn run_isolated_jit_tasks(
    session: &mut LiveSession,
    tasks: &[JitIsolatedTask],
    resolve_span: impl Fn(Span) -> (String, u32, u32),
) -> (Vec<JitTaskOutcome>, ContainmentReport) {
    let mut outcomes = Vec::with_capacity(tasks.len());
    let mut report = ContainmentReport {
        total_tasks: tasks.len(),
        ..ContainmentReport::default()
    };

    let mut caps = NullCapabilities;
    for spec in tasks {
        let (ok_val, mut primary) = match session.call(spec.func_id, spec.args.clone(), &mut caps) {
            Ok(v) => (Some(v), None),
            Err(err) => (None, Some(jit_error_to_failure(session, spec.task_id, err, &resolve_span))),
        };

        let mut cleanup_ran = 0usize;
        let mut first_cleanup_trap: Option<CleanupTrapInfo> = None;
        let total_cleanups = spec.cleanups.len();
        for (idx, (cf, cargs)) in spec.cleanups.iter().rev().enumerate() {
            cleanup_ran += 1;
            if let Err(err) = session.call(*cf, cargs.clone(), &mut caps) {
                let cfail = jit_error_to_failure(session, spec.task_id, err, &resolve_span);
                if first_cleanup_trap.is_none() {
                    first_cleanup_trap = Some(CleanupTrapInfo {
                        code: cfail.trap_code,
                        kind: cfail.kind,
                        source_file: cfail.source_file,
                        source_line: cfail.source_line,
                        source_col: cfail.source_col,
                        message: cfail.message,
                        remaining_cleanups_ran: total_cleanups.saturating_sub(idx + 1),
                    });
                }
            }
        }
        report.cleanups_ran += cleanup_ran;
        if first_cleanup_trap.is_some() {
            report.cleanup_traps += 1;
        }

        if primary.is_none() {
            if let Some(ref ct) = first_cleanup_trap {
                primary = Some(TaskFailureError {
                    task_id: spec.task_id,
                    trap_code: ct.code,
                    kind: TrapKind::CleanupTrap,
                    source_file: ct.source_file.clone(),
                    source_line: ct.source_line,
                    source_col: ct.source_col,
                    function: String::new(),
                    message: ct.message.clone(),
                    cleanup_ran,
                    cleanup_trap: first_cleanup_trap.clone(),
                    poisoned_locks: Vec::new(),
                    stack: Vec::new(),
                });
            }
        }

        if let Some(mut err) = primary {
            err.cleanup_ran = cleanup_ran;
            err.cleanup_trap = first_cleanup_trap;
            for &lid in spec.lock_ids.iter().rev() {
                let info = slime_tasks::LockPoisonInfo {
                    lock_id: lid,
                    poisoned_by_task: slime_tasks::TaskId(spec.task_id),
                    trap_code: err.trap_code as u32,
                    source_file: err.source_file.clone(),
                    source_line: err.source_line,
                    message: err.message.clone(),
                };
                if session.host.sync.poison_lock(lid, info) {
                    err.poisoned_locks.push(lid);
                    report.poisoned_locks += 1;
                }
            }
            report.faulted_tasks += 1;
            outcomes.push(JitTaskOutcome::Failed(err));
        } else if let Some(val) = ok_val {
            report.completed_tasks += 1;
            outcomes.push(JitTaskOutcome::Ok(val));
        }
    }

    (outcomes, report)
}

fn jit_error_to_failure(
    session: &LiveSession,
    task_id: u64,
    err: CraneliftError,
    resolve_span: &impl Fn(Span) -> (String, u32, u32),
) -> TaskFailureError {
    let (code, span, message) = match err {
        CraneliftError::Trap {
            code,
            message,
            span,
        } => (code, span, message),
        CraneliftError::VerifyFault(vf) => (TrapCode::OutOfBounds, Span::synthetic(), vf.to_string()),
        other => (TrapCode::Panic, Span::synthetic(), other.to_string()),
    };
    let (source_file, source_line, source_col) = resolve_span(span);
    let module = session.module();
    let (function, stack) = match session.last_trap() {
        Some(detail) => {
            let frames: Vec<TrapFrame> = detail
                .stack
                .iter()
                .map(|&(fid, sp)| {
                    let (file, line, col) = resolve_span(sp);
                    let name = module
                        .functions
                        .get(fid.index())
                        .map(|f| f.name.clone())
                        .unwrap_or_default();
                    TrapFrame {
                        function: name,
                        file,
                        line,
                        col,
                    }
                })
                .collect();
            let top = frames.first().map(|f| f.function.clone()).unwrap_or_default();
            (top, frames)
        }
        None => (String::new(), Vec::new()),
    };
    let kind = if code == TrapCode::OutOfMemory && message.contains("call depth") {
        TrapKind::StackLimit
    } else if code == TrapCode::OutOfMemory {
        TrapKind::MemoryLimit
    } else {
        TrapKind::from_trap_code(code)
    };
    TaskFailureError {
        task_id,
        trap_code: code,
        kind,
        source_file,
        source_line,
        source_col,
        function,
        message,
        cleanup_ran: 0,
        cleanup_trap: None,
        poisoned_locks: Vec::new(),
        stack,
    }
}
