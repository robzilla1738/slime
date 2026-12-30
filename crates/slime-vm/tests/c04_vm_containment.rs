//! Integration tests for `slime-vm` trap containment and lock poisoning (`C04`).

use slime_mir::containment::TrapKind;
use slime_mir::*;
use slime_vm::containment::{run_isolated_tasks, VmIsolatedTask, VmTaskOutcome};
use slime_vm::{NullCapabilities, Value, Vm, VmError};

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
fn thousand_vm_tasks_isolate_every_trap_code_with_source_line_and_cleanup_trap() {
    let mut m = Module::new("c04_vm");
    let ok = make_fn(&mut m, "ok_worker", &[("x", Type::I64)], Type::I64);
    let ret_l = m.functions[ok.index()].add_local("_ret", Type::I64, true, sp(0, 1));
    let bb = m.functions[ok.index()].add_block();
    m.functions[ok.index()].block_mut(bb).push(Statement::Assign {
        place: Place::local(ret_l),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedMul,
            lhs: Operand::Copy(Place::local(LocalId(0))),
            rhs: Operand::Const(ConstValue::I64(3)),
        },
        span: sp(1, 5),
    });
    m.functions[ok.index()].block_mut(bb).set_term(Terminator::Return {
        value: Operand::Copy(Place::local(ret_l)),
        span: sp(1, 6),
    });

    let traps = [
        (TrapCode::IntegerOverflow, add_trap_fn(&mut m, "t_ovf", TrapCode::IntegerOverflow, 11), 11),
        (TrapCode::DivideByZero, add_trap_fn(&mut m, "t_div", TrapCode::DivideByZero, 22), 22),
        (TrapCode::OutOfBounds, add_trap_fn(&mut m, "t_oob", TrapCode::OutOfBounds, 33), 33),
        (TrapCode::StaleHandle, add_trap_fn(&mut m, "t_stale", TrapCode::StaleHandle, 44), 44),
        (TrapCode::Panic, add_trap_fn(&mut m, "t_panic", TrapCode::Panic, 55), 55),
        (TrapCode::AssertFailed, add_trap_fn(&mut m, "t_assert", TrapCode::AssertFailed, 66), 66),
        (TrapCode::OutOfMemory, add_trap_fn(&mut m, "t_oom", TrapCode::OutOfMemory, 77), 77),
        (TrapCode::Unreachable, add_trap_fn(&mut m, "t_unreach", TrapCode::Unreachable, 88), 88),
        (TrapCode::Alignment, add_trap_fn(&mut m, "t_align", TrapCode::Alignment, 99), 99),
        (TrapCode::WrongTable, add_trap_fn(&mut m, "t_wrong", TrapCode::WrongTable, 110), 110),
        (TrapCode::InvalidEnumTag, add_trap_fn(&mut m, "t_tag", TrapCode::InvalidEnumTag, 121), 121),
        (TrapCode::InvalidRefinement, add_trap_fn(&mut m, "t_ref", TrapCode::InvalidRefinement, 132), 132),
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
        span: sp(1, 205),
    });

    let resolve = |s: Span| ("vm_worker.slime".to_owned(), s.start, 4);
    for (tidx, &(code, trap_fn, line)) in traps.iter().enumerate() {
        let fault_idx = (tidx * 83 + 7) % 1000;
        let mut tasks = Vec::with_capacity(1000);
        for i in 0..1000usize {
            if i == fault_idx {
                tasks.push(VmIsolatedTask {
                    task_id: i as u64 + 1,
                    func_id: trap_fn,
                    args: Vec::new(),
                    cleanups: vec![(cleanup_ok, Vec::new()), (cleanup_trap, Vec::new())],
                    lock_ids: Vec::new(),
                });
            } else {
                tasks.push(VmIsolatedTask {
                    task_id: i as u64 + 1,
                    func_id: ok,
                    args: vec![Value::I64(i as i64)],
                    cleanups: Vec::new(),
                    lock_ids: Vec::new(),
                });
            }
        }
        let (outcomes, report) = run_isolated_tasks(&m, &tasks, u64::MAX, resolve);
        assert_eq!(report.total_tasks, 1000);
        assert_eq!(report.completed_tasks, 999);
        assert_eq!(report.faulted_tasks, 1);
        assert_eq!(report.cleanups_ran, 2);
        assert_eq!(report.cleanup_traps, 1);
        assert_eq!(report.poisoned_locks, 0);

        for (i, out) in outcomes.iter().enumerate() {
            if i == fault_idx {
                let VmTaskOutcome::Failed(err) = out else {
                    panic!("expected fault for task {i}");
                };
                assert_eq!(err.trap_code, code);
                assert_eq!(err.source_file, "vm_worker.slime");
                assert_eq!(err.source_line, line);
                assert_eq!(err.cleanup_ran, 2);
                assert!(err.poisoned_locks.is_empty());
                let ct = err.cleanup_trap.as_ref().expect("double-trap recorded");
                assert_eq!(ct.code, TrapCode::AssertFailed);
                assert_eq!(ct.source_line, 205);
                assert_eq!(ct.remaining_cleanups_ran, 1);
            } else {
                assert_eq!(out, &VmTaskOutcome::Ok(Value::I64(i as i64 * 3)));
            }
        }
    }
}

