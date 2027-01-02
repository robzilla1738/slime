//! Integration tests for Cranelift JIT trap containment and lock poisoning (`C04`).

use slime_cranelift::containment::{run_isolated_jit_tasks, JitIsolatedTask, JitTaskOutcome};
use slime_cranelift::{JitOptions, LiveSession};
use slime_mir::containment::TrapKind;
use slime_mir::*;
use slime_vm::{NullCapabilities, Value};

fn sp(file: u32, line: u32) -> Span {
    Span::new(file, line, line.saturating_add(1))
}

fn make_fn(m: &mut Module, name: &str, params: &[(&str, Type)], ret: Type) -> FuncId {
    let mut f = Function::new(name, ret, sp(0, 1));
    f.is_pub = true;
    for (pname, pty) in params {
        f.add_param(*pname, pty.clone(), false, sp(0, 1));
    }
    m.add_function(f)
}

fn add_trap_fn(m: &mut Module, name: &str, code: TrapCode, line: u32) -> FuncId {
    let fid = make_fn(m, name, &[], Type::I64);
    let bb = m.functions[fid.index()].add_block();
    m.functions[fid.index()].block_mut(bb).set_term(Terminator::Trap {
        code,
        span: sp(1, line),
    });
    fid
}

fn add_intr(m: &mut Module, name: &str, params: &[(&str, Type)], ret: Type, intr: MirIntrinsic) -> FuncId {
    let fid = make_fn(m, name, params, ret);
    m.functions[fid.index()].intrinsic = Some(intr);
    fid
}

fn wrap_call(m: &mut Module, name: &str, callee: FuncId, params: &[(&str, Type)], ret: Type) -> FuncId {
    let fid = make_fn(m, name, params, ret.clone());
    let ret_local = if matches!(ret, Type::Unit) {
        None
    } else {
        Some(m.functions[fid.index()].add_local("_ret", ret.clone(), true, sp(0, 1)))
    };
    let args: Vec<Operand> = (0..params.len())
        .map(|i| Operand::Copy(Place::local(LocalId(i as u32))))
        .collect();
    let bb0 = m.functions[fid.index()].add_block();
    let bb1 = m.functions[fid.index()].add_block();
    m.functions[fid.index()].block_mut(bb0).set_term(Terminator::Call {
        callee: Operand::FuncRef(callee),
        args,
        dst: ret_local.map(Place::local),
        next: bb1,
        span: sp(1, 10),
    });
    let rv = ret_local
        .map(|l| Operand::Copy(Place::local(l)))
        .unwrap_or(Operand::Const(ConstValue::Unit));
    m.functions[fid.index()].block_mut(bb1).set_term(Terminator::Return {
        value: rv,
        span: sp(1, 11),
    });
    fid
}

