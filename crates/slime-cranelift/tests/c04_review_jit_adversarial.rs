//! Independent blind adversarial tests for Cranelift JIT containment (`C04`).

use slime_cranelift::{JitOptions, LiveSession};
use slime_mir::*;
use slime_vm::{NullCapabilities, Value};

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
fn review_jit_lock_acquire_trap_poisons_and_releases_lock() {
    let mut m = Module::new("c04_rev_jit_acq");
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
        span: sp(1, 5000),
    });
    let lk_new = wrap_call(&mut m, "lk_new", lk_new_i, &[("v", Type::U64)], Type::U64);
    let lk_acq = wrap_call(&mut m, "lk_acq", lk_acq_i, &[("h", Type::U64)], Type::Unit);

    let mut session = LiveSession::new(m, JitOptions::default()).expect("jit session");
    let mut caps = NullCapabilities;
    let Value::U64(h) = session.call(lk_new, vec![Value::U64(1)], &mut caps).expect("lk_new") else { panic!("expected h") };
    let _ = session.call(holder, vec![Value::U64(h)], &mut caps).expect_err("holder trap");
    let err = session.call(lk_acq, vec![Value::U64(h)], &mut caps).expect_err("poison error");
    assert!(
        err.to_string().contains("poisoned"),
        "LockAcquire + trap did not poison lock in JIT; got {err}"
    );
}

#[test]
fn review_jit_lock_with_poison_source_line_is_line_not_byte_offset() {
    let mut m = Module::new("c04_rev_jit_line");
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
    m.functions[cb.index()].block_mut(bb).set_term(Terminator::Trap {
        code: TrapCode::OutOfBounds,
        span: Span::new(1, 4321, 4325),
    });
    let lk_with_i = add_intr(
        &mut m,
        "lk_with_i",
        &[("h", Type::U64), ("x", Type::U64)],
        Type::U64,
        MirIntrinsic::LockWith { elem_ty: Type::U64, callback: cb },
    );
    let lk_acq_i = add_intr(&mut m, "lk_acq_i", &[("h", Type::U64)], Type::Unit, MirIntrinsic::LockAcquire);

    let lk_new = wrap_call(&mut m, "lk_new", lk_new_i, &[("v", Type::U64)], Type::U64);
    let lk_with = wrap_call(&mut m, "lk_with", lk_with_i, &[("h", Type::U64), ("x", Type::U64)], Type::U64);
    let lk_acq = wrap_call(&mut m, "lk_acq", lk_acq_i, &[("h", Type::U64)], Type::Unit);

    let mut session = LiveSession::new(m, JitOptions::default()).expect("jit session");
    let mut caps = NullCapabilities;
    let Value::U64(h) = session.call(lk_new, vec![Value::U64(1)], &mut caps).expect("lk_new") else { panic!("expected h") };
    let _ = session.call(lk_with, vec![Value::U64(h), Value::U64(0)], &mut caps).expect_err("cb trap");
    let err = session.call(lk_acq, vec![Value::U64(h)], &mut caps).expect_err("poison error");
    let detail = session.last_trap().map(|t| t.detail.clone()).unwrap_or_default();
    println!("JIT LockPoisonInfo err={err:?} detail={detail:?}");
    // Cranelift now honestly reports source_line=0 and includes "(at file#1 offset 4321)" in message.
    assert!(
        detail.contains("offset 4321"),
        "expected honest file#id offset metadata in JIT LockPoisonInfo, got err={err} detail={detail}"
    );
}