#[test]
fn vm_lock_with_trap_poisons_lock_and_wakes_waiter_with_error() {
    let mut m = Module::new("c04_vm_lock_poison");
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
        code: TrapCode::DivideByZero,
        span: sp(1, 314),
    });
    let lk_with_i = add_intr(
        &mut m,
        "lk_with_i",
        &[("h", Type::U64), ("x", Type::U64)],
        Type::U64,
        MirIntrinsic::LockWith { elem_ty: Type::U64, callback: cb_trap },
    );
    let lk_acq_i = add_intr(&mut m, "lk_acq_i", &[("h", Type::U64)], Type::Unit, MirIntrinsic::LockAcquire);

    let lk_new = wrap_call(&mut m, "lk_new", lk_new_i, &[("v", Type::U64)], Type::U64);
    let lk_with = wrap_call(&mut m, "lk_with", lk_with_i, &[("h", Type::U64), ("x", Type::U64)], Type::U64);
    let lk_acq = wrap_call(&mut m, "lk_acq", lk_acq_i, &[("h", Type::U64)], Type::Unit);

    let mut vm = Vm::new(&m);
    let mut caps = NullCapabilities;
    let Value::U64(handle) = vm.call(lk_new, vec![Value::U64(7)], &mut caps, None).expect("lock new") else {
        panic!("expected lock handle");
    };
    let err = vm
        .call(lk_with, vec![Value::U64(handle), Value::U64(0)], &mut caps, None)
        .expect_err("callback traps");
    assert!(matches!(err, VmError::Trap { code: TrapCode::DivideByZero, .. }));
    let poison = vm.lock_poison_info(handle).expect("lock must be poisoned after trap");
    assert_eq!(poison.trap_code, TrapCode::DivideByZero);
    assert_eq!(poison.source_line, 0);
    assert_eq!(poison.source_span, Some(sp(1, 314)));
    let resolved = vm
        .resolve_lock_poison(handle, |s| ("vm_lock.slime".to_owned(), s.start, 1))
        .expect("resolved poison");
    assert_eq!(resolved.source_file, "vm_lock.slime");
    assert_eq!(resolved.source_line, 314);

    let waiter_err = vm
        .call(lk_acq, vec![Value::U64(handle)], &mut caps, None)
        .expect_err("waiter must observe poisoned lock error");
    assert!(waiter_err.to_string().contains("poisoned"), "got {waiter_err}");
}

#[test]
fn vm_lock_acquire_trap_poisons_lock_and_wakes_waiter() {
    let mut m = Module::new("c04_vm_lock_acq_poison");
    let lk_new_i = add_intr(&mut m, "lk_new_i", &[("v", Type::U64)], Type::U64, MirIntrinsic::LockNew { elem_ty: Type::U64 });
    let lk_acq_i = add_intr(&mut m, "lk_acq_i", &[("h", Type::U64)], Type::Unit, MirIntrinsic::LockAcquire);

    let lk_new = wrap_call(&mut m, "lk_new", lk_new_i, &[("v", Type::U64)], Type::U64);
    let lk_acq = wrap_call(&mut m, "lk_acq", lk_acq_i, &[("h", Type::U64)], Type::Unit);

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

    let mut vm = Vm::new(&m);
    let mut caps = NullCapabilities;
    let Value::U64(handle) = vm.call(lk_new, vec![Value::U64(1)], &mut caps, None).expect("new") else {
        panic!("expected handle");
    };
    let err = vm
        .call(holder, vec![Value::U64(handle)], &mut caps, None)
        .expect_err("holder traps");
    assert!(matches!(err, VmError::Trap { code: TrapCode::OutOfBounds, .. }));
    let poison = vm.lock_poison_info(handle).expect("LockAcquire trap must poison lock");
    assert_eq!(poison.trap_code, TrapCode::OutOfBounds);
    assert_eq!(poison.source_line, 0);
    assert_eq!(poison.source_span, Some(sp(1, 99)));
    let waiter_err = vm
        .call(lk_acq, vec![Value::U64(handle)], &mut caps, None)
        .expect_err("waiter sees poison");
    assert!(waiter_err.to_string().contains("poisoned"), "got {waiter_err}");
}

#[test]
fn vm_stack_limit_reports_stack_limit_kind() {
    let mut m = Module::new("c04_vm_stack");
    let rec_id = make_fn(&mut m, "rec", &[("n", Type::I64)], Type::I64);
    let ret_l = m.functions[rec_id.index()].add_local("_ret", Type::I64, true, sp(0, 1));
    let bb0 = m.functions[rec_id.index()].add_block();
    let bb1 = m.functions[rec_id.index()].add_block();
    m.functions[rec_id.index()].block_mut(bb0).set_term(Terminator::Call {
        callee: Operand::FuncRef(rec_id),
        args: vec![Operand::Copy(Place::local(LocalId(0)))],
        dst: Some(Place::local(ret_l)),
        next: bb1,
        span: sp(1, 50),
    });
    m.functions[rec_id.index()].block_mut(bb1).set_term(Terminator::Return {
        value: Operand::Copy(Place::local(ret_l)),
        span: sp(1, 51),
    });
    let (outcomes, _) = run_isolated_tasks(
        &m,
        &[VmIsolatedTask {
            task_id: 1,
            func_id: rec_id,
            args: vec![Value::I64(1)],
            cleanups: Vec::new(),
            lock_ids: Vec::new(),
        }],
        u64::MAX,
        |s| ("rec.slime".to_owned(), s.start, 1),
    );
    let VmTaskOutcome::Failed(err) = &outcomes[0] else {
        panic!("expected stack limit trap");
    };
    assert_eq!(err.trap_code, TrapCode::OutOfMemory);
    assert_eq!(err.kind, TrapKind::StackLimit);
}