#[test]
fn thousand_jit_tasks_isolate_every_trap_code_with_source_line_and_cleanup_trap() {
    let mut m = Module::new("c04_jit");
    let ok = make_fn(&mut m, "ok_worker", &[("x", Type::I64)], Type::I64);
    let ret_l = m.functions[ok.index()].add_local("_ret", Type::I64, true, sp(0, 1));
    let bb = m.functions[ok.index()].add_block();
    m.functions[ok.index()].block_mut(bb).push(Statement::Assign {
        place: Place::local(ret_l),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedMul,
            lhs: Operand::Copy(Place::local(LocalId(0))),
            rhs: Operand::Const(ConstValue::I64(5)),
        },
        span: sp(1, 5),
    });
    m.functions[ok.index()].block_mut(bb).set_term(Terminator::Return {
        value: Operand::Copy(Place::local(ret_l)),
        span: sp(1, 6),
    });

    let traps = [
        (TrapCode::IntegerOverflow, add_trap_fn(&mut m, "j_ovf", TrapCode::IntegerOverflow, 12), 12),
        (TrapCode::DivideByZero, add_trap_fn(&mut m, "j_div", TrapCode::DivideByZero, 24), 24),
        (TrapCode::OutOfBounds, add_trap_fn(&mut m, "j_oob", TrapCode::OutOfBounds, 36), 36),
        (TrapCode::StaleHandle, add_trap_fn(&mut m, "j_stale", TrapCode::StaleHandle, 48), 48),
        (TrapCode::Panic, add_trap_fn(&mut m, "j_panic", TrapCode::Panic, 60), 60),
        (TrapCode::AssertFailed, add_trap_fn(&mut m, "j_assert", TrapCode::AssertFailed, 72), 72),
        (TrapCode::OutOfMemory, add_trap_fn(&mut m, "j_oom", TrapCode::OutOfMemory, 84), 84),
        (TrapCode::Unreachable, add_trap_fn(&mut m, "j_unreach", TrapCode::Unreachable, 96), 96),
        (TrapCode::Alignment, add_trap_fn(&mut m, "j_align", TrapCode::Alignment, 108), 108),
        (TrapCode::WrongTable, add_trap_fn(&mut m, "j_wrong", TrapCode::WrongTable, 120), 120),
        (TrapCode::InvalidEnumTag, add_trap_fn(&mut m, "j_tag", TrapCode::InvalidEnumTag, 132), 132),
        (TrapCode::InvalidRefinement, add_trap_fn(&mut m, "j_ref", TrapCode::InvalidRefinement, 144), 144),
    ];

    let cleanup_ok = make_fn(&mut m, "cleanup_ok", &[], Type::Unit);
    let cbb = m.functions[cleanup_ok.index()].add_block();
    m.functions[cleanup_ok.index()].block_mut(cbb).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: sp(1, 200),
    });

    let cleanup_trap = make_fn(&mut m, "cleanup_trap", &[], Type::Unit);
    let tbb = m.functions[cleanup_trap.index()].add_block();
    m.functions[cleanup_trap.index()].block_mut(tbb).set_term(Terminator::Trap {
        code: TrapCode::AssertFailed,
        span: sp(1, 209),
    });

    let mut session = LiveSession::new(m, JitOptions::default()).expect("jit session");
    let resolve = |s: Span| ("jit_worker.slime".to_owned(), s.start, 2);

    for (idx, &(code, trap_fn, line)) in traps.iter().enumerate() {
        let fault_idx = (idx * 97 + 13) % 1000;
        let mut tasks = Vec::with_capacity(1000);
        for i in 0..1000usize {
            if i == fault_idx {
                tasks.push(JitIsolatedTask {
                    task_id: i as u64 + 1,
                    func_id: trap_fn,
                    args: Vec::new(),
                    cleanups: vec![(cleanup_ok, Vec::new()), (cleanup_trap, Vec::new())],
                    lock_ids: Vec::new(),
                });
            } else {
                tasks.push(JitIsolatedTask {
                    task_id: i as u64 + 1,
                    func_id: ok,
                    args: vec![Value::I64(i as i64)],
                    cleanups: Vec::new(),
                    lock_ids: Vec::new(),
                });
            }
        }
        let (outcomes, report) = run_isolated_jit_tasks(&mut session, &tasks, resolve);
        assert_eq!(report.total_tasks, 1000);
        assert_eq!(report.completed_tasks, 999);
        assert_eq!(report.faulted_tasks, 1);
        assert_eq!(report.cleanups_ran, 2);
        assert_eq!(report.cleanup_traps, 1);
        assert_eq!(report.poisoned_locks, 0);
        for (i, out) in outcomes.iter().enumerate() {
            if i == fault_idx {
                let JitTaskOutcome::Failed(err) = out else {
                    panic!("expected fault for task {i}");
                };
                assert_eq!(err.trap_code, code);
                assert_eq!(err.source_file, "jit_worker.slime");
                assert_eq!(err.source_line, line);
                assert_eq!(err.cleanup_ran, 2);
                assert!(err.poisoned_locks.is_empty());
                let ct = err.cleanup_trap.as_ref().expect("cleanup trap");
                assert_eq!(ct.code, TrapCode::AssertFailed);
                assert_eq!(ct.source_line, 209);
                assert_eq!(ct.remaining_cleanups_ran, 1);
            } else {
                assert_eq!(out, &JitTaskOutcome::Ok(Value::I64(i as i64 * 5)));
            }
        }
    }
    assert_eq!(session.alloc_count(), session.free_count());
}

