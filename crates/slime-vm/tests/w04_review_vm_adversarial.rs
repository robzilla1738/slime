//! Independent blind adversarial tests for `slime-vm` execution snapshots and
//! S04 `CompactFrameBuf` validation/rebasing.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;
use std::panic::{catch_unwind, AssertUnwindSafe};

use slime_mir::{
    BlockId, ConstValue, FuncId, Function, LocalId, Module, Operand, Place, Rvalue, Span,
    Statement, Terminator, Type,
};
use slime_vm::{
    rebase_compact_frame_snapshot, NullCapabilities, ParkedWaitKind, Value, Vm,
    VmCompactFrameSnapshot, VmPendingStartSnapshot, VmSchedulerSnapshot, VmTaskSnapshot,
};

fn simple_module() -> Module {
    let span = Span::synthetic();
    let mut m = Module::new("w04_rev_vm");
    let mut f = Function::new("main", Type::I32, span);
    let x = f.add_local("x", Type::I32, false, span);
    let b0 = f.add_block();
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(x),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::I32(42))),
        span,
    });
    f.block_mut(b0).set_term(Terminator::Return {
        value: Operand::Copy(Place::local(x)),
        span,
    });
    m.add_function(f);
    m
}

fn minimal_task_snap() -> VmTaskSnapshot {
    VmTaskSnapshot {
        parent: None,
        scope_id: None,
        base_depth: 0,
        top_depth: 0,
        started: false,
        terminal: false,
        cancelled: false,
        is_slot_priority: false,
        wait_kind: ParkedWaitKind::None,
        saved_frames: None,
        wait: None,
        committed: None,
        pending_start: None,
        lock_guards: None,
        pending_trap: None,
        polled_at_gen: 0,
    }
}

/// `restore_exec_snapshot` must reject out-of-range `pending_start.func_id` instead of
/// accepting it and panicking when the scheduler dispatches the task.
#[test]
fn adv_vm_restore_rejects_oob_pending_start_func_id() {
    let m = simple_module();
    let vm = Vm::new(&m);
    let mut snap = vm.capture_exec_snapshot(false, 0).unwrap();
    let mut t = minimal_task_snap();
    t.pending_start = Some(VmPendingStartSnapshot {
        func_id: FuncId(999),
        context: 0,
        on_cancel: None,
        discard: None,
    });
    let mut tasks = BTreeMap::new();
    tasks.insert(1, t);
    snap.scheduler = Some(VmSchedulerSnapshot {
        root_task: 1,
        active_task: 1,
        tasks,
        scopes: BTreeMap::new(),
        ready: vec![1],
        priority_ready: Vec::new(),
        timers: Vec::new(),
        net_waiters: Vec::new(),
        chan_net_waiters: BTreeMap::new(),
        net_progress_gen: 1,
        quantum_yielded: Vec::new(),
        virtual_now_ns: 0,
        yield_quantum: 256,
        next_inline_scope: u64::MAX,
    });
    let res = Vm::restore_exec_snapshot(&m, snap);
    assert!(res.is_err(), "restore_exec_snapshot accepted OOB pending_start.func_id");
}

/// `restore_exec_snapshot` must reject truncated `frame.locals` instead of panicking on resume.
#[test]
fn adv_vm_restore_rejects_short_frame_locals() {
    let m = simple_module();
    let mut vm = Vm::new(&m);
    let mut caps = NullCapabilities;
    let status = vm.call_by_name_until_step("main", vec![], 1, &mut caps).unwrap();
    assert!(matches!(status, slime_vm::VmCallStatus::Paused { .. }));
    let mut snap = vm.capture_exec_snapshot(false, 0).unwrap();
    snap.frames[0].locals.clear();
    let res = Vm::restore_exec_snapshot(&m, snap);
    match res {
        Err(_) => {}
        Ok(mut restored) => {
            let run = catch_unwind(AssertUnwindSafe(|| {
                restored.resume_until_step(false, 0, 100, &mut caps)
            }));
            assert!(
                matches!(run, Ok(Err(_))),
                "short frame.locals panicked or succeeded instead of returning Err: {run:?}"
            );
        }
    }
}

/// `rebase_compact_frame_snapshot` must reject malformed compact frame bytes with `Err`.
#[test]
fn adv_vm_rebase_compact_frame_malformed_bytes_no_panic() {
    let cf = VmCompactFrameSnapshot {
        frame_count: 1,
        bytes: vec![0xff, 0x01],
        cold: None,
    };
    let res = catch_unwind(AssertUnwindSafe(|| {
        rebase_compact_frame_snapshot(
            &cf,
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
        )
    }));
    assert!(
        matches!(res, Ok(Err(_))),
        "rebase_compact_frame_snapshot must return Err on malformed bytes: {res:?}"
    );
}

/// `restore_exec_snapshot` with `resume_active=true` and `base_depth > frames.len()`
/// or invalid `saved_frames` must return `Err`, not panic.
#[test]
fn adv_vm_restore_rejects_inconsistent_task_base_depth_and_saved_frames() {
    let m = simple_module();
    let vm = Vm::new(&m);
    let mut snap = vm.capture_exec_snapshot(true, 10).unwrap();
    let mut t = minimal_task_snap();
    t.started = true;
    t.base_depth = 99;
    t.saved_frames = Some(VmCompactFrameSnapshot {
        frame_count: 1,
        bytes: vec![0xfe],
        cold: None,
    });
    let mut tasks = BTreeMap::new();
    tasks.insert(1, t);
    snap.scheduler = Some(VmSchedulerSnapshot {
        root_task: 1,
        active_task: 1,
        tasks,
        scopes: BTreeMap::new(),
        ready: Vec::new(),
        priority_ready: Vec::new(),
        timers: Vec::new(),
        net_waiters: Vec::new(),
        chan_net_waiters: BTreeMap::new(),
        net_progress_gen: 1,
        quantum_yielded: Vec::new(),
        virtual_now_ns: 0,
        yield_quantum: 256,
        next_inline_scope: u64::MAX,
    });
    let res = Vm::restore_exec_snapshot(&m, snap);
    assert!(
        res.is_err(),
        "restore_exec_snapshot accepted inconsistent base_depth=99 and malformed saved_frames"
    );
    let _ = (BlockId(0), LocalId(0), Value::Unit);
}
