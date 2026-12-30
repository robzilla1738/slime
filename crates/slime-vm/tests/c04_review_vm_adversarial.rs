//! Independent blind adversarial tests for `slime-vm` containment (`C04`).

use slime_mir::*;
use slime_vm::containment::{run_isolated_tasks, VmIsolatedTask, VmTaskOutcome};
use slime_vm::{NullCapabilities, Value, Vm, VmError};

fn sp(file: u32, byte_off: u32) -> Span {
    Span::new(file, byte_off, byte_off.saturating_add(1))
}

fn make_fn(m: &mut Module, name: &str, params: &[(&str, Type)], ret: Type) -> FuncId {
    let mut f = Function::new(name, ret, sp(0, 1));
    f.is_pub = true;
    for (pname, pty) in params {
        f.add_param(*pname, pty.clone(), false, sp(0, 1));
    }
    m.add_function(f)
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
fn review_vm_lock_acquire_trap_must_release_and_poison_lock() {
    let mut m = Module::new("c04_rev_vm_acq");
    let lk_new_i = add_intr(&mut m, "lk_new_i", &[("v", Type::U64)], Type::U64, MirIntrinsic::LockNew { elem_ty: Type::U64 });
    let lk_acq_i = add_intr(&mut m, "lk_acq_i", &[("h", Type::U64)], Type::Unit, MirIntrinsic::LockAcquire);

    let holder = make_fn(&mut m, "holder", &[("h", Type::U64)], Type::Unit);
    let b0 = m.functions[holder.index()].add_block();
    let b1 = m.functions[holder.index()].add_block();
    m.functions[holder.index()].block_mut(b0).set_term(Terminator::Call {
        callee: Operand::FuncRef(lk_acq_i),
        args: vec![Operand::Copy(Place::local(LocalId(0)))],
        dst: None,
        next: b1,
        span: sp(1, 20),
    });
    m.functions[holder.index()].block_mut(b1).set_term(Terminator::Trap {
        code: TrapCode::OutOfBounds,
        span: sp(1, 2500),
    });

    let lk_new = wrap_call(&mut m, "lk_new", lk_new_i, &[("v", Type::U64)], Type::U64);
    let lk_acq = wrap_call(&mut m, "lk_acq", lk_acq_i, &[("h", Type::U64)], Type::Unit);

    let mut vm = Vm::new(&m);
    let mut caps = NullCapabilities;
    let Value::U64(h) = vm.call(lk_new, vec![Value::U64(1)], &mut caps, None).expect("lk_new") else {
        panic!("expected handle");
    };
    let err = vm.call(holder, vec![Value::U64(h)], &mut caps, None).expect_err("holder trap");
    assert!(matches!(err, VmError::Trap { code: TrapCode::OutOfBounds, .. }));

    // Subsequent acquirer must see a poison error, NOT deadlock or hang.
    let poison = vm.lock_poison_info(h);
    assert!(
        poison.is_some(),
        "LockAcquire + trap left lock unpoisoned in VM (subsequent LockAcquire would deadlock!)"
    );
    let next_err = vm.call(lk_acq, vec![Value::U64(h)], &mut caps, None).expect_err("poison error");
    assert!(next_err.to_string().contains("poisoned"), "got {next_err}");
}

#[test]
fn review_vm_lock_poison_source_line_is_line_not_byte_offset() {
    let mut m = Module::new("c04_rev_vm_line");
    let lk_new_i = add_intr(&mut m, "lk_new_i", &[("v", Type::U64)], Type::U64, MirIntrinsic::LockNew { elem_ty: Type::U64 });
    let cb = make_fn(
        &mut m,
        "cb",
        &[
            ("slot", Type::Ref { mutable: true, inner: Box::new(Type::U64) }),
            ("x", Type::U64),
        ],
        Type::U64,
    );
    let bb = m.functions[cb.index()].add_block();
    // Byte offset 5000 (not line 5000!).
    m.functions[cb.index()].block_mut(bb).set_term(Terminator::Trap {
        code: TrapCode::DivideByZero,
        span: Span::new(1, 5000, 5005),
    });
    let lk_with_i = add_intr(
        &mut m,
        "lk_with_i",
        &[("h", Type::U64), ("x", Type::U64)],
        Type::U64,
        MirIntrinsic::LockWith { elem_ty: Type::U64, callback: cb },
    );
    let lk_new = wrap_call(&mut m, "lk_new", lk_new_i, &[("v", Type::U64)], Type::U64);
    let lk_with = wrap_call(&mut m, "lk_with", lk_with_i, &[("h", Type::U64), ("x", Type::U64)], Type::U64);

    let mut vm = Vm::new(&m);
    let mut caps = NullCapabilities;
    let Value::U64(h) = vm.call(lk_new, vec![Value::U64(7)], &mut caps, None).expect("lk_new") else {
        panic!("expected handle");
    };
    let _ = vm.call(lk_with, vec![Value::U64(h), Value::U64(0)], &mut caps, None).expect_err("cb trap");
    let poison = vm.lock_poison_info(h).expect("poisoned");
    // scheduler.rs:887 now honestly sets source_line: 0 and source_span: Some(span)
    // (resolved via Vm::resolve_lock_poison), never stuffing byte offset span.start into source_line!
    assert_eq!(poison.source_line, 0, "unresolved source_line must be 0, not byte offset 5000");
    assert_eq!(poison.source_span, Some(Span::new(1, 5000, 5005)));
    let resolved = vm
        .resolve_lock_poison(h, |_| ("line_test.slime".into(), 77, 3))
        .expect("resolved poison");
    assert_eq!(resolved.source_file, "line_test.slime");
    assert_eq!(resolved.source_line, 77);
}

#[test]
fn review_vm_nested_lock_with_trap_poisons_both_locks() {
    let mut m = Module::new("c04_rev_vm_nested_locks");
    let lk_new_i = add_intr(&mut m, "lk_new_i", &[("v", Type::U64)], Type::U64, MirIntrinsic::LockNew { elem_ty: Type::U64 });
    let lk_acq_i = add_intr(&mut m, "lk_acq_i", &[("h", Type::U64)], Type::Unit, MirIntrinsic::LockAcquire);

    let inner_cb = make_fn(
        &mut m,
        "inner_cb",
        &[
            ("slot", Type::Ref { mutable: true, inner: Box::new(Type::U64) }),
            ("x", Type::U64),
        ],
        Type::U64,
    );
    let ib = m.functions[inner_cb.index()].add_block();
    m.functions[inner_cb.index()].block_mut(ib).set_term(Terminator::Trap {
        code: TrapCode::AssertFailed,
        span: sp(1, 300),
    });
    let lk_with_inner_i = add_intr(
        &mut m,
        "lk_with_inner_i",
        &[("h", Type::U64), ("x", Type::U64)],
        Type::U64,
        MirIntrinsic::LockWith { elem_ty: Type::U64, callback: inner_cb },
    );

    let outer_cb = make_fn(
        &mut m,
        "outer_cb",
        &[
            ("slot", Type::Ref { mutable: true, inner: Box::new(Type::U64) }),
            ("lock_b", Type::U64),
        ],
        Type::U64,
    );
    let r = m.functions[outer_cb.index()].add_local("_ret", Type::U64, true, sp(0, 1));
    let ob0 = m.functions[outer_cb.index()].add_block();
    let ob1 = m.functions[outer_cb.index()].add_block();
    m.functions[outer_cb.index()].block_mut(ob0).set_term(Terminator::Call {
        callee: Operand::FuncRef(lk_with_inner_i),
        args: vec![Operand::Copy(Place::local(LocalId(1))), Operand::Const(ConstValue::U64(0))],
        dst: Some(Place::local(r)),
        next: ob1,
        span: sp(1, 200),
    });
    m.functions[outer_cb.index()].block_mut(ob1).set_term(Terminator::Return {
        value: Operand::Copy(Place::local(r)),
        span: sp(1, 201),
    });

    let lk_with_outer_i = add_intr(
        &mut m,
        "lk_with_outer_i",
        &[("h", Type::U64), ("b", Type::U64)],
        Type::U64,
        MirIntrinsic::LockWith { elem_ty: Type::U64, callback: outer_cb },
    );
    let lk_new = wrap_call(&mut m, "lk_new", lk_new_i, &[("v", Type::U64)], Type::U64);
    let lk_with_outer = wrap_call(&mut m, "lk_with_outer", lk_with_outer_i, &[("h", Type::U64), ("b", Type::U64)], Type::U64);
    let lk_acq = wrap_call(&mut m, "lk_acq", lk_acq_i, &[("h", Type::U64)], Type::Unit);

    let mut vm = Vm::new(&m);
    let mut caps = NullCapabilities;
    let Value::U64(la) = vm.call(lk_new, vec![Value::U64(1)], &mut caps, None).expect("la") else { panic!("expected la") };
    let Value::U64(lb) = vm.call(lk_new, vec![Value::U64(2)], &mut caps, None).expect("lb") else { panic!("expected lb") };
    let err = vm.call(lk_with_outer, vec![Value::U64(la), Value::U64(lb)], &mut caps, None).expect_err("nested trap");
    assert!(matches!(err, VmError::Trap { code: TrapCode::AssertFailed, .. }));
    assert!(vm.lock_poison_info(la).is_some(), "outer lock A must be poisoned");
    assert!(vm.lock_poison_info(lb).is_some(), "inner lock B must be poisoned");
    assert!(vm.call(lk_acq, vec![Value::U64(la)], &mut caps, None).expect_err("la poisoned").to_string().contains("poisoned"));
    assert!(vm.call(lk_acq, vec![Value::U64(lb)], &mut caps, None).expect_err("lb poisoned").to_string().contains("poisoned"));
}

#[test]
fn review_vm_run_isolated_tasks_only_poisons_real_locks() {
    let mut m = Module::new("c04_rev_vm_real_lock_only");
    let trap_fn = make_fn(&mut m, "trap_fn", &[], Type::I64);
    let tb = m.functions[trap_fn.index()].add_block();
    m.functions[trap_fn.index()].block_mut(tb).set_term(Terminator::Trap {
        code: TrapCode::OutOfBounds,
        span: sp(1, 50),
    });
    let ok = make_fn(&mut m, "ok", &[("x", Type::I64)], Type::I64);
    let ob = m.functions[ok.index()].add_block();
    m.functions[ok.index()].block_mut(ob).set_term(Terminator::Return {
        value: Operand::Copy(Place::local(LocalId(0))),
        span: sp(1, 10),
    });
    let (outcomes, report) = run_isolated_tasks(
        &m,
        &[
            VmIsolatedTask {
                task_id: 1,
                func_id: trap_fn,
                args: vec![],
                cleanups: vec![],
                lock_ids: vec![999_999],
            },
            VmIsolatedTask {
                task_id: 2,
                func_id: ok,
                args: vec![Value::I64(42)],
                cleanups: vec![],
                lock_ids: vec![],
            },
        ],
        u64::MAX,
        |s| ("real_lock.slime".into(), s.start, 1),
    );
    assert_eq!(report.completed_tasks, 1);
    assert_eq!(report.faulted_tasks, 1);
    assert_eq!(report.poisoned_locks, 0);
    let VmTaskOutcome::Failed(err) = &outcomes[0] else { panic!("expected trap") };
    assert!(err.poisoned_locks.is_empty(), "bogus lock_id must not be echoed");
    assert_eq!(outcomes[1], VmTaskOutcome::Ok(Value::I64(42)));
}