#[test]
fn jit_lock_with_trap_poisons_lock_and_next_waiter_fails_typed() {
    let mut m = Module::new("c04_jit_lock");
    let lk_new_i = add_intr(&mut m, "lk_new_i", &[("v", Type::U64)], Type::U64, MirIntrinsic::LockNew { elem_ty: Type::U64 });
    let cb_trap = make_fn(
        &mut m,
        "cb_trap",
        &[
            ("slot", Type::Ref { mutable: true, inner: Box::new(Type::U64) }),
            ("extra", Type::U64),
        ],
        Type::U64,
    );
    let bb = m.functions[cb_trap.index()].add_block();
    m.functions[cb_trap.index()].block_mut(bb).set_term(Terminator::Trap {
        code: TrapCode::OutOfBounds,
        span: sp(1, 412),
    });
    let lk_with_i = add_intr(
        &mut m,
        "lk_with_i",
        &[("h", Type::U64), ("x", Type::U64)],
        Type::U64,
        MirIntrinsic::LockWith { elem_ty: Type::U64, callback: cb_trap },
    );
    let lk_acq_i = add_intr(&mut m, "lk_acq_i", &[("h", Type::U64)], Type::Unit, MirIntrinsic::LockAcquire);
    let lk_drop_i = add_intr(&mut m, "lk_drop_i", &[("h", Type::U64)], Type::Unit, MirIntrinsic::LockDrop { elem_ty: Type::U64, drop_fn: None });

    let lk_new = wrap_call(&mut m, "lk_new", lk_new_i, &[("v", Type::U64)], Type::U64);
    let lk_with = wrap_call(&mut m, "lk_with", lk_with_i, &[("h", Type::U64), ("x", Type::U64)], Type::U64);
    let lk_acq = wrap_call(&mut m, "lk_acq", lk_acq_i, &[("h", Type::U64)], Type::Unit);
    let lk_drop = wrap_call(&mut m, "lk_drop", lk_drop_i, &[("h", Type::U64)], Type::Unit);

    let mut session = LiveSession::new(m, JitOptions::default()).expect("jit session");
    let mut caps = NullCapabilities;
    let Value::U64(handle) = session.call(lk_new, vec![Value::U64(9)], &mut caps).expect("lk_new") else {
        panic!("expected lock handle");
    };
    let err = session
        .call(lk_with, vec![Value::U64(handle), Value::U64(0)], &mut caps)
        .expect_err("callback traps");
    assert!(matches!(err, slime_cranelift::CraneliftError::Trap { code: TrapCode::OutOfBounds, .. }));
    let waiter_err = session
        .call(lk_acq, vec![Value::U64(handle)], &mut caps)
        .expect_err("waiter must observe poison error");
    assert!(waiter_err.to_string().contains("poisoned"), "got {waiter_err}");
    assert!(waiter_err.to_string().contains("file#"), "missing honest offset location: {waiter_err}");
    session.call(lk_drop, vec![Value::U64(handle)], &mut caps).expect("drop");
    assert_eq!(session.alloc_count(), session.free_count());
}

