//! Task-level trap containment for `slime-vm`.
//!
//! Runs a batch of MIR tasks under `ContainmentPolicy::IsolateTask`: any trap
//! ends only the faulting task, executes its LIFO cleanup handlers (capturing
//! double-traps without skipping remaining drops), poisons any held locks, and
//! returns a typed [`TaskFailureError`] with exact source coordinates while
//! healthy siblings complete normally.

use slime_mir::containment::{
    CleanupTrapInfo, ContainmentReport, LockPoisonError, TaskFailureError, TrapKind,
};
use slime_mir::{FuncId, Span, TrapCode, TrapFrame};

use crate::caps::NullCapabilities;
use crate::value::Value;
use crate::vm::{Vm, VmError, VmImage};

/// Specification for one isolated VM task.
#[derive(Clone, Debug)]
pub struct VmIsolatedTask {
    /// Caller-chosen logical task identifier.
    pub task_id: u64,
    /// MIR function to execute.
    pub func_id: FuncId,
    /// Arguments passed to `func_id`.
    pub args: Vec<Value>,
    /// Cleanup functions `(cleanup_fn, args)` registered in acquisition order;
    /// executed in reverse (LIFO) order on exit or trap.
    pub cleanups: Vec<(FuncId, Vec<Value>)>,
    /// Lock handles acquired by this task for automatic poisoned release on trap.
    pub lock_ids: Vec<u64>,
}

/// Outcome of one isolated VM task.
#[derive(Clone, Debug, PartialEq)]
pub enum VmTaskOutcome {
    /// Task returned normally.
    Ok(Value),
    /// Task trapped and was contained without affecting siblings.
    Failed(TaskFailureError),
}

/// Execute a batch of independent VM tasks against `module`, isolating every
/// trap to the task that faulted and reporting exact source lines via `resolve_span`.
pub fn run_isolated_tasks(
    module: &slime_mir::Module,
    tasks: &[VmIsolatedTask],
    max_memory_bytes: u64,
    resolve_span: impl Fn(Span) -> (String, u32, u32),
) -> (Vec<VmTaskOutcome>, ContainmentReport) {
    let image = VmImage::new(module);
    let mut outcomes = Vec::with_capacity(tasks.len());
    let mut report = ContainmentReport {
        total_tasks: tasks.len(),
        ..ContainmentReport::default()
    };

    for spec in tasks {
        let mut vm = image.instantiate();
        if max_memory_bytes < u64::MAX {
            vm.set_max_memory_bytes(max_memory_bytes);
        }
        let mut caps = NullCapabilities;
        let (ok_val, mut primary) = match vm.call(spec.func_id, spec.args.clone(), &mut caps, None) {
            Ok(v) => (Some(v), None),
            Err(err) => (None, Some(vm_error_to_failure(&vm, spec.task_id, err, &resolve_span))),
        };

        let mut cleanup_ran = 0usize;
        let mut first_cleanup_trap: Option<CleanupTrapInfo> = None;
        let total_cleanups = spec.cleanups.len();
        for (idx, (cf, cargs)) in spec.cleanups.iter().rev().enumerate() {
            cleanup_ran += 1;
            if let Err(err) = vm.call(*cf, cargs.clone(), &mut caps, None) {
                let cfail = vm_error_to_failure(&vm, spec.task_id, err, &resolve_span);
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
            vm.abort_once_locks_for_task(vm.task_id);
            err.cleanup_ran = cleanup_ran;
            err.cleanup_trap = first_cleanup_trap;
            for &lid in spec.lock_ids.iter().rev() {
                if vm.locks.contains_key(&lid) {
                    vm.poison_lock(lid, err.poison_error(lid));
                    err.poisoned_locks.push(lid);
                    report.poisoned_locks += 1;
                }
            }
            report.faulted_tasks += 1;
            outcomes.push(VmTaskOutcome::Failed(err));
        } else if let Some(val) = ok_val {
            report.completed_tasks += 1;
            outcomes.push(VmTaskOutcome::Ok(val));
        }
    }

    (outcomes, report)
}

impl<'m> Vm<'m> {
    /// Return poison metadata recorded when a faulting task unwound `lock_id`.
    pub fn lock_poison_info(&self, lock_id: u64) -> Option<&LockPoisonError> {
        self.poisoned_locks.get(&lock_id)
    }

    /// Resolve a lock's poison record through a caller-supplied `SourceMap` resolver.
    pub fn resolve_lock_poison(
        &self,
        lock_id: u64,
        resolve_span: impl Fn(Span) -> (String, u32, u32),
    ) -> Option<LockPoisonError> {
        let mut info = self.poisoned_locks.get(&lock_id)?.clone();
        if info.source_line == 0 {
            if let Some(sp) = info.source_span {
                let (file, line, _) = resolve_span(sp);
                info.source_file = file;
                info.source_line = line;
            }
        }
        Some(info)
    }

    /// Mark an existing lock poisoned and release ownership.
    pub fn poison_lock(&mut self, lock_id: u64, err: LockPoisonError) {
        if let Some(lk) = self.locks.get_mut(&lock_id) {
            lk.locked = false;
            lk.owner = None;
            lk.waiters.clear();
        }
        self.poisoned_locks.insert(lock_id, err);
    }

    /// Clear poison metadata on `lock_id` and return the prior record, if any.
    pub fn clear_lock_poison(&mut self, lock_id: u64) -> Option<LockPoisonError> {
        self.poisoned_locks.remove(&lock_id)
    }
}

fn vm_error_to_failure(
    vm: &Vm<'_>,
    task_id: u64,
    err: VmError,
    resolve_span: &impl Fn(Span) -> (String, u32, u32),
) -> TaskFailureError {
    let (code, span, message) = match err {
        VmError::Trap {
            code,
            message,
            span,
        } => (code, span, message),
        VmError::Runtime(msg) => (TrapCode::Panic, Span::synthetic(), msg),
    };
    let (source_file, source_line, source_col) = resolve_span(span);
    let (function, stack) = match vm.last_trap() {
        Some(detail) => {
            let frames: Vec<TrapFrame> = detail
                .stack
                .iter()
                .map(|&(fid, sp)| {
                    let (file, line, col) = resolve_span(sp);
                    let name = vm
                        .module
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