#[test]
fn jit_lock_acquire_trap_poisons_lock_and_next_waiter_fails_typed() {
    let mut m = Module::new("c04_jit_lock_acq");
    let lk_new_i = add_intr(&mut m, "lk_new_i", &[("v", Type::U64)], Type::U64, MirIntrinsic::LockNew { elem_ty: Type::U64 });
    let lk_acq_i = add_intr(&mut m, "lk_acq_i", &[("h", Type::U64)], Type::Unit, MirIntrinsic::LockAcquire);
    let lk_drop_i = add_intr(&mut m, "lk_drop_i", &[("h", Type::U64)], Type::Unit, MirIntrinsic::LockDrop { elem_ty: Type::U64, drop_fn: None });

    let lk_new = wrap_call(&mut m, "lk_new", lk_new_i, &[("v", Type::U64)], Type::U64);
    let lk_acq = wrap_call(&mut m, "lk_acq", lk_acq_i, &[("h", Type::U64)], Type::Unit);
    let lk_drop = wrap_call(&mut m, "lk_drop", lk_drop_i, &[("h", Type::U64)], Type::Unit);

    let holder = make_fn(&mut m, "holder_trap", &[("h", Type::U64)], Type::Unit);
    let b0 = m.functions[holder.index()].add_block();
    let b1 = m.functions[holder.index()].add_block();
    m.functions[holder.index()].block_mut(b0).set_term(Terminator::Call {
        callee: Operand::FuncRef(lk_acq_i),
        args: vec![Operand::Copy(Place::local(LocalId(0)))],
        dst: None,
        next: b1,
        span: sp(1, 10),
    });
    m.functions[holder.index()].block_mut(b1).set_term(Terminator::Trap {
        code: TrapCode::OutOfBounds,
        span: sp(1, 99),
    });

    let mut session = LiveSession::new(m, JitOptions::default()).expect("jit session");
    let mut caps = NullCapabilities;
    let Value::U64(handle) = session.call(lk_new, vec![Value::U64(9)], &mut caps).expect("lk_new") else {
        panic!("expected lock handle");
    };
    let err = session
        .call(holder, vec![Value::U64(handle)], &mut caps)
        .expect_err("holder traps");
    assert!(matches!(err, slime_cranelift::CraneliftError::Trap { code: TrapCode::OutOfBounds, .. }));
    let waiter_err = session
        .call(lk_acq, vec![Value::U64(handle)], &mut caps)
        .expect_err("waiter must observe poison error");
    assert!(waiter_err.to_string().contains("poisoned"), "got {waiter_err}");
    session.call(lk_drop, vec![Value::U64(handle)], &mut caps).expect("drop");
    assert_eq!(session.alloc_count(), session.free_count());
}

#[test]
fn jit_stack_limit_reports_stack_limit_kind() {
    let mut m = Module::new("c04_jit_stack");
    let rec_id = make_fn(&mut m, "rec", &[("n", Type::I64)], Type::I64);
    let ret_l = m.functions[rec_id.index()].add_local("_ret", Type::I64, true, sp(0, 1));
    let bb0 = m.functions[rec_id.index()].add_block();
    let bb1 = m.functions[rec_id.index()].add_block();
    m.functions[rec_id.index()].block_mut(bb0).set_term(Terminator::Call {
        callee: Operand::FuncRef(rec_id),
        args: vec![Operand::Copy(Place::local(LocalId(0)))],
        dst: Some(Place::local(ret_l)),
        next: bb1,
        span: sp(1, 55),
    });
    m.functions[rec_id.index()].block_mut(bb1).set_term(Terminator::Return {
        value: Operand::Copy(Place::local(ret_l)),
        span: sp(1, 56),
    });
    let mut session = LiveSession::new(m, JitOptions::default()).expect("jit session");
    let (outcomes, _) = run_isolated_jit_tasks(
        &mut session,
        &[JitIsolatedTask {
            task_id: 1,
            func_id: rec_id,
            args: vec![Value::I64(1)],
            cleanups: Vec::new(),
            lock_ids: Vec::new(),
        }],
        |s| ("jit_rec.slime".to_owned(), s.start, 1),
    );
    let JitTaskOutcome::Failed(err) = &outcomes[0] else {
        panic!("expected stack limit trap");
    };
    assert_eq!(err.trap_code, TrapCode::OutOfMemory);
    assert_eq!(err.kind, TrapKind::StackLimit);
}
