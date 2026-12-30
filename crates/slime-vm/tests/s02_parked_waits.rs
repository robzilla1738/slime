//! Baseline proof for S02: parked channel, lock, timer, socket, slot, and join
//! waits in `slime-vm`, plus deterministic cancellation, lowest-task-id trap
//! selection, deadlock reporting, and non-blocking virtual time.

use slime_mir::{
    verify_all, BinOp, ConstValue, FuncId, Function, GlobalDef, GlobalId, LocalId, MirIntrinsic,
    Module, Operand, Place, Rvalue, Span, Statement, Terminator, TrapCode, Type,
};
use slime_vm::{CapabilityProvider, NullCapabilities, Value, Vm, VmError};

fn add_global_u64(m: &mut Module, name: &str) -> GlobalId {
    m.add_global(GlobalDef {
        id: GlobalId(0),
        name: name.into(),
        ty: Type::U64,
        init: ConstValue::U64(0),
        is_param: false,
        is_mut: true,
        span: Span::synthetic(),
    })
}

fn add_intr(
    m: &mut Module,
    name: &str,
    params: Vec<(&str, Type, bool)>,
    ret: Type,
    intr: MirIntrinsic,
) -> FuncId {
    let span = Span::synthetic();
    let mut f = Function::new(name, ret, span);
    for (pname, pty, is_ref) in params {
        f.add_param(pname, pty, is_ref, span);
    }
    f.intrinsic = Some(intr);
    m.add_function(f)
}

fn call_ret(
    f: &mut Function,
    bb: slime_mir::BlockId,
    callee: FuncId,
    args: Vec<Operand>,
    dst: Option<LocalId>,
    next: slime_mir::BlockId,
) {
    f.block_mut(bb).set_term(Terminator::Call {
        callee: Operand::FuncRef(callee),
        args,
        dst: dst.map(Place::local),
        next,
        span: Span::synthetic(),
    });
}

fn ref_local(
    f: &mut Function,
    bb: slime_mir::BlockId,
    slot: LocalId,
    ty: Type,
) -> LocalId {
    let ref_ty = Type::Ref {
        mutable: true,
        inner: Box::new(ty),
    };
    let r = f.add_local("r", ref_ty, false, Span::synthetic());
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(r),
        rvalue: Rvalue::Borrow {
            mutable: true,
            place: Place::local(slot),
        },
        span: Span::synthetic(),
    });
    r
}

/// Passing control: non-parking bounded `TaskScopeRun` with `AtomicU64` still returns 42.
#[test]
fn control_non_parking_tasks_return_42() {
    let span = Span::synthetic();
    let mut m = Module::new("ctrl");
    let a_new = add_intr(&mut m, "a_new", vec![("v", Type::U64, false)], Type::U64, MirIntrinsic::AtomicU64New);
    let a_add = add_intr(&mut m, "a_add", vec![("h", Type::U64, false), ("d", Type::U64, false)], Type::U64, MirIntrinsic::AtomicU64FetchAdd);
    let a_load = add_intr(&mut m, "a_load", vec![("h", Type::U64, false)], Type::U64, MirIntrinsic::AtomicU64Load);

    let mut add_one = Function::new("add_one", Type::I32, span);
    let ctx1 = add_one.add_param("ctx", Type::U64, false, span);
    let b0 = add_one.add_block();
    let b1 = add_one.add_block();
    call_ret(&mut add_one, b0, a_add, vec![Operand::copy_local(ctx1), Operand::Const(ConstValue::U64(1))], None, b1);
    add_one.block_mut(b1).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span });
    let f1 = m.add_function(add_one);

    let mut add_41 = Function::new("add_41", Type::I32, span);
    let ctx2 = add_41.add_param("ctx", Type::U64, false, span);
    let b0 = add_41.add_block();
    let b1 = add_41.add_block();
    call_ret(&mut add_41, b0, a_add, vec![Operand::copy_local(ctx2), Operand::Const(ConstValue::U64(41))], None, b1);
    add_41.block_mut(b1).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span });
    let f2 = m.add_function(add_41);

    let scope = add_intr(
        &mut m,
        "scope",
        vec![("ctx", Type::U64, false)],
        Type::I32,
        MirIntrinsic::TaskScopeRun { tasks: vec![f1, f2], on_cancel: vec![] },
    );

    let mut main = Function::new("main", Type::U64, span);
    let b0 = main.add_block();
    let b1 = main.add_block();
    let b2 = main.add_block();
    let b3 = main.add_block();
    let ah = main.add_local("ah", Type::U64, false, span);
    let out = main.add_local("out", Type::U64, false, span);
    call_ret(&mut main, b0, a_new, vec![Operand::Const(ConstValue::U64(0))], Some(ah), b1);
    call_ret(&mut main, b1, scope, vec![Operand::copy_local(ah)], None, b2);
    call_ret(&mut main, b2, a_load, vec![Operand::copy_local(ah)], Some(out), b3);
    main.block_mut(b3).set_term(Terminator::Return { value: Operand::copy_local(out), span });
    m.add_function(main);

    verify_all(&mut m).expect("verify control");
    let mut vm = Vm::new(&m);
    assert_eq!(vm.call_by_name("main", vec![]), Ok(Value::U64(42)));
}

/// Failing baseline: `TaskScopeNew`/`SetLimit(2)`/`TaskSpawn` x3/`Join` where
/// child 1 parks on `ChanRecvWait(u64::MAX)`, child 2 finishes to free a slot,
/// and child 3 sends 41 via `ChanSendWait`.
#[test]
fn refill_two_slot_parked_recv_and_send_wait_returns_42() {
    let span = Span::synthetic();
    let mut m = Module::new("refill_mir");
    let ref_u64 = Type::Ref { mutable: true, inner: Box::new(Type::U64) };
    let ch_new = add_intr(&mut m, "ch_new", vec![("cap", Type::U64, false)], Type::U64, MirIntrinsic::ChanNew { elem_ty: Type::U64 });
    let ch_recv = add_intr(&mut m, "ch_recv", vec![("h", Type::U64, false), ("dl", Type::U64, false), ("out", ref_u64.clone(), true)], Type::I32, MirIntrinsic::ChanRecvWait { elem_ty: Type::U64 });
    let ch_send = add_intr(&mut m, "ch_send", vec![("h", Type::U64, false), ("v", Type::U64, false), ("dl", Type::U64, false), ("rej", ref_u64, true)], Type::I32, MirIntrinsic::ChanSendWait { elem_ty: Type::U64 });
    let a_new = add_intr(&mut m, "a_new", vec![("v", Type::U64, false)], Type::U64, MirIntrinsic::AtomicU64New);
    let a_add = add_intr(&mut m, "a_add", vec![("h", Type::U64, false), ("d", Type::U64, false)], Type::U64, MirIntrinsic::AtomicU64FetchAdd);
    let a_load = add_intr(&mut m, "a_load", vec![("h", Type::U64, false)], Type::U64, MirIntrinsic::AtomicU64Load);
    let s_new = add_intr(&mut m, "s_new", vec![], Type::U64, MirIntrinsic::TaskScopeNew);
    let s_lim = add_intr(&mut m, "s_lim", vec![("s", Type::U64, false), ("l", Type::U64, false), ("r", Type::Bool, false)], Type::Unit, MirIntrinsic::TaskScopeSetLimit);
    let s_join = add_intr(&mut m, "s_join", vec![("s", Type::U64, false)], Type::I32, MirIntrinsic::TaskScopeJoin);

    let gch = add_global_u64(&mut m, "g_ch");
    let gn = add_global_u64(&mut m, "g_n");

    // Child 1: recv_wait(ch, u64::MAX) then n.fetch_add(v)
    let mut c1 = Function::new("c1", Type::I32, span);
    let _ctx = c1.add_param("ctx", Type::U64, false, span);
    let b0 = c1.add_block();
    let b1 = c1.add_block();
    let b2 = c1.add_block();
    let b3 = c1.add_block();
    let ch_l = c1.add_local("ch", Type::U64, false, span);
    let n_l = c1.add_local("n", Type::U64, false, span);
    let out = c1.add_local("out", Type::U64, true, span);
    let rc = c1.add_local("rc", Type::I32, false, span);
    c1.block_mut(b0).push(Statement::Assign {
        place: Place::local(ch_l),
        rvalue: Rvalue::ReadGlobal(slime_mir::GlobalId(0)),
        span,
    });
    c1.block_mut(b0).push(Statement::Assign {
        place: Place::local(n_l),
        rvalue: Rvalue::ReadGlobal(slime_mir::GlobalId(1)),
        span,
    });
    c1.block_mut(b0).push(Statement::Assign {
        place: Place::local(out),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))),
        span,
    });
    let r = ref_local(&mut c1, b0, out, Type::U64);
    call_ret(&mut c1, b0, ch_recv, vec![Operand::copy_local(ch_l), Operand::Const(ConstValue::U64(u64::MAX)), Operand::Move(Place::local(r))], Some(rc), b1);
    let ok = c1.add_local("ok", Type::Bool, false, span);
    c1.block_mut(b1).push(Statement::Assign {
        place: Place::local(ok),
        rvalue: Rvalue::BinaryOp { op: BinOp::Eq, lhs: Operand::copy_local(rc), rhs: Operand::Const(ConstValue::I32(1)) },
        span,
    });
    c1.block_mut(b1).push(Statement::Assert { cond: Operand::copy_local(ok), code: TrapCode::AssertFailed, span });
    call_ret(&mut c1, b1, a_add, vec![Operand::copy_local(n_l), Operand::copy_local(out)], None, b2);
    c1.block_mut(b2).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span });
    c1.block_mut(b3).set_term(Terminator::Unreachable { span });
    let f1 = m.add_function(c1);

    // Child 2: n.fetch_add(1)
    let mut c2 = Function::new("c2", Type::I32, span);
    let _ctx = c2.add_param("ctx", Type::U64, false, span);
    let b0 = c2.add_block();
    let b1 = c2.add_block();
    let n_l = c2.add_local("n", Type::U64, false, span);
    c2.block_mut(b0).push(Statement::Assign {
        place: Place::local(n_l),
        rvalue: Rvalue::ReadGlobal(slime_mir::GlobalId(1)),
        span,
    });
    call_ret(&mut c2, b0, a_add, vec![Operand::copy_local(n_l), Operand::Const(ConstValue::U64(1))], None, b1);
    c2.block_mut(b1).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span });
    let f2 = m.add_function(c2);

    // Child 3: ch.send_wait(41, u64::MAX)
    let mut c3 = Function::new("c3", Type::I32, span);
    let _ctx = c3.add_param("ctx", Type::U64, false, span);
    let b0 = c3.add_block();
    let b1 = c3.add_block();
    let ch_l = c3.add_local("ch", Type::U64, false, span);
    let rej = c3.add_local("rej", Type::U64, true, span);
    let rc = c3.add_local("rc", Type::I32, false, span);
    c3.block_mut(b0).push(Statement::Assign {
        place: Place::local(ch_l),
        rvalue: Rvalue::ReadGlobal(slime_mir::GlobalId(0)),
        span,
    });
    c3.block_mut(b0).push(Statement::Assign {
        place: Place::local(rej),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))),
        span,
    });
    let r = ref_local(&mut c3, b0, rej, Type::U64);
    call_ret(&mut c3, b0, ch_send, vec![Operand::copy_local(ch_l), Operand::Const(ConstValue::U64(41)), Operand::Const(ConstValue::U64(u64::MAX)), Operand::Move(Place::local(r))], Some(rc), b1);
    let ok = c3.add_local("ok", Type::Bool, false, span);
    c3.block_mut(b1).push(Statement::Assign {
        place: Place::local(ok),
        rvalue: Rvalue::BinaryOp { op: BinOp::Eq, lhs: Operand::copy_local(rc), rhs: Operand::Const(ConstValue::I32(1)) },
        span,
    });
    c3.block_mut(b1).push(Statement::Assert { cond: Operand::copy_local(ok), code: TrapCode::AssertFailed, span });
    c3.block_mut(b1).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span });
    let f3 = m.add_function(c3);

    let sp1 = add_intr(&mut m, "sp1", vec![("s", Type::U64, false), ("c", Type::U64, false)], Type::U64, MirIntrinsic::TaskSpawn { task_fn: f1, on_cancel: None, discard: None });
    let sp2 = add_intr(&mut m, "sp2", vec![("s", Type::U64, false), ("c", Type::U64, false)], Type::U64, MirIntrinsic::TaskSpawn { task_fn: f2, on_cancel: None, discard: None });
    let sp3 = add_intr(&mut m, "sp3", vec![("s", Type::U64, false), ("c", Type::U64, false)], Type::U64, MirIntrinsic::TaskSpawn { task_fn: f3, on_cancel: None, discard: None });

    let mut main = Function::new("main", Type::U64, span);
    let b0 = main.add_block();
    let b1 = main.add_block();
    let b2 = main.add_block();
    let b3 = main.add_block();
    let b4 = main.add_block();
    let b5 = main.add_block();
    let b6 = main.add_block();
    let b7 = main.add_block();
    let b8 = main.add_block();
    let ch = main.add_local("ch", Type::U64, false, span);
    let n = main.add_local("n", Type::U64, false, span);
    let s = main.add_local("s", Type::U64, false, span);
    let out = main.add_local("out", Type::U64, false, span);
    let jrc = main.add_local("jrc", Type::I32, false, span);
    call_ret(&mut main, b0, ch_new, vec![Operand::Const(ConstValue::U64(1))], Some(ch), b1);
    main.block_mut(b1).push(Statement::WriteGlobal { global: gch, value: Operand::copy_local(ch), span });
    call_ret(&mut main, b1, a_new, vec![Operand::Const(ConstValue::U64(0))], Some(n), b2);
    main.block_mut(b2).push(Statement::WriteGlobal { global: gn, value: Operand::copy_local(n), span });
    call_ret(&mut main, b2, s_new, vec![], Some(s), b3);
    call_ret(&mut main, b3, s_lim, vec![Operand::copy_local(s), Operand::Const(ConstValue::U64(2)), Operand::Const(ConstValue::Bool(false))], None, b4);
    call_ret(&mut main, b4, sp1, vec![Operand::copy_local(s), Operand::Const(ConstValue::U64(0))], None, b5);
    call_ret(&mut main, b5, sp2, vec![Operand::copy_local(s), Operand::Const(ConstValue::U64(0))], None, b6);
    call_ret(&mut main, b6, sp3, vec![Operand::copy_local(s), Operand::Const(ConstValue::U64(0))], None, b7);
    call_ret(&mut main, b7, s_join, vec![Operand::copy_local(s)], Some(jrc), b8);
    let ok = main.add_local("ok", Type::Bool, false, span);
    main.block_mut(b8).push(Statement::Assign {
        place: Place::local(ok),
        rvalue: Rvalue::BinaryOp { op: BinOp::Eq, lhs: Operand::copy_local(jrc), rhs: Operand::Const(ConstValue::I32(0)) },
        span,
    });
    main.block_mut(b8).push(Statement::Assert { cond: Operand::copy_local(ok), code: TrapCode::AssertFailed, span });
    let b9 = main.add_block();
    call_ret(&mut main, b8, a_load, vec![Operand::copy_local(n)], Some(out), b9);
    main.block_mut(b9).set_term(Terminator::Return { value: Operand::copy_local(out), span });
    m.add_function(main);

    verify_all(&mut m).expect("verify refill");
    let mut vm = Vm::new(&m);
    assert_eq!(vm.call_by_name("main", vec![]), Ok(Value::U64(42)));
}

/// Failing baseline: contended `LockAcquire` across two tasks parks the second
/// waiter in FIFO order instead of trapping with re-entrant deadlock.
#[test]
fn contended_lock_parks_other_task_while_same_task_traps() {
    let span = Span::synthetic();
    let mut m = Module::new("lock_park");
    let ref_u64 = Type::Ref { mutable: true, inner: Box::new(Type::U64) };
    let lk_new = add_intr(&mut m, "lk_new", vec![("init", Type::U64, false)], Type::U64, MirIntrinsic::LockNew { elem_ty: Type::U64 });
    let lk_acq = add_intr(&mut m, "lk_acq", vec![("h", Type::U64, false)], Type::Unit, MirIntrinsic::LockAcquire);
    let lk_rel = add_intr(&mut m, "lk_rel", vec![("h", Type::U64, false)], Type::Unit, MirIntrinsic::LockRelease);
    let ch_new = add_intr(&mut m, "ch_new", vec![("cap", Type::U64, false)], Type::U64, MirIntrinsic::ChanNew { elem_ty: Type::U64 });
    let ch_recv = add_intr(&mut m, "ch_recv", vec![("h", Type::U64, false), ("dl", Type::U64, false), ("out", ref_u64.clone(), true)], Type::I32, MirIntrinsic::ChanRecvWait { elem_ty: Type::U64 });
    let ch_send = add_intr(&mut m, "ch_send", vec![("h", Type::U64, false), ("v", Type::U64, false), ("dl", Type::U64, false), ("rej", ref_u64, true)], Type::I32, MirIntrinsic::ChanSendWait { elem_ty: Type::U64 });
    let a_new = add_intr(&mut m, "a_new", vec![("v", Type::U64, false)], Type::U64, MirIntrinsic::AtomicU64New);
    let a_load = add_intr(&mut m, "a_load", vec![("h", Type::U64, false)], Type::U64, MirIntrinsic::AtomicU64Load);
    let a_store = add_intr(&mut m, "a_store", vec![("h", Type::U64, false), ("v", Type::U64, false)], Type::Unit, MirIntrinsic::AtomicU64Store);

    let glk = add_global_u64(&mut m, "g_lk");
    let gch = add_global_u64(&mut m, "g_ch");
    let glog = add_global_u64(&mut m, "g_log");

    // Task 1: lock(lk), wait on ch (releases running slot while holding lk!), log 1, unlock(lk)
    let mut t1 = Function::new("t1", Type::I32, span);
    let _c = t1.add_param("c", Type::U64, false, span);
    let b0 = t1.add_block();
    let b1 = t1.add_block();
    let b2 = t1.add_block();
    let b3 = t1.add_block();
    let b4 = t1.add_block();
    let lk = t1.add_local("lk", Type::U64, false, span);
    let ch = t1.add_local("ch", Type::U64, false, span);
    let lg = t1.add_local("lg", Type::U64, false, span);
    let out = t1.add_local("out", Type::U64, true, span);
    t1.block_mut(b0).push(Statement::Assign { place: Place::local(lk), rvalue: Rvalue::ReadGlobal(glk), span });
    t1.block_mut(b0).push(Statement::Assign { place: Place::local(ch), rvalue: Rvalue::ReadGlobal(gch), span });
    t1.block_mut(b0).push(Statement::Assign { place: Place::local(lg), rvalue: Rvalue::ReadGlobal(glog), span });
    t1.block_mut(b0).push(Statement::Assign { place: Place::local(out), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))), span });
    call_ret(&mut t1, b0, lk_acq, vec![Operand::copy_local(lk)], None, b1);
    let r = ref_local(&mut t1, b1, out, Type::U64);
    call_ret(&mut t1, b1, ch_recv, vec![Operand::copy_local(ch), Operand::Const(ConstValue::U64(u64::MAX)), Operand::Move(Place::local(r))], None, b2);
    call_ret(&mut t1, b2, a_store, vec![Operand::copy_local(lg), Operand::Const(ConstValue::U64(1))], None, b3);
    call_ret(&mut t1, b3, lk_rel, vec![Operand::copy_local(lk)], None, b4);
    t1.block_mut(b4).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span });
    let f1 = m.add_function(t1);

    // Task 2: lock(lk) -> must park until task 1 unlocks! Then log = log * 10 + 2
    let mut t2 = Function::new("t2", Type::I32, span);
    let _c = t2.add_param("c", Type::U64, false, span);
    let b0 = t2.add_block();
    let b1 = t2.add_block();
    let b2 = t2.add_block();
    let b3 = t2.add_block();
    let lk = t2.add_local("lk", Type::U64, false, span);
    let lg = t2.add_local("lg", Type::U64, false, span);
    let cur = t2.add_local("cur", Type::U64, false, span);
    t2.block_mut(b0).push(Statement::Assign { place: Place::local(lk), rvalue: Rvalue::ReadGlobal(glk), span });
    t2.block_mut(b0).push(Statement::Assign { place: Place::local(lg), rvalue: Rvalue::ReadGlobal(glog), span });
    call_ret(&mut t2, b0, lk_acq, vec![Operand::copy_local(lk)], None, b1);
    call_ret(&mut t2, b1, a_load, vec![Operand::copy_local(lg)], Some(cur), b2);
    let ten = t2.add_local("ten", Type::U64, false, span);
    let nextv = t2.add_local("nextv", Type::U64, false, span);
    t2.block_mut(b2).push(Statement::Assign { place: Place::local(ten), rvalue: Rvalue::BinaryOp { op: BinOp::CheckedMul, lhs: Operand::copy_local(cur), rhs: Operand::Const(ConstValue::U64(10)) }, span });
    t2.block_mut(b2).push(Statement::Assign { place: Place::local(nextv), rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(ten), rhs: Operand::Const(ConstValue::U64(2)) }, span });
    call_ret(&mut t2, b2, a_store, vec![Operand::copy_local(lg), Operand::copy_local(nextv)], None, b3);
    let b4 = b4_unused(&mut t2);
    call_ret(&mut t2, b3, lk_rel, vec![Operand::copy_local(lk)], None, b4);
    let f2 = m.add_function(t2);

    // Task 3: send(ch, 99) to wake task 1
    let mut t3 = Function::new("t3", Type::I32, span);
    let _c = t3.add_param("c", Type::U64, false, span);
    let b0 = t3.add_block();
    let b1 = t3.add_block();
    let ch = t3.add_local("ch", Type::U64, false, span);
    let rej = t3.add_local("rej", Type::U64, true, span);
    t3.block_mut(b0).push(Statement::Assign { place: Place::local(ch), rvalue: Rvalue::ReadGlobal(gch), span });
    t3.block_mut(b0).push(Statement::Assign { place: Place::local(rej), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))), span });
    let r = ref_local(&mut t3, b0, rej, Type::U64);
    call_ret(&mut t3, b0, ch_send, vec![Operand::copy_local(ch), Operand::Const(ConstValue::U64(99)), Operand::Const(ConstValue::U64(u64::MAX)), Operand::Move(Place::local(r))], None, b1);
    t3.block_mut(b1).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span });
    let f3 = m.add_function(t3);

    let scope = add_intr(&mut m, "scope", vec![("c", Type::U64, false)], Type::I32, MirIntrinsic::TaskScopeRun { tasks: vec![f1, f2, f3], on_cancel: vec![] });
    let mut main = Function::new("main", Type::U64, span);
    let b0 = main.add_block();
    let b1 = main.add_block();
    let b2 = main.add_block();
    let b3 = main.add_block();
    let b4 = main.add_block();
    let b5 = main.add_block();
    let lk = main.add_local("lk", Type::U64, false, span);
    let ch = main.add_local("ch", Type::U64, false, span);
    let lg = main.add_local("lg", Type::U64, false, span);
    let out = main.add_local("out", Type::U64, false, span);
    call_ret(&mut main, b0, lk_new, vec![Operand::Const(ConstValue::U64(0))], Some(lk), b1);
    main.block_mut(b1).push(Statement::WriteGlobal { global: glk, value: Operand::copy_local(lk), span });
    call_ret(&mut main, b1, ch_new, vec![Operand::Const(ConstValue::U64(1))], Some(ch), b2);
    main.block_mut(b2).push(Statement::WriteGlobal { global: gch, value: Operand::copy_local(ch), span });
    call_ret(&mut main, b2, a_new, vec![Operand::Const(ConstValue::U64(0))], Some(lg), b3);
    main.block_mut(b3).push(Statement::WriteGlobal { global: glog, value: Operand::copy_local(lg), span });
    call_ret(&mut main, b3, scope, vec![Operand::Const(ConstValue::U64(0))], None, b4);
    call_ret(&mut main, b4, a_load, vec![Operand::copy_local(lg)], Some(out), b5);
    main.block_mut(b5).set_term(Terminator::Return { value: Operand::copy_local(out), span });
    m.add_function(main);

    // Same-task re-entrancy must still trap Panic (5).
    let mut reent = Function::new("reent", Type::Unit, span);
    let b0 = reent.add_block();
    let b1 = reent.add_block();
    let b2 = reent.add_block();
    let b3 = reent.add_block();
    let lk2 = reent.add_local("lk", Type::U64, false, span);
    call_ret(&mut reent, b0, lk_new, vec![Operand::Const(ConstValue::U64(0))], Some(lk2), b1);
    call_ret(&mut reent, b1, lk_acq, vec![Operand::copy_local(lk2)], None, b2);
    call_ret(&mut reent, b2, lk_acq, vec![Operand::copy_local(lk2)], None, b3);
    reent.block_mut(b3).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span });
    m.add_function(reent);

    verify_all(&mut m).expect("verify lock_park");
    let mut vm = Vm::new(&m);
    assert_eq!(vm.call_by_name("main", vec![]), Ok(Value::U64(12)));

    let mut vm2 = Vm::new(&m);
    let err = vm2.call_by_name("reent", vec![]);
    assert!(matches!(err, Err(VmError::Trap { code: TrapCode::Panic, .. })), "{err:?}");
}

fn b4_unused(f: &mut Function) -> slime_mir::BlockId {
    let b = f.add_block();
    f.block_mut(b).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: Span::synthetic() });
    b
}

/// Failing baseline: virtual deadline (60 seconds in the future) fires instantly
/// with zero host sleeps.
struct VirtualClockCaps(u64);
impl CapabilityProvider for VirtualClockCaps {
    fn call(&mut self, cap: &str, method: &str, _args: &[Value]) -> Result<Value, TrapCode> {
        if cap == "Clock" && method == "now_ns" {
            return Ok(Value::U64(self.0));
        }
        Err(TrapCode::MissingCapability)
    }

    fn clock_now_ns(&mut self) -> Option<u64> {
        Some(self.0)
    }

    fn is_virtual_clock(&self) -> bool {
        true
    }

    fn advance_virtual_clock_to(&mut self, target_ns: u64) -> bool {
        if target_ns > self.0 {
            self.0 = target_ns;
            true
        } else {
            false
        }
    }
}

#[test]
fn virtual_deadline_60s_times_out_without_host_sleep() {
    let span = Span::synthetic();
    let mut m = Module::new("vtime");
    let ref_u64 = Type::Ref { mutable: true, inner: Box::new(Type::U64) };
    let ch_new = add_intr(&mut m, "ch_new", vec![("cap", Type::U64, false)], Type::U64, MirIntrinsic::ChanNew { elem_ty: Type::U64 });
    let ch_recv = add_intr(&mut m, "ch_recv", vec![("h", Type::U64, false), ("dl", Type::U64, false), ("out", ref_u64, true)], Type::I32, MirIntrinsic::ChanRecvWait { elem_ty: Type::U64 });
    let mut main = Function::new("main", Type::I32, span);
    let b0 = main.add_block();
    let b1 = main.add_block();
    let b2 = main.add_block();
    let ch = main.add_local("ch", Type::U64, false, span);
    let out = main.add_local("out", Type::U64, true, span);
    let rc = main.add_local("rc", Type::I32, false, span);
    call_ret(&mut main, b0, ch_new, vec![Operand::Const(ConstValue::U64(1))], Some(ch), b1);
    main.block_mut(b1).push(Statement::Assign { place: Place::local(out), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))), span });
    let r = ref_local(&mut main, b1, out, Type::U64);
    call_ret(&mut main, b1, ch_recv, vec![Operand::copy_local(ch), Operand::Const(ConstValue::U64(60_000_000_000)), Operand::Move(Place::local(r))], Some(rc), b2);
    main.block_mut(b2).set_term(Terminator::Return { value: Operand::copy_local(rc), span });
    m.add_function(main);
    verify_all(&mut m).expect("verify vtime");

    let t0 = std::time::Instant::now();
    let mut vm = Vm::new(&m);
    let mut caps = VirtualClockCaps(0);
    let res = vm.call_by_name_with_caps("main", vec![], &mut caps, None);
    let elapsed = t0.elapsed();
    assert_eq!(res, Ok(Value::I32(-2)));
    assert_eq!(caps.0, 60_000_000_000, "virtual clock did not advance to deadline");
    assert!(elapsed.as_millis() < 500, "virtual deadline slept host: {elapsed:?}");
    let _ = NullCapabilities;
}

/// Failing baseline: deadlock on internal channel wait reports structured deadlock
/// instead of returning E0426 or looping until max_steps.
#[test]
fn internal_channel_deadlock_is_reported() {
    let span = Span::synthetic();
    let mut m = Module::new("deadlock");
    let ref_u64 = Type::Ref { mutable: true, inner: Box::new(Type::U64) };
    let ch_new = add_intr(&mut m, "ch_new", vec![("cap", Type::U64, false)], Type::U64, MirIntrinsic::ChanNew { elem_ty: Type::U64 });
    let ch_recv = add_intr(&mut m, "ch_recv", vec![("h", Type::U64, false), ("dl", Type::U64, false), ("out", ref_u64, true)], Type::I32, MirIntrinsic::ChanRecvWait { elem_ty: Type::U64 });
    let mut main = Function::new("main", Type::I32, span);
    let b0 = main.add_block();
    let b1 = main.add_block();
    let b2 = main.add_block();
    let ch = main.add_local("ch", Type::U64, false, span);
    let out = main.add_local("out", Type::U64, true, span);
    let rc = main.add_local("rc", Type::I32, false, span);
    call_ret(&mut main, b0, ch_new, vec![Operand::Const(ConstValue::U64(1))], Some(ch), b1);
    main.block_mut(b1).push(Statement::Assign { place: Place::local(out), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))), span });
    let r = ref_local(&mut main, b1, out, Type::U64);
    call_ret(&mut main, b1, ch_recv, vec![Operand::copy_local(ch), Operand::Const(ConstValue::U64(u64::MAX)), Operand::Move(Place::local(r))], Some(rc), b2);
    main.block_mut(b2).set_term(Terminator::Return { value: Operand::copy_local(rc), span });
    m.add_function(main);
    verify_all(&mut m).expect("verify deadlock");

    let mut vm = Vm::new(&m);
    let err = vm.call_by_name("main", vec![]).expect_err("must detect deadlock");
    assert!(
        matches!(&err, VmError::Trap { code: TrapCode::Panic, message, .. } if message.to_lowercase().contains("deadlock")),
        "expected deadlock panic, got {err:?}"
    );
}

#[test]
fn committed_handoff_survives_cancellation_and_lowest_task_id_trap_wins() {
    let span = Span::synthetic();
    let mut m = Module::new("handoff_cancel");
    let ref_u64 = Type::Ref { mutable: true, inner: Box::new(Type::U64) };
    let ch_new = add_intr(&mut m, "ch_new", vec![("cap", Type::U64, false)], Type::U64, MirIntrinsic::ChanNew { elem_ty: Type::U64 });
    let ch_recv = add_intr(&mut m, "ch_recv", vec![("h", Type::U64, false), ("dl", Type::U64, false), ("out", ref_u64.clone(), true)], Type::I32, MirIntrinsic::ChanRecvWait { elem_ty: Type::U64 });
    let ch_send = add_intr(&mut m, "ch_send", vec![("h", Type::U64, false), ("v", Type::U64, false), ("dl", Type::U64, false), ("rej", ref_u64, true)], Type::I32, MirIntrinsic::ChanSendWait { elem_ty: Type::U64 });
    let a_new = add_intr(&mut m, "a_new", vec![("v", Type::U64, false)], Type::U64, MirIntrinsic::AtomicU64New);
    let a_store = add_intr(&mut m, "a_store", vec![("h", Type::U64, false), ("v", Type::U64, false)], Type::Unit, MirIntrinsic::AtomicU64Store);
    let a_load = add_intr(&mut m, "a_load", vec![("h", Type::U64, false)], Type::U64, MirIntrinsic::AtomicU64Load);

    let gch = add_global_u64(&mut m, "g_ch");
    let gseen = add_global_u64(&mut m, "g_seen");

    // Task 1: parks on recv_wait. Must still observe Item(77) even though Task 2 traps right after send.
    let mut t1 = Function::new("t1", Type::I32, span);
    let _c = t1.add_param("c", Type::U64, false, span);
    let b0 = t1.add_block();
    let b1 = t1.add_block();
    let b2 = t1.add_block();
    let ch = t1.add_local("ch", Type::U64, false, span);
    let seen = t1.add_local("seen", Type::U64, false, span);
    let out = t1.add_local("out", Type::U64, true, span);
    let rc = t1.add_local("rc", Type::I32, false, span);
    t1.block_mut(b0).push(Statement::Assign { place: Place::local(ch), rvalue: Rvalue::ReadGlobal(gch), span });
    t1.block_mut(b0).push(Statement::Assign { place: Place::local(seen), rvalue: Rvalue::ReadGlobal(gseen), span });
    t1.block_mut(b0).push(Statement::Assign { place: Place::local(out), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))), span });
    let r = ref_local(&mut t1, b0, out, Type::U64);
    call_ret(&mut t1, b0, ch_recv, vec![Operand::copy_local(ch), Operand::Const(ConstValue::U64(u64::MAX)), Operand::Move(Place::local(r))], Some(rc), b1);
    let ok = t1.add_local("ok", Type::Bool, false, span);
    t1.block_mut(b1).push(Statement::Assign {
        place: Place::local(ok),
        rvalue: Rvalue::BinaryOp { op: BinOp::Eq, lhs: Operand::copy_local(rc), rhs: Operand::Const(ConstValue::I32(1)) },
        span,
    });
    t1.block_mut(b1).push(Statement::Assert { cond: Operand::copy_local(ok), code: TrapCode::AssertFailed, span });
    call_ret(&mut t1, b1, a_store, vec![Operand::copy_local(seen), Operand::copy_local(out)], None, b2);
    t1.block_mut(b2).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(11)), span });
    let f1 = m.add_function(t1);

    // Task 2: hands off 77 to Task 1 and immediately returns trap code 22.
    // Lowest task id (Task 1 returning 11) must win over Task 2 (returning 22)!
    let mut t2 = Function::new("t2", Type::I32, span);
    let _c = t2.add_param("c", Type::U64, false, span);
    let b0 = t2.add_block();
    let b1 = t2.add_block();
    let ch = t2.add_local("ch", Type::U64, false, span);
    let rej = t2.add_local("rej", Type::U64, true, span);
    t2.block_mut(b0).push(Statement::Assign { place: Place::local(ch), rvalue: Rvalue::ReadGlobal(gch), span });
    t2.block_mut(b0).push(Statement::Assign { place: Place::local(rej), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))), span });
    let r = ref_local(&mut t2, b0, rej, Type::U64);
    call_ret(&mut t2, b0, ch_send, vec![Operand::copy_local(ch), Operand::Const(ConstValue::U64(77)), Operand::Const(ConstValue::U64(u64::MAX)), Operand::Move(Place::local(r))], None, b1);
    t2.block_mut(b1).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(22)), span });
    let f2 = m.add_function(t2);

    let scope = add_intr(&mut m, "scope", vec![("c", Type::U64, false)], Type::I32, MirIntrinsic::TaskScopeRun { tasks: vec![f1, f2], on_cancel: vec![] });
    let mut main = Function::new("main", Type::U64, span);
    let b0 = main.add_block();
    let b1 = main.add_block();
    let b2 = main.add_block();
    let b3 = main.add_block();
    let b4 = main.add_block();
    let ch = main.add_local("ch", Type::U64, false, span);
    let seen = main.add_local("seen", Type::U64, false, span);
    let src_rc = main.add_local("src_rc", Type::I32, false, span);
    let got = main.add_local("got", Type::U64, false, span);
    call_ret(&mut main, b0, ch_new, vec![Operand::Const(ConstValue::U64(1))], Some(ch), b1);
    main.block_mut(b1).push(Statement::WriteGlobal { global: gch, value: Operand::copy_local(ch), span });
    call_ret(&mut main, b1, a_new, vec![Operand::Const(ConstValue::U64(0))], Some(seen), b2);
    main.block_mut(b2).push(Statement::WriteGlobal { global: gseen, value: Operand::copy_local(seen), span });
    call_ret(&mut main, b2, scope, vec![Operand::Const(ConstValue::U64(0))], Some(src_rc), b3);
    call_ret(&mut main, b3, a_load, vec![Operand::copy_local(seen)], Some(got), b4);
    let rc_u64 = main.add_local("rc_u64", Type::U64, false, span);
    let packed = main.add_local("packed", Type::U64, false, span);
    let tmp = main.add_local("tmp", Type::U64, false, span);
    main.block_mut(b4).push(Statement::Assign {
        place: Place::local(rc_u64),
        rvalue: Rvalue::Cast { kind: slime_mir::CastKind::I32ToU32Wrap, operand: Operand::copy_local(src_rc) },
        span,
    });
    let rc_u64_2 = main.add_local("rc_u64_2", Type::U64, false, span);
    main.block_mut(b4).push(Statement::Assign {
        place: Place::local(rc_u64_2),
        rvalue: Rvalue::Cast { kind: slime_mir::CastKind::U32ToU64, operand: Operand::copy_local(rc_u64) },
        span,
    });
    main.block_mut(b4).push(Statement::Assign {
        place: Place::local(tmp),
        rvalue: Rvalue::BinaryOp { op: BinOp::CheckedMul, lhs: Operand::copy_local(rc_u64_2), rhs: Operand::Const(ConstValue::U64(100)) },
        span,
    });
    main.block_mut(b4).push(Statement::Assign {
        place: Place::local(packed),
        rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(tmp), rhs: Operand::copy_local(got) },
        span,
    });
    main.block_mut(b4).set_term(Terminator::Return { value: Operand::copy_local(packed), span });
    m.add_function(main);

    // Fix local type of rc_u64 to U32
    m.functions.last_mut().expect("main").locals[rc_u64.index()].ty = Type::U32;
    verify_all(&mut m).expect("verify handoff_cancel");
    let mut vm = Vm::new(&m);
    assert_eq!(vm.call_by_name("main", vec![]), Ok(Value::U64(1177)));
}

#[test]
fn fifo_lock_ticket_order_and_parked_frame_budget_under_1kb() {
    let span = Span::synthetic();
    let mut m = Module::new("fifo_lock");
    let ref_u64 = Type::Ref { mutable: true, inner: Box::new(Type::U64) };
    let lk_new = add_intr(&mut m, "lk_new", vec![("init", Type::U64, false)], Type::U64, MirIntrinsic::LockNew { elem_ty: Type::U64 });
    let lk_acq = add_intr(&mut m, "lk_acq", vec![("h", Type::U64, false)], Type::Unit, MirIntrinsic::LockAcquire);
    let lk_rel = add_intr(&mut m, "lk_rel", vec![("h", Type::U64, false)], Type::Unit, MirIntrinsic::LockRelease);
    let ch_new = add_intr(&mut m, "ch_new", vec![("cap", Type::U64, false)], Type::U64, MirIntrinsic::ChanNew { elem_ty: Type::U64 });
    let ch_recv = add_intr(&mut m, "ch_recv", vec![("h", Type::U64, false), ("dl", Type::U64, false), ("out", ref_u64.clone(), true)], Type::I32, MirIntrinsic::ChanRecvWait { elem_ty: Type::U64 });
    let ch_send = add_intr(&mut m, "ch_send", vec![("h", Type::U64, false), ("v", Type::U64, false), ("dl", Type::U64, false), ("rej", ref_u64, true)], Type::I32, MirIntrinsic::ChanSendWait { elem_ty: Type::U64 });
    let a_new = add_intr(&mut m, "a_new", vec![("v", Type::U64, false)], Type::U64, MirIntrinsic::AtomicU64New);
    let a_load = add_intr(&mut m, "a_load", vec![("h", Type::U64, false)], Type::U64, MirIntrinsic::AtomicU64Load);
    let a_store = add_intr(&mut m, "a_store", vec![("h", Type::U64, false), ("v", Type::U64, false)], Type::Unit, MirIntrinsic::AtomicU64Store);

    let glk = add_global_u64(&mut m, "g_lk");
    let gch = add_global_u64(&mut m, "g_ch");
    let glog = add_global_u64(&mut m, "g_log");

    let mut holder = Function::new("holder", Type::I32, span);
    let _c = holder.add_param("c", Type::U64, false, span);
    let b0 = holder.add_block();
    let b1 = holder.add_block();
    let b2 = holder.add_block();
    let b3 = holder.add_block();
    let lk = holder.add_local("lk", Type::U64, false, span);
    let ch = holder.add_local("ch", Type::U64, false, span);
    let out = holder.add_local("out", Type::U64, true, span);
    holder.block_mut(b0).push(Statement::Assign { place: Place::local(lk), rvalue: Rvalue::ReadGlobal(glk), span });
    holder.block_mut(b0).push(Statement::Assign { place: Place::local(ch), rvalue: Rvalue::ReadGlobal(gch), span });
    holder.block_mut(b0).push(Statement::Assign { place: Place::local(out), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))), span });
    call_ret(&mut holder, b0, lk_acq, vec![Operand::copy_local(lk)], None, b1);
    let r = ref_local(&mut holder, b1, out, Type::U64);
    call_ret(&mut holder, b1, ch_recv, vec![Operand::copy_local(ch), Operand::Const(ConstValue::U64(u64::MAX)), Operand::Move(Place::local(r))], None, b2);
    call_ret(&mut holder, b2, lk_rel, vec![Operand::copy_local(lk)], None, b3);
    holder.block_mut(b3).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span });
    let fh = m.add_function(holder);

    let make_waiter = |m: &mut Module, name: &str, digit: u64| {
        let mut f = Function::new(name, Type::I32, span);
        let _c = f.add_param("c", Type::U64, false, span);
        let b0 = f.add_block();
        let b1 = f.add_block();
        let b2 = f.add_block();
        let b3 = f.add_block();
        let b4 = f.add_block();
        let lk = f.add_local("lk", Type::U64, false, span);
        let lg = f.add_local("lg", Type::U64, false, span);
        let cur = f.add_local("cur", Type::U64, false, span);
        let t10 = f.add_local("t10", Type::U64, false, span);
        let nv = f.add_local("nv", Type::U64, false, span);
        f.block_mut(b0).push(Statement::Assign { place: Place::local(lk), rvalue: Rvalue::ReadGlobal(glk), span });
        f.block_mut(b0).push(Statement::Assign { place: Place::local(lg), rvalue: Rvalue::ReadGlobal(glog), span });
        call_ret(&mut f, b0, lk_acq, vec![Operand::copy_local(lk)], None, b1);
        call_ret(&mut f, b1, a_load, vec![Operand::copy_local(lg)], Some(cur), b2);
        f.block_mut(b2).push(Statement::Assign { place: Place::local(t10), rvalue: Rvalue::BinaryOp { op: BinOp::CheckedMul, lhs: Operand::copy_local(cur), rhs: Operand::Const(ConstValue::U64(10)) }, span });
        f.block_mut(b2).push(Statement::Assign { place: Place::local(nv), rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(t10), rhs: Operand::Const(ConstValue::U64(digit)) }, span });
        call_ret(&mut f, b2, a_store, vec![Operand::copy_local(lg), Operand::copy_local(nv)], None, b3);
        call_ret(&mut f, b3, lk_rel, vec![Operand::copy_local(lk)], None, b4);
        f.block_mut(b4).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span });
        m.add_function(f)
    };
    let fw1 = make_waiter(&mut m, "w1", 1);
    let fw2 = make_waiter(&mut m, "w2", 2);
    let fw3 = make_waiter(&mut m, "w3", 3);

    let mut releaser = Function::new("rel", Type::I32, span);
    let _c = releaser.add_param("c", Type::U64, false, span);
    let b0 = releaser.add_block();
    let b1 = releaser.add_block();
    let ch = releaser.add_local("ch", Type::U64, false, span);
    let rej = releaser.add_local("rej", Type::U64, true, span);
    releaser.block_mut(b0).push(Statement::Assign { place: Place::local(ch), rvalue: Rvalue::ReadGlobal(gch), span });
    releaser.block_mut(b0).push(Statement::Assign { place: Place::local(rej), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))), span });
    let r = ref_local(&mut releaser, b0, rej, Type::U64);
    call_ret(&mut releaser, b0, ch_send, vec![Operand::copy_local(ch), Operand::Const(ConstValue::U64(1)), Operand::Const(ConstValue::U64(u64::MAX)), Operand::Move(Place::local(r))], None, b1);
    releaser.block_mut(b1).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span });
    let frel = m.add_function(releaser);

    let scope = add_intr(&mut m, "scope", vec![("c", Type::U64, false)], Type::I32, MirIntrinsic::TaskScopeRun { tasks: vec![fh, fw1, fw2, fw3, frel], on_cancel: vec![] });
    let mut main = Function::new("main", Type::U64, span);
    let b0 = main.add_block();
    let b1 = main.add_block();
    let b2 = main.add_block();
    let b3 = main.add_block();
    let b4 = main.add_block();
    let b5 = main.add_block();
    let lk = main.add_local("lk", Type::U64, false, span);
    let ch = main.add_local("ch", Type::U64, false, span);
    let lg = main.add_local("lg", Type::U64, false, span);
    let out = main.add_local("out", Type::U64, false, span);
    call_ret(&mut main, b0, lk_new, vec![Operand::Const(ConstValue::U64(0))], Some(lk), b1);
    main.block_mut(b1).push(Statement::WriteGlobal { global: glk, value: Operand::copy_local(lk), span });
    call_ret(&mut main, b1, ch_new, vec![Operand::Const(ConstValue::U64(1))], Some(ch), b2);
    main.block_mut(b2).push(Statement::WriteGlobal { global: gch, value: Operand::copy_local(ch), span });
    call_ret(&mut main, b2, a_new, vec![Operand::Const(ConstValue::U64(0))], Some(lg), b3);
    main.block_mut(b3).push(Statement::WriteGlobal { global: glog, value: Operand::copy_local(lg), span });
    call_ret(&mut main, b3, scope, vec![Operand::Const(ConstValue::U64(0))], None, b4);
    call_ret(&mut main, b4, a_load, vec![Operand::copy_local(lg)], Some(out), b5);
    main.block_mut(b5).set_term(Terminator::Return { value: Operand::copy_local(out), span });
    m.add_function(main);

    verify_all(&mut m).expect("verify fifo_lock");
    let mut vm = Vm::new(&m);
    assert_eq!(vm.call_by_name("main", vec![]), Ok(Value::U64(123)));
    let report = vm.parked_wait_bytes();
    assert!(report.header_bytes <= 64, "header {} B > 64 B", report.header_bytes);
    for kind in [
        slime_vm::ParkedWaitKind::ChanRecv,
        slime_vm::ParkedWaitKind::Lock,
        slime_vm::ParkedWaitKind::Join,
    ] {
        let bytes = report.bytes_for(kind);
        eprintln!("parked_wait_bytes[{kind:?}] = {bytes} B (header={} B)", report.header_bytes);
        assert!(bytes > 0 && bytes <= slime_vm::PARKED_FRAME_BUDGET_BYTES, "{kind:?}: {bytes} B");
    }
}

#[test]
fn net_wait_virtual_deadline_completes_without_host_sleep() {
    let span = Span::synthetic();
    let mut m = Module::new("net_wait_vtime");
    let elem_u64 = m.add_table_type("u64s", Type::U64);
    let tbl_id = m.add_table("conns", elem_u64);
    let tbl_ty = Type::Table(elem_u64);
    let ref_tbl = Type::Ref { mutable: true, inner: Box::new(tbl_ty.clone()) };
    let ref_u64 = Type::Ref { mutable: true, inner: Box::new(Type::U64) };
    let ch_new = add_intr(&mut m, "ch_new", vec![("cap", Type::U64, false)], Type::U64, MirIntrinsic::ChanNew { elem_ty: Type::U64 });
    let nw = add_intr(
        &mut m,
        "nw",
        vec![
            ("listener", Type::U64, false),
            ("conns", ref_tbl.clone(), false),
            ("chan", Type::U64, false),
            ("dl", Type::U64, false),
            ("out_s", ref_u64.clone(), true),
            ("out_r", ref_tbl, true),
            ("out_m", ref_u64, true),
        ],
        Type::U32,
        MirIntrinsic::NetWait { elem_ty: Type::U64 },
    );

    let mut main = Function::new("main", Type::U32, span);
    let b0 = main.add_block();
    let b1 = main.add_block();
    let ch = main.add_local("ch", Type::U64, false, span);
    let conns = main.add_local("conns", tbl_ty.clone(), true, span);
    let out_s = main.add_local("out_s", Type::U64, true, span);
    let out_r = main.add_local("out_r", tbl_ty.clone(), true, span);
    let out_m = main.add_local("out_m", Type::U64, true, span);
    let rc = main.add_local("rc", Type::U32, false, span);
    call_ret(&mut main, b0, ch_new, vec![Operand::Const(ConstValue::U64(1))], Some(ch), b1);
    main.block_mut(b1).push(Statement::Assign { place: Place::local(conns), rvalue: Rvalue::TableNew { table_id: tbl_id, capacity: Operand::Const(ConstValue::U32(0)) }, span });
    main.block_mut(b1).push(Statement::Assign { place: Place::local(out_s), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))), span });
    main.block_mut(b1).push(Statement::Assign { place: Place::local(out_r), rvalue: Rvalue::TableNew { table_id: tbl_id, capacity: Operand::Const(ConstValue::U32(0)) }, span });
    main.block_mut(b1).push(Statement::Assign { place: Place::local(out_m), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))), span });
    let rc_conns = ref_local(&mut main, b1, conns, tbl_ty.clone());
    let ro_s = ref_local(&mut main, b1, out_s, Type::U64);
    let ro_r = ref_local(&mut main, b1, out_r, tbl_ty);
    let ro_m = ref_local(&mut main, b1, out_m, Type::U64);
    let b2 = main.add_block();
    call_ret(
        &mut main,
        b1,
        nw,
        vec![
            Operand::Const(ConstValue::U64(0)),
            Operand::Move(Place::local(rc_conns)),
            Operand::copy_local(ch),
            Operand::Const(ConstValue::U64(60_000_000_000)),
            Operand::Move(Place::local(ro_s)),
            Operand::Move(Place::local(ro_r)),
            Operand::Move(Place::local(ro_m)),
        ],
        Some(rc),
        b2,
    );
    main.block_mut(b2).set_term(Terminator::Return { value: Operand::copy_local(rc), span });
    m.add_function(main);
    verify_all(&mut m).expect("verify net_wait_vtime");

    let t0 = std::time::Instant::now();
    let mut vm = Vm::new(&m);
    let mut caps = VirtualClockCaps(0);
    let res = vm.call_by_name_with_caps("main", vec![], &mut caps, None);
    let elapsed = t0.elapsed();
    assert_eq!(res, Ok(Value::U32(3))); // TimedOut
    assert_eq!(caps.0, 60_000_000_000);
    assert!(elapsed.as_millis() < 500, "Net.wait virtual deadline slept host: {elapsed:?}");
    let report = vm.parked_wait_bytes();
    let nw_bytes = report.bytes_for(slime_vm::ParkedWaitKind::NetWait);
    eprintln!("parked_wait_bytes[NetWait] = {nw_bytes} B");
    assert!(nw_bytes > 0 && nw_bytes <= slime_vm::PARKED_FRAME_BUDGET_BYTES, "NetWait: {nw_bytes} B");
}

struct SimSocketCaps {
    now: u64,
    connected: bool,
}

impl CapabilityProvider for SimSocketCaps {
    fn call(&mut self, cap: &str, method: &str, args: &[Value]) -> Result<Value, TrapCode> {
        match (cap, method) {
            ("Clock", "now_ns") => Ok(Value::U64(self.now)),
            ("Net", "tcp_connect") => {
                self.connected = true;
                let _ = args;
                Ok(Value::Enum {
                    id: slime_mir::EnumId(0),
                    variant: 0,
                    payload: vec![Value::U64(7)],
                })
            }
            ("Net", "tcplistener_accept") => {
                if self.connected {
                    Ok(Value::Enum {
                        id: slime_mir::EnumId(0),
                        variant: 0,
                        payload: vec![Value::U64(42)],
                    })
                } else {
                    Err(TrapCode::Panic)
                }
            }
            _ => Err(TrapCode::MissingCapability),
        }
    }

    fn clock_now_ns(&mut self) -> Option<u64> {
        Some(self.now)
    }

    fn is_virtual_clock(&self) -> bool {
        true
    }

    fn advance_virtual_clock_to(&mut self, target_ns: u64) -> bool {
        if target_ns > self.now {
            self.now = target_ns;
            true
        } else {
            false
        }
    }

    fn try_call_net_in_task(
        &mut self,
        _task_id: u32,
        method: &str,
        _args: &[Value],
    ) -> Option<Result<Option<Value>, TrapCode>> {
        match method {
            "tcplistener_accept" => {
                if self.connected {
                    Some(Ok(Some(Value::Enum {
                        id: slime_mir::EnumId(0),
                        variant: 0,
                        payload: vec![Value::U64(42)],
                    })))
                } else {
                    Some(Ok(None))
                }
            }
            "tcp_connect" => {
                self.connected = true;
                Some(Ok(Some(Value::Enum {
                    id: slime_mir::EnumId(0),
                    variant: 0,
                    payload: vec![Value::U64(7)],
                })))
            }
            _ => None,
        }
    }
}

#[test]
fn chan_send_slot_and_socket_bytes_are_measured_under_1kb() {
    let span = Span::synthetic();
    let mut m = Module::new("all_waits");
    let ref_u64 = Type::Ref { mutable: true, inner: Box::new(Type::U64) };
    let res_ty = m.add_enum(slime_mir::EnumDef {
        id: slime_mir::EnumId(0),
        name: "Res".into(),
        variants: vec![
            slime_mir::VariantDef { name: "Ok".into(), payload: vec![Type::U64], span },
            slime_mir::VariantDef { name: "Err".into(), payload: vec![Type::U32], span },
        ],
        is_copy: true,
        span,
    });
    let ch_new = add_intr(&mut m, "ch_new", vec![], Type::U64, MirIntrinsic::ChanNewRendezvous { elem_ty: Type::U64 });
    let ch_recv = add_intr(&mut m, "ch_recv", vec![("h", Type::U64, false), ("dl", Type::U64, false), ("out", ref_u64.clone(), true)], Type::I32, MirIntrinsic::ChanRecvWait { elem_ty: Type::U64 });
    let ch_send = add_intr(&mut m, "ch_send", vec![("h", Type::U64, false), ("v", Type::U64, false), ("dl", Type::U64, false), ("rej", ref_u64, true)], Type::I32, MirIntrinsic::ChanSendWait { elem_ty: Type::U64 });
    let s_new = add_intr(&mut m, "s_new", vec![], Type::U64, MirIntrinsic::TaskScopeNew);
    let s_lim = add_intr(&mut m, "s_lim", vec![("s", Type::U64, false), ("l", Type::U64, false), ("r", Type::Bool, false)], Type::Unit, MirIntrinsic::TaskScopeSetLimit);
    let s_join = add_intr(&mut m, "s_join", vec![("s", Type::U64, false)], Type::I32, MirIntrinsic::TaskScopeJoin);
    let gch = add_global_u64(&mut m, "g_ch");

    // Task 1: parks on ChanSendWait into a rendezvous channel (cap=0) so ChanSend is recorded.
    let mut sender = Function::new("sender", Type::I32, span);
    let _c = sender.add_param("c", Type::U64, false, span);
    let b0 = sender.add_block();
    let b1 = sender.add_block();
    let ch = sender.add_local("ch", Type::U64, false, span);
    let rej = sender.add_local("rej", Type::U64, true, span);
    sender.block_mut(b0).push(Statement::Assign { place: Place::local(ch), rvalue: Rvalue::ReadGlobal(gch), span });
    sender.block_mut(b0).push(Statement::Assign { place: Place::local(rej), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))), span });
    let r = ref_local(&mut sender, b0, rej, Type::U64);
    call_ret(&mut sender, b0, ch_send, vec![Operand::copy_local(ch), Operand::Const(ConstValue::U64(99)), Operand::Const(ConstValue::U64(1_000_000_000)), Operand::Move(Place::local(r))], None, b1);
    sender.block_mut(b1).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span });
    let f_sender = m.add_function(sender);

    // Task 2: receives from rendezvous channel.
    let mut recver = Function::new("recver", Type::I32, span);
    let _c = recver.add_param("c", Type::U64, false, span);
    let b0 = recver.add_block();
    let b1 = recver.add_block();
    let ch = recver.add_local("ch", Type::U64, false, span);
    let out = recver.add_local("out", Type::U64, true, span);
    recver.block_mut(b0).push(Statement::Assign { place: Place::local(ch), rvalue: Rvalue::ReadGlobal(gch), span });
    recver.block_mut(b0).push(Statement::Assign { place: Place::local(out), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))), span });
    let r = ref_local(&mut recver, b0, out, Type::U64);
    call_ret(&mut recver, b0, ch_recv, vec![Operand::copy_local(ch), Operand::Const(ConstValue::U64(u64::MAX)), Operand::Move(Place::local(r))], None, b1);
    recver.block_mut(b1).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span });
    let f_recver = m.add_function(recver);

    // Slot waiter: parks on TaskScopeSetLimit(1) while child 1 sleeps on a 5s virtual deadline.
    let mut sleeper = Function::new("sleeper", Type::I32, span);
    let _c = sleeper.add_param("c", Type::U64, false, span);
    let b0 = sleeper.add_block();
    let b1 = sleeper.add_block();
    let ch = sleeper.add_local("ch", Type::U64, false, span);
    let out = sleeper.add_local("out", Type::U64, true, span);
    sleeper.block_mut(b0).push(Statement::Assign { place: Place::local(ch), rvalue: Rvalue::ReadGlobal(gch), span });
    sleeper.block_mut(b0).push(Statement::Assign { place: Place::local(out), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))), span });
    let r = ref_local(&mut sleeper, b0, out, Type::U64);
    call_ret(&mut sleeper, b0, ch_recv, vec![Operand::copy_local(ch), Operand::Const(ConstValue::U64(5_000_000_000)), Operand::Move(Place::local(r))], None, b1);
    sleeper.block_mut(b1).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span });
    let f_sleeper = m.add_function(sleeper);

    let mut noop = Function::new("noop", Type::I32, span);
    let _c = noop.add_param("c", Type::U64, false, span);
    let b0 = noop.add_block();
    noop.block_mut(b0).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span });
    let f_noop = m.add_function(noop);

    // Socket waiter: accepts (parks until connector runs).
    let mut accepter = Function::new("accepter", Type::I32, span);
    accepter.needs.insert("Net");
    let _c = accepter.add_param("c", Type::U64, false, span);
    let b0 = accepter.add_block();
    let dst = accepter.add_local("res", Type::Enum(res_ty), false, span);
    accepter.block_mut(b0).push(Statement::CapabilityCall {
        cap: "Net".into(),
        method: "tcplistener_accept".into(),
        args: vec![Operand::Const(ConstValue::U64(1)), Operand::Const(ConstValue::U64(60_000_000_000))],
        dst: Some(Place::local(dst)),
        span,
    });
    accepter.block_mut(b0).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span });
    let f_acc = m.add_function(accepter);

    let mut connector = Function::new("connector", Type::I32, span);
    connector.needs.insert("Net");
    let _c = connector.add_param("c", Type::U64, false, span);
    let b0 = connector.add_block();
    let dst = connector.add_local("res", Type::Enum(res_ty), false, span);
    connector.block_mut(b0).push(Statement::CapabilityCall {
        cap: "Net".into(),
        method: "tcp_connect".into(),
        args: vec![Operand::Const(ConstValue::U64(1)), Operand::Const(ConstValue::U64(60_000_000_000))],
        dst: Some(Place::local(dst)),
        span,
    });
    connector.block_mut(b0).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span });
    let f_conn = m.add_function(connector);

    let sp_send = add_intr(&mut m, "sp_send", vec![("s", Type::U64, false), ("c", Type::U64, false)], Type::U64, MirIntrinsic::TaskSpawn { task_fn: f_sender, on_cancel: None, discard: None });
    let _ = f_recver;
    let sp_sleep = add_intr(&mut m, "sp_sleep", vec![("s", Type::U64, false), ("c", Type::U64, false)], Type::U64, MirIntrinsic::TaskSpawn { task_fn: f_sleeper, on_cancel: None, discard: None });
    let sp_noop = add_intr(&mut m, "sp_noop", vec![("s", Type::U64, false), ("c", Type::U64, false)], Type::U64, MirIntrinsic::TaskSpawn { task_fn: f_noop, on_cancel: None, discard: None });
    let sp_acc = add_intr(&mut m, "sp_acc", vec![("s", Type::U64, false), ("c", Type::U64, false)], Type::U64, MirIntrinsic::TaskSpawn { task_fn: f_acc, on_cancel: None, discard: None });
    let sp_conn = add_intr(&mut m, "sp_conn", vec![("s", Type::U64, false), ("c", Type::U64, false)], Type::U64, MirIntrinsic::TaskSpawn { task_fn: f_conn, on_cancel: None, discard: None });

    let mut main = Function::new("main", Type::U64, span);
    let bs: Vec<_> = (0..14).map(|_| main.add_block()).collect();
    let ch = main.add_local("ch", Type::U64, false, span);
    let s1 = main.add_local("s1", Type::U64, false, span);
    let s2 = main.add_local("s2", Type::U64, false, span);
    let s3 = main.add_local("s3", Type::U64, false, span);
    call_ret(&mut main, bs[0], ch_new, vec![], Some(ch), bs[1]);
    main.block_mut(bs[1]).push(Statement::WriteGlobal { global: gch, value: Operand::copy_local(ch), span });
    // Scope 1: ChanSend parked on rendezvous channel until 1s virtual deadline (guaranteed park).
    call_ret(&mut main, bs[1], s_new, vec![], Some(s1), bs[2]);
    call_ret(&mut main, bs[2], sp_send, vec![Operand::copy_local(s1), Operand::Const(ConstValue::U64(0))], None, bs[4]);
    call_ret(&mut main, bs[4], s_join, vec![Operand::copy_local(s1)], None, bs[5]);
    // Scope 2: Slot wait (max=1)
    call_ret(&mut main, bs[5], s_new, vec![], Some(s2), bs[6]);
    call_ret(&mut main, bs[6], s_lim, vec![Operand::copy_local(s2), Operand::Const(ConstValue::U64(1)), Operand::Const(ConstValue::Bool(false))], None, bs[7]);
    call_ret(&mut main, bs[7], sp_sleep, vec![Operand::copy_local(s2), Operand::Const(ConstValue::U64(0))], None, bs[8]);
    call_ret(&mut main, bs[8], sp_noop, vec![Operand::copy_local(s2), Operand::Const(ConstValue::U64(0))], None, bs[9]);
    call_ret(&mut main, bs[9], s_join, vec![Operand::copy_local(s2)], None, bs[10]);
    // Scope 3: Socket accept parked until connector runs
    call_ret(&mut main, bs[10], s_new, vec![], Some(s3), bs[11]);
    call_ret(&mut main, bs[11], sp_acc, vec![Operand::copy_local(s3), Operand::Const(ConstValue::U64(0))], None, bs[12]);
    call_ret(&mut main, bs[12], sp_conn, vec![Operand::copy_local(s3), Operand::Const(ConstValue::U64(0))], None, bs[13]);
    let b_end = main.add_block();
    call_ret(&mut main, bs[13], s_join, vec![Operand::copy_local(s3)], None, b_end);
    main.block_mut(b_end).set_term(Terminator::Return { value: Operand::Const(ConstValue::U64(42)), span });
    m.add_function(main);

    verify_all(&mut m).expect("verify all_waits");
    let t0 = std::time::Instant::now();
    let mut vm = Vm::new(&m);
    let mut caps = SimSocketCaps { now: 0, connected: false };
    assert_eq!(vm.call_by_name_with_caps("main", vec![], &mut caps, None), Ok(Value::U64(42)));
    assert!(caps.connected);
    assert_eq!(caps.now, 5_000_000_000);
    assert!(t0.elapsed().as_millis() < 500, "slept host: {:?}", t0.elapsed());
    let report = vm.parked_wait_bytes();
    for kind in [
        slime_vm::ParkedWaitKind::ChanSend,
        slime_vm::ParkedWaitKind::Slot,
        slime_vm::ParkedWaitKind::Socket,
        slime_vm::ParkedWaitKind::Join,
    ] {
        let bytes = report.bytes_for(kind);
        eprintln!("parked_wait_bytes[{kind:?}] = {bytes} B (header={} B)", report.header_bytes);
        assert!(bytes > 0 && bytes <= slime_vm::PARKED_FRAME_BUDGET_BYTES, "{kind:?}: {bytes} B");
    }
}

#[test]
fn seeded_schedule_produces_distinct_orders_and_replays_identically() {
    let span = Span::synthetic();
    let mut m = Module::new("seed_div");
    let a_new = add_intr(&mut m, "a_new", vec![("v", Type::U64, false)], Type::U64, MirIntrinsic::AtomicU64New);
    let a_load = add_intr(&mut m, "a_load", vec![("h", Type::U64, false)], Type::U64, MirIntrinsic::AtomicU64Load);
    let a_store = add_intr(&mut m, "a_store", vec![("h", Type::U64, false), ("v", Type::U64, false)], Type::Unit, MirIntrinsic::AtomicU64Store);
    let mk_child = |m: &mut Module, name: &str, digit: u64| {
        let mut f = Function::new(name, Type::I32, span);
        let ctx = f.add_param("ctx", Type::U64, false, span);
        let b0 = f.add_block();
        let b1 = f.add_block();
        let b2 = f.add_block();
        let cur = f.add_local("cur", Type::U64, false, span);
        let t10 = f.add_local("t10", Type::U64, false, span);
        let nv = f.add_local("nv", Type::U64, false, span);
        call_ret(&mut f, b0, a_load, vec![Operand::copy_local(ctx)], Some(cur), b1);
        f.block_mut(b1).push(Statement::Assign { place: Place::local(t10), rvalue: Rvalue::BinaryOp { op: BinOp::CheckedMul, lhs: Operand::copy_local(cur), rhs: Operand::Const(ConstValue::U64(10)) }, span });
        f.block_mut(b1).push(Statement::Assign { place: Place::local(nv), rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(t10), rhs: Operand::Const(ConstValue::U64(digit)) }, span });
        call_ret(&mut f, b1, a_store, vec![Operand::copy_local(ctx), Operand::copy_local(nv)], None, b2);
        f.block_mut(b2).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span });
        m.add_function(f)
    };
    let f1 = mk_child(&mut m, "d1", 1);
    let f2 = mk_child(&mut m, "d2", 2);
    let f3 = mk_child(&mut m, "d3", 3);
    let scope = add_intr(&mut m, "scope", vec![("c", Type::U64, false)], Type::I32, MirIntrinsic::TaskScopeRun { tasks: vec![f1, f2, f3], on_cancel: vec![] });
    let mut main = Function::new("main", Type::U64, span);
    let b0 = main.add_block();
    let b1 = main.add_block();
    let b2 = main.add_block();
    let b3 = main.add_block();
    let log = main.add_local("log", Type::U64, false, span);
    let out = main.add_local("out", Type::U64, false, span);
    call_ret(&mut main, b0, a_new, vec![Operand::Const(ConstValue::U64(0))], Some(log), b1);
    call_ret(&mut main, b1, scope, vec![Operand::copy_local(log)], None, b2);
    call_ret(&mut main, b2, a_load, vec![Operand::copy_local(log)], Some(out), b3);
    main.block_mut(b3).set_term(Terminator::Return { value: Operand::copy_local(out), span });
    m.add_function(main);
    verify_all(&mut m).expect("verify seed_div");

    let mut seen = std::collections::BTreeSet::new();
    for seed in 0u64..16 {
        let mut s1 = slime_vm::TaskSchedule::seeded(seed);
        let mut s2 = slime_vm::TaskSchedule::seeded(seed);
        let mut vm1 = Vm::new(&m);
        let mut vm2 = Vm::new(&m);
        let mut c1 = NullCapabilities;
        let mut c2 = NullCapabilities;
        let v1 = vm1.call_scheduled_with_caps("main", vec![], &mut s1, &mut c1, None).expect("run 1");
        let v2 = vm2.call_scheduled_with_caps("main", vec![], &mut s2, &mut c2, None).expect("run 2");
        assert_eq!(v1, v2, "same seed {seed} diverged");
        assert_eq!(s1.history(), s2.history(), "same seed {seed} history diverged");
        let mut replay = slime_vm::TaskSchedule::from_history(s1.history().to_vec());
        let mut vm3 = Vm::new(&m);
        let mut c3 = NullCapabilities;
        let v3 = vm3.call_scheduled_with_caps("main", vec![], &mut replay, &mut c3, None).expect("replay");
        assert_eq!(v3, v1);
        if let Value::U64(ord) = v1 {
            seen.insert(ord);
        }
    }
    assert!(seen.len() >= 3, "expected multiple distinct orders across seeds, got {seen:?}");
}

#[test]
fn cancelled_parked_waiters_run_on_cancel_in_reverse_order_and_discard_unstarted() {
    let span = Span::synthetic();
    let mut m = Module::new("cancel_rev");
    let ref_u64 = Type::Ref { mutable: true, inner: Box::new(Type::U64) };
    let ch_new = add_intr(&mut m, "ch_new", vec![("cap", Type::U64, false)], Type::U64, MirIntrinsic::ChanNew { elem_ty: Type::U64 });
    let ch_recv = add_intr(&mut m, "ch_recv", vec![("h", Type::U64, false), ("dl", Type::U64, false), ("out", ref_u64, true)], Type::I32, MirIntrinsic::ChanRecvWait { elem_ty: Type::U64 });
    let a_new = add_intr(&mut m, "a_new", vec![("v", Type::U64, false)], Type::U64, MirIntrinsic::AtomicU64New);
    let a_load = add_intr(&mut m, "a_load", vec![("h", Type::U64, false)], Type::U64, MirIntrinsic::AtomicU64Load);
    let a_store = add_intr(&mut m, "a_store", vec![("h", Type::U64, false), ("v", Type::U64, false)], Type::Unit, MirIntrinsic::AtomicU64Store);
    let s_new = add_intr(&mut m, "s_new", vec![], Type::U64, MirIntrinsic::TaskScopeNew);
    let s_join = add_intr(&mut m, "s_join", vec![("s", Type::U64, false)], Type::I32, MirIntrinsic::TaskScopeJoin);
    let gch = add_global_u64(&mut m, "g_ch");
    let glog = add_global_u64(&mut m, "g_log");

    let mk_log = |m: &mut Module, name: &str, digit: u64| {
        let mut f = Function::new(name, Type::Unit, span);
        let _c = f.add_param("c", Type::U64, false, span);
        let b0 = f.add_block();
        let b1 = f.add_block();
        let b2 = f.add_block();
        let lg = f.add_local("lg", Type::U64, false, span);
        let cur = f.add_local("cur", Type::U64, false, span);
        let t10 = f.add_local("t10", Type::U64, false, span);
        let nv = f.add_local("nv", Type::U64, false, span);
        f.block_mut(b0).push(Statement::Assign { place: Place::local(lg), rvalue: Rvalue::ReadGlobal(glog), span });
        call_ret(&mut f, b0, a_load, vec![Operand::copy_local(lg)], Some(cur), b1);
        f.block_mut(b1).push(Statement::Assign { place: Place::local(t10), rvalue: Rvalue::BinaryOp { op: BinOp::CheckedMul, lhs: Operand::copy_local(cur), rhs: Operand::Const(ConstValue::U64(10)) }, span });
        f.block_mut(b1).push(Statement::Assign { place: Place::local(nv), rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(t10), rhs: Operand::Const(ConstValue::U64(digit)) }, span });
        call_ret(&mut f, b1, a_store, vec![Operand::copy_local(lg), Operand::copy_local(nv)], None, b2);
        f.block_mut(b2).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span });
        m.add_function(f)
    };
    let oc1 = mk_log(&mut m, "oc1", 1);
    let oc2 = mk_log(&mut m, "oc2", 2);
    let oc_trap = mk_log(&mut m, "oc_trap", 3);

    let mk_wait = |m: &mut Module, name: &str| {
        let mut f = Function::new(name, Type::I32, span);
        let _c = f.add_param("c", Type::U64, false, span);
        let b0 = f.add_block();
        let b1 = f.add_block();
        let ch = f.add_local("ch", Type::U64, false, span);
        let out = f.add_local("out", Type::U64, true, span);
        f.block_mut(b0).push(Statement::Assign { place: Place::local(ch), rvalue: Rvalue::ReadGlobal(gch), span });
        f.block_mut(b0).push(Statement::Assign { place: Place::local(out), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))), span });
        let r = ref_local(&mut f, b0, out, Type::U64);
        call_ret(&mut f, b0, ch_recv, vec![Operand::copy_local(ch), Operand::Const(ConstValue::U64(u64::MAX)), Operand::Move(Place::local(r))], None, b1);
        f.block_mut(b1).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span });
        m.add_function(f)
    };
    let w1 = mk_wait(&mut m, "w1");
    let w2 = mk_wait(&mut m, "w2");
    let mut trapper = Function::new("trapper", Type::I32, span);
    let _c = trapper.add_param("c", Type::U64, false, span);
    let b0 = trapper.add_block();
    trapper.block_mut(b0).set_term(Terminator::Trap { code: TrapCode::Panic, span });
    let f_trap = m.add_function(trapper);

    let sp1 = add_intr(&mut m, "sp1", vec![("s", Type::U64, false), ("c", Type::U64, false)], Type::U64, MirIntrinsic::TaskSpawn { task_fn: w1, on_cancel: Some(oc1), discard: None });
    let sp2 = add_intr(&mut m, "sp2", vec![("s", Type::U64, false), ("c", Type::U64, false)], Type::U64, MirIntrinsic::TaskSpawn { task_fn: w2, on_cancel: Some(oc2), discard: None });
    let sp3 = add_intr(&mut m, "sp3", vec![("s", Type::U64, false), ("c", Type::U64, false)], Type::U64, MirIntrinsic::TaskSpawn { task_fn: f_trap, on_cancel: Some(oc_trap), discard: None });

    let mut main = Function::new("main", Type::U64, span);
    let bs: Vec<_> = (0..8).map(|_| main.add_block()).collect();
    let ch = main.add_local("ch", Type::U64, false, span);
    let lg = main.add_local("lg", Type::U64, false, span);
    let s = main.add_local("s", Type::U64, false, span);
    let rc = main.add_local("rc", Type::I32, false, span);
    let out = main.add_local("out", Type::U64, false, span);
    let rc_u64 = main.add_local("rc_u64", Type::U64, false, span);
    call_ret(&mut main, bs[0], ch_new, vec![Operand::Const(ConstValue::U64(1))], Some(ch), bs[1]);
    main.block_mut(bs[1]).push(Statement::WriteGlobal { global: gch, value: Operand::copy_local(ch), span });
    call_ret(&mut main, bs[1], a_new, vec![Operand::Const(ConstValue::U64(0))], Some(lg), bs[2]);
    main.block_mut(bs[2]).push(Statement::WriteGlobal { global: glog, value: Operand::copy_local(lg), span });
    call_ret(&mut main, bs[2], s_new, vec![], Some(s), bs[3]);
    call_ret(&mut main, bs[3], sp1, vec![Operand::copy_local(s), Operand::Const(ConstValue::U64(0))], None, bs[4]);
    call_ret(&mut main, bs[4], sp2, vec![Operand::copy_local(s), Operand::Const(ConstValue::U64(0))], None, bs[5]);
    call_ret(&mut main, bs[5], sp3, vec![Operand::copy_local(s), Operand::Const(ConstValue::U64(0))], None, bs[6]);
    call_ret(&mut main, bs[6], s_join, vec![Operand::copy_local(s)], Some(rc), bs[7]);
    let b_end = main.add_block();
    call_ret(&mut main, bs[7], a_load, vec![Operand::copy_local(lg)], Some(out), b_end);
    let rc_u32 = main.add_local("rc_u32", Type::U32, false, span);
    main.block_mut(b_end).push(Statement::Assign { place: Place::local(rc_u32), rvalue: Rvalue::Cast { kind: slime_mir::CastKind::I32ToU32Wrap, operand: Operand::copy_local(rc) }, span });
    main.block_mut(b_end).push(Statement::Assign { place: Place::local(rc_u64), rvalue: Rvalue::Cast { kind: slime_mir::CastKind::U32ToU64, operand: Operand::copy_local(rc_u32) }, span });
    let t = main.add_local("t", Type::U64, false, span);
    let fin = main.add_local("fin", Type::U64, false, span);
    main.block_mut(b_end).push(Statement::Assign { place: Place::local(t), rvalue: Rvalue::BinaryOp { op: BinOp::CheckedMul, lhs: Operand::copy_local(rc_u64), rhs: Operand::Const(ConstValue::U64(1000)) }, span });
    main.block_mut(b_end).push(Statement::Assign { place: Place::local(fin), rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(t), rhs: Operand::copy_local(out) }, span });
    main.block_mut(b_end).set_term(Terminator::Return { value: Operand::copy_local(fin), span });
    m.add_function(main);

    verify_all(&mut m).expect("verify cancel_rev");
    let mut vm = Vm::new(&m);
    assert_eq!(vm.call_by_name("main", vec![]), Ok(Value::U64(5321)));
}

#[test]
fn outer_trap_preserves_nested_parked_frame_and_runs_nested_on_cancel() {
    let span = Span::synthetic();
    let mut m = Module::new("nested_cancel");
    let ref_u64 = Type::Ref { mutable: true, inner: Box::new(Type::U64) };
    let ch_new = add_intr(&mut m, "ch_new", vec![("cap", Type::U64, false)], Type::U64, MirIntrinsic::ChanNew { elem_ty: Type::U64 });
    let ch_recv = add_intr(&mut m, "ch_recv", vec![("h", Type::U64, false), ("dl", Type::U64, false), ("out", ref_u64, true)], Type::I32, MirIntrinsic::ChanRecvWait { elem_ty: Type::U64 });
    let a_new = add_intr(&mut m, "a_new", vec![("v", Type::U64, false)], Type::U64, MirIntrinsic::AtomicU64New);
    let a_add = add_intr(&mut m, "a_add", vec![("h", Type::U64, false), ("d", Type::U64, false)], Type::U64, MirIntrinsic::AtomicU64FetchAdd);
    let a_load = add_intr(&mut m, "a_load", vec![("h", Type::U64, false)], Type::U64, MirIntrinsic::AtomicU64Load);
    let s_new = add_intr(&mut m, "s_new", vec![], Type::U64, MirIntrinsic::TaskScopeNew);
    let s_join = add_intr(&mut m, "s_join", vec![("s", Type::U64, false)], Type::I32, MirIntrinsic::TaskScopeJoin);
    let gch = add_global_u64(&mut m, "g_ch");
    let glog = add_global_u64(&mut m, "g_log");

    // Inner cleanup adds 10.
    let mut inner_oc = Function::new("inner_oc", Type::Unit, span);
    let _c = inner_oc.add_param("c", Type::U64, false, span);
    let b0 = inner_oc.add_block();
    let b1 = inner_oc.add_block();
    let lg = inner_oc.add_local("lg", Type::U64, false, span);
    inner_oc.block_mut(b0).push(Statement::Assign { place: Place::local(lg), rvalue: Rvalue::ReadGlobal(glog), span });
    call_ret(&mut inner_oc, b0, a_add, vec![Operand::copy_local(lg), Operand::Const(ConstValue::U64(10))], None, b1);
    inner_oc.block_mut(b1).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span });
    let f_inner_oc = m.add_function(inner_oc);

    // Outer cleanup for holder adds 1.
    let mut holder_oc = Function::new("holder_oc", Type::Unit, span);
    let _c = holder_oc.add_param("c", Type::U64, false, span);
    let b0 = holder_oc.add_block();
    let b1 = holder_oc.add_block();
    let lg = holder_oc.add_local("lg", Type::U64, false, span);
    holder_oc.block_mut(b0).push(Statement::Assign { place: Place::local(lg), rvalue: Rvalue::ReadGlobal(glog), span });
    call_ret(&mut holder_oc, b0, a_add, vec![Operand::copy_local(lg), Operand::Const(ConstValue::U64(1))], None, b1);
    holder_oc.block_mut(b1).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span });
    let f_holder_oc = m.add_function(holder_oc);

    // Nested parked task has extra locals so writing `dst` into a shorter parent
    // frame panics unless `parked.saved_frames` is preserved.
    let mut parked = Function::new("parked", Type::I32, span);
    let _c = parked.add_param("c", Type::U64, false, span);
    let b0 = parked.add_block();
    let b1 = parked.add_block();
    let ch = parked.add_local("ch", Type::U64, false, span);
    let out = parked.add_local("out", Type::U64, true, span);
    let _pad1 = parked.add_local("pad1", Type::U64, false, span);
    let _pad2 = parked.add_local("pad2", Type::U64, false, span);
    let rc = parked.add_local("rc", Type::I32, false, span);
    parked.block_mut(b0).push(Statement::Assign { place: Place::local(ch), rvalue: Rvalue::ReadGlobal(gch), span });
    parked.block_mut(b0).push(Statement::Assign { place: Place::local(out), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))), span });
    let r = ref_local(&mut parked, b0, out, Type::U64);
    call_ret(&mut parked, b0, ch_recv, vec![Operand::copy_local(ch), Operand::Const(ConstValue::U64(u64::MAX)), Operand::Move(Place::local(r))], Some(rc), b1);
    let ok = parked.add_local("ok", Type::Bool, false, span);
    parked.block_mut(b1).push(Statement::Assign { place: Place::local(ok), rvalue: Rvalue::BinaryOp { op: BinOp::Eq, lhs: Operand::copy_local(rc), rhs: Operand::Const(ConstValue::I32(-3)) }, span });
    parked.block_mut(b1).push(Statement::Assert { cond: Operand::copy_local(ok), code: TrapCode::AssertFailed, span });
    parked.block_mut(b1).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span });
    let f_parked = m.add_function(parked);

    let sp_inner = add_intr(&mut m, "sp_inner", vec![("s", Type::U64, false), ("c", Type::U64, false)], Type::U64, MirIntrinsic::TaskSpawn { task_fn: f_parked, on_cancel: Some(f_inner_oc), discard: None });

    // Holder (intentionally tiny local count) spawns nested parked child and joins.
    let mut holder = Function::new("holder", Type::I32, span);
    let _c = holder.add_param("c", Type::U64, false, span);
    let b0 = holder.add_block();
    let b1 = holder.add_block();
    let b2 = holder.add_block();
    let b3 = holder.add_block();
    let ns = holder.add_local("ns", Type::U64, false, span);
    call_ret(&mut holder, b0, s_new, vec![], Some(ns), b1);
    call_ret(&mut holder, b1, sp_inner, vec![Operand::copy_local(ns), Operand::Const(ConstValue::U64(0))], None, b2);
    call_ret(&mut holder, b2, s_join, vec![Operand::copy_local(ns)], None, b3);
    holder.block_mut(b3).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span });
    let f_holder = m.add_function(holder);

    let mut fail = Function::new("fail", Type::I32, span);
    let _c = fail.add_param("c", Type::U64, false, span);
    let b0 = fail.add_block();
    fail.block_mut(b0).set_term(Terminator::Trap { code: TrapCode::Panic, span });
    let f_fail = m.add_function(fail);

    let sp_holder = add_intr(&mut m, "sp_holder", vec![("s", Type::U64, false), ("c", Type::U64, false)], Type::U64, MirIntrinsic::TaskSpawn { task_fn: f_holder, on_cancel: Some(f_holder_oc), discard: None });
    let sp_fail = add_intr(&mut m, "sp_fail", vec![("s", Type::U64, false), ("c", Type::U64, false)], Type::U64, MirIntrinsic::TaskSpawn { task_fn: f_fail, on_cancel: None, discard: None });

    let mut main = Function::new("main", Type::U64, span);
    let bs: Vec<_> = (0..8).map(|_| main.add_block()).collect();
    let ch = main.add_local("ch", Type::U64, false, span);
    let lg = main.add_local("lg", Type::U64, false, span);
    let s = main.add_local("s", Type::U64, false, span);
    let rc = main.add_local("rc", Type::I32, false, span);
    let got = main.add_local("got", Type::U64, false, span);
    call_ret(&mut main, bs[0], ch_new, vec![Operand::Const(ConstValue::U64(1))], Some(ch), bs[1]);
    main.block_mut(bs[1]).push(Statement::WriteGlobal { global: gch, value: Operand::copy_local(ch), span });
    call_ret(&mut main, bs[1], a_new, vec![Operand::Const(ConstValue::U64(0))], Some(lg), bs[2]);
    main.block_mut(bs[2]).push(Statement::WriteGlobal { global: glog, value: Operand::copy_local(lg), span });
    call_ret(&mut main, bs[2], s_new, vec![], Some(s), bs[3]);
    call_ret(&mut main, bs[3], sp_holder, vec![Operand::copy_local(s), Operand::Const(ConstValue::U64(0))], None, bs[4]);
    call_ret(&mut main, bs[4], sp_fail, vec![Operand::copy_local(s), Operand::Const(ConstValue::U64(0))], None, bs[5]);
    call_ret(&mut main, bs[5], s_join, vec![Operand::copy_local(s)], Some(rc), bs[6]);
    let ok = main.add_local("ok", Type::Bool, false, span);
    main.block_mut(bs[6]).push(Statement::Assign { place: Place::local(ok), rvalue: Rvalue::BinaryOp { op: BinOp::Eq, lhs: Operand::copy_local(rc), rhs: Operand::Const(ConstValue::I32(5)) }, span });
    main.block_mut(bs[6]).push(Statement::Assert { cond: Operand::copy_local(ok), code: TrapCode::AssertFailed, span });
    call_ret(&mut main, bs[6], a_load, vec![Operand::copy_local(lg)], Some(got), bs[7]);
    main.block_mut(bs[7]).set_term(Terminator::Return { value: Operand::copy_local(got), span });
    m.add_function(main);

    verify_all(&mut m).expect("verify nested_cancel");
    let mut vm = Vm::new(&m);
    assert_eq!(vm.call_by_name("main", vec![]), Ok(Value::U64(11)));
}

#[test]
fn net_wait_race_loser_stays_registered_for_second_send() {
    let span = Span::synthetic();
    let mut m = Module::new("nw_loser");
    let elem_u64 = m.add_table_type("u64s", Type::U64);
    let tbl_id = m.add_table("conns", elem_u64);
    let tbl_ty = Type::Table(elem_u64);
    let ref_tbl = Type::Ref { mutable: true, inner: Box::new(tbl_ty.clone()) };
    let ref_u64 = Type::Ref { mutable: true, inner: Box::new(Type::U64) };
    let ch_new = add_intr(&mut m, "ch_new", vec![("cap", Type::U64, false)], Type::U64, MirIntrinsic::ChanNew { elem_ty: Type::U64 });
    let ch_send = add_intr(&mut m, "ch_send", vec![("h", Type::U64, false), ("v", Type::U64, false), ("dl", Type::U64, false), ("rej", ref_u64.clone(), true)], Type::I32, MirIntrinsic::ChanSendWait { elem_ty: Type::U64 });
    let nw = add_intr(&mut m, "nw", vec![("l", Type::U64, false), ("c", ref_tbl.clone(), false), ("ch", Type::U64, false), ("dl", Type::U64, false), ("os", ref_u64.clone(), true), ("or", ref_tbl, true), ("om", ref_u64, true)], Type::U32, MirIntrinsic::NetWait { elem_ty: Type::U64 });
    let a_new = add_intr(&mut m, "a_new", vec![("v", Type::U64, false)], Type::U64, MirIntrinsic::AtomicU64New);
    let a_add = add_intr(&mut m, "a_add", vec![("h", Type::U64, false), ("d", Type::U64, false)], Type::U64, MirIntrinsic::AtomicU64FetchAdd);
    let a_load = add_intr(&mut m, "a_load", vec![("h", Type::U64, false)], Type::U64, MirIntrinsic::AtomicU64Load);
    let gch = add_global_u64(&mut m, "g_ch");
    let gsum = add_global_u64(&mut m, "g_sum");

    let mk_waiter = |m: &mut Module, name: &str| {
        let mut f = Function::new(name, Type::I32, span);
        let _c = f.add_param("c", Type::U64, false, span);
        let b0 = f.add_block();
        let b1 = f.add_block();
        let b2 = f.add_block();
        let ch = f.add_local("ch", Type::U64, false, span);
        let sm = f.add_local("sm", Type::U64, false, span);
        let conns = f.add_local("conns", tbl_ty.clone(), true, span);
        let out_s = f.add_local("out_s", Type::U64, true, span);
        let out_r = f.add_local("out_r", tbl_ty.clone(), true, span);
        let out_m = f.add_local("out_m", Type::U64, true, span);
        let rc = f.add_local("rc", Type::U32, false, span);
        f.block_mut(b0).push(Statement::Assign { place: Place::local(ch), rvalue: Rvalue::ReadGlobal(gch), span });
        f.block_mut(b0).push(Statement::Assign { place: Place::local(sm), rvalue: Rvalue::ReadGlobal(gsum), span });
        f.block_mut(b0).push(Statement::Assign { place: Place::local(conns), rvalue: Rvalue::TableNew { table_id: tbl_id, capacity: Operand::Const(ConstValue::U32(0)) }, span });
        f.block_mut(b0).push(Statement::Assign { place: Place::local(out_s), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))), span });
        f.block_mut(b0).push(Statement::Assign { place: Place::local(out_r), rvalue: Rvalue::TableNew { table_id: tbl_id, capacity: Operand::Const(ConstValue::U32(0)) }, span });
        f.block_mut(b0).push(Statement::Assign { place: Place::local(out_m), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))), span });
        let rc_c = ref_local(&mut f, b0, conns, tbl_ty.clone());
        let rs = ref_local(&mut f, b0, out_s, Type::U64);
        let rr = ref_local(&mut f, b0, out_r, tbl_ty.clone());
        let rm = ref_local(&mut f, b0, out_m, Type::U64);
        call_ret(&mut f, b0, nw, vec![Operand::Const(ConstValue::U64(0)), Operand::Move(Place::local(rc_c)), Operand::copy_local(ch), Operand::Const(ConstValue::U64(u64::MAX)), Operand::Move(Place::local(rs)), Operand::Move(Place::local(rr)), Operand::Move(Place::local(rm))], Some(rc), b1);
        call_ret(&mut f, b1, a_add, vec![Operand::copy_local(sm), Operand::copy_local(out_m)], None, b2);
        f.block_mut(b2).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span });
        m.add_function(f)
    };
    let fw1 = mk_waiter(&mut m, "w1");
    let fw2 = mk_waiter(&mut m, "w2");

    let mut sender = Function::new("sender", Type::I32, span);
    let _c = sender.add_param("c", Type::U64, false, span);
    let b0 = sender.add_block();
    let b1 = sender.add_block();
    let b2 = sender.add_block();
    let ch = sender.add_local("ch", Type::U64, false, span);
    let rej = sender.add_local("rej", Type::U64, true, span);
    sender.block_mut(b0).push(Statement::Assign { place: Place::local(ch), rvalue: Rvalue::ReadGlobal(gch), span });
    sender.block_mut(b0).push(Statement::Assign { place: Place::local(rej), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))), span });
    let r1 = ref_local(&mut sender, b0, rej, Type::U64);
    call_ret(&mut sender, b0, ch_send, vec![Operand::copy_local(ch), Operand::Const(ConstValue::U64(20)), Operand::Const(ConstValue::U64(u64::MAX)), Operand::Move(Place::local(r1))], None, b1);
    let r2 = ref_local(&mut sender, b1, rej, Type::U64);
    call_ret(&mut sender, b1, ch_send, vec![Operand::copy_local(ch), Operand::Const(ConstValue::U64(22)), Operand::Const(ConstValue::U64(u64::MAX)), Operand::Move(Place::local(r2))], None, b2);
    sender.block_mut(b2).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span });
    let fs = m.add_function(sender);

    let scope = add_intr(&mut m, "scope", vec![("c", Type::U64, false)], Type::I32, MirIntrinsic::TaskScopeRun { tasks: vec![fw1, fw2, fs], on_cancel: vec![] });
    let mut main = Function::new("main", Type::U64, span);
    let bs: Vec<_> = (0..5).map(|_| main.add_block()).collect();
    let ch = main.add_local("ch", Type::U64, false, span);
    let sm = main.add_local("sm", Type::U64, false, span);
    let out = main.add_local("out", Type::U64, false, span);
    call_ret(&mut main, bs[0], ch_new, vec![Operand::Const(ConstValue::U64(1))], Some(ch), bs[1]);
    main.block_mut(bs[1]).push(Statement::WriteGlobal { global: gch, value: Operand::copy_local(ch), span });
    call_ret(&mut main, bs[1], a_new, vec![Operand::Const(ConstValue::U64(0))], Some(sm), bs[2]);
    main.block_mut(bs[2]).push(Statement::WriteGlobal { global: gsum, value: Operand::copy_local(sm), span });
    call_ret(&mut main, bs[2], scope, vec![Operand::Const(ConstValue::U64(0))], None, bs[3]);
    call_ret(&mut main, bs[3], a_load, vec![Operand::copy_local(sm)], Some(out), bs[4]);
    main.block_mut(bs[4]).set_term(Terminator::Return { value: Operand::copy_local(out), span });
    m.add_function(main);

    verify_all(&mut m).expect("verify nw_loser");
    let mut vm = Vm::new(&m);
    assert_eq!(vm.call_by_name("main", vec![]), Ok(Value::U64(42)));
}

#[test]
fn net_wait_on_rendezvous_channel_pairs_with_send_wait() {
    let span = Span::synthetic();
    let mut m = Module::new("nw_rdv");
    let elem_u64 = m.add_table_type("u64s", Type::U64);
    let tbl_id = m.add_table("conns", elem_u64);
    let tbl_ty = Type::Table(elem_u64);
    let ref_tbl = Type::Ref { mutable: true, inner: Box::new(tbl_ty.clone()) };
    let ref_u64 = Type::Ref { mutable: true, inner: Box::new(Type::U64) };
    let ch_new = add_intr(&mut m, "ch_new", vec![], Type::U64, MirIntrinsic::ChanNewRendezvous { elem_ty: Type::U64 });
    let ch_send = add_intr(&mut m, "ch_send", vec![("h", Type::U64, false), ("v", Type::U64, false), ("dl", Type::U64, false), ("rej", ref_u64.clone(), true)], Type::I32, MirIntrinsic::ChanSendWait { elem_ty: Type::U64 });
    let nw = add_intr(&mut m, "nw", vec![("l", Type::U64, false), ("c", ref_tbl.clone(), false), ("ch", Type::U64, false), ("dl", Type::U64, false), ("os", ref_u64.clone(), true), ("or", ref_tbl, true), ("om", ref_u64, true)], Type::U32, MirIntrinsic::NetWait { elem_ty: Type::U64 });
    let a_new = add_intr(&mut m, "a_new", vec![("v", Type::U64, false)], Type::U64, MirIntrinsic::AtomicU64New);
    let a_add = add_intr(&mut m, "a_add", vec![("h", Type::U64, false), ("d", Type::U64, false)], Type::U64, MirIntrinsic::AtomicU64FetchAdd);
    let a_load = add_intr(&mut m, "a_load", vec![("h", Type::U64, false)], Type::U64, MirIntrinsic::AtomicU64Load);
    let gch = add_global_u64(&mut m, "g_ch");
    let gsum = add_global_u64(&mut m, "g_sum");

    let mut waiter = Function::new("waiter", Type::I32, span);
    let _c = waiter.add_param("c", Type::U64, false, span);
    let b0 = waiter.add_block();
    let b1 = waiter.add_block();
    let b2 = waiter.add_block();
    let ch = waiter.add_local("ch", Type::U64, false, span);
    let sm = waiter.add_local("sm", Type::U64, false, span);
    let conns = waiter.add_local("conns", tbl_ty.clone(), true, span);
    let out_s = waiter.add_local("out_s", Type::U64, true, span);
    let out_r = waiter.add_local("out_r", tbl_ty.clone(), true, span);
    let out_m = waiter.add_local("out_m", Type::U64, true, span);
    waiter.block_mut(b0).push(Statement::Assign { place: Place::local(ch), rvalue: Rvalue::ReadGlobal(gch), span });
    waiter.block_mut(b0).push(Statement::Assign { place: Place::local(sm), rvalue: Rvalue::ReadGlobal(gsum), span });
    waiter.block_mut(b0).push(Statement::Assign { place: Place::local(conns), rvalue: Rvalue::TableNew { table_id: tbl_id, capacity: Operand::Const(ConstValue::U32(0)) }, span });
    waiter.block_mut(b0).push(Statement::Assign { place: Place::local(out_s), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))), span });
    waiter.block_mut(b0).push(Statement::Assign { place: Place::local(out_r), rvalue: Rvalue::TableNew { table_id: tbl_id, capacity: Operand::Const(ConstValue::U32(0)) }, span });
    waiter.block_mut(b0).push(Statement::Assign { place: Place::local(out_m), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))), span });
    let rc_c = ref_local(&mut waiter, b0, conns, tbl_ty.clone());
    let rs = ref_local(&mut waiter, b0, out_s, Type::U64);
    let rr = ref_local(&mut waiter, b0, out_r, tbl_ty);
    let rm = ref_local(&mut waiter, b0, out_m, Type::U64);
    call_ret(&mut waiter, b0, nw, vec![Operand::Const(ConstValue::U64(0)), Operand::Move(Place::local(rc_c)), Operand::copy_local(ch), Operand::Const(ConstValue::U64(u64::MAX)), Operand::Move(Place::local(rs)), Operand::Move(Place::local(rr)), Operand::Move(Place::local(rm))], None, b1);
    call_ret(&mut waiter, b1, a_add, vec![Operand::copy_local(sm), Operand::copy_local(out_m)], None, b2);
    waiter.block_mut(b2).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span });
    let fw = m.add_function(waiter);

    let mut sender = Function::new("sender", Type::I32, span);
    let _c = sender.add_param("c", Type::U64, false, span);
    let b0 = sender.add_block();
    let b1 = sender.add_block();
    let ch = sender.add_local("ch", Type::U64, false, span);
    let rej = sender.add_local("rej", Type::U64, true, span);
    sender.block_mut(b0).push(Statement::Assign { place: Place::local(ch), rvalue: Rvalue::ReadGlobal(gch), span });
    sender.block_mut(b0).push(Statement::Assign { place: Place::local(rej), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))), span });
    let r = ref_local(&mut sender, b0, rej, Type::U64);
    call_ret(&mut sender, b0, ch_send, vec![Operand::copy_local(ch), Operand::Const(ConstValue::U64(42)), Operand::Const(ConstValue::U64(u64::MAX)), Operand::Move(Place::local(r))], None, b1);
    sender.block_mut(b1).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span });
    let fs = m.add_function(sender);

    let scope = add_intr(&mut m, "scope", vec![("c", Type::U64, false)], Type::I32, MirIntrinsic::TaskScopeRun { tasks: vec![fw, fs], on_cancel: vec![] });
    let mut main = Function::new("main", Type::U64, span);
    let bs: Vec<_> = (0..5).map(|_| main.add_block()).collect();
    let ch = main.add_local("ch", Type::U64, false, span);
    let sm = main.add_local("sm", Type::U64, false, span);
    let out = main.add_local("out", Type::U64, false, span);
    call_ret(&mut main, bs[0], ch_new, vec![], Some(ch), bs[1]);
    main.block_mut(bs[1]).push(Statement::WriteGlobal { global: gch, value: Operand::copy_local(ch), span });
    call_ret(&mut main, bs[1], a_new, vec![Operand::Const(ConstValue::U64(0))], Some(sm), bs[2]);
    main.block_mut(bs[2]).push(Statement::WriteGlobal { global: gsum, value: Operand::copy_local(sm), span });
    call_ret(&mut main, bs[2], scope, vec![Operand::Const(ConstValue::U64(0))], None, bs[3]);
    call_ret(&mut main, bs[3], a_load, vec![Operand::copy_local(sm)], Some(out), bs[4]);
    main.block_mut(bs[4]).set_term(Terminator::Return { value: Operand::copy_local(out), span });
    m.add_function(main);

    verify_all(&mut m).expect("verify nw_rdv");
    let mut vm = Vm::new(&m);
    assert_eq!(vm.call_by_name("main", vec![]), Ok(Value::U64(42)));
}

#[test]
fn nested_spinning_child_does_not_starve_outer_sender() {
    let span = Span::synthetic();
    let mut m = Module::new("nested_spin");
    let ref_u64 = Type::Ref { mutable: true, inner: Box::new(Type::U64) };
    let ch_new = add_intr(&mut m, "ch_new", vec![("cap", Type::U64, false)], Type::U64, MirIntrinsic::ChanNew { elem_ty: Type::U64 });
    let ch_recv_st = add_intr(&mut m, "ch_recv_st", vec![("h", Type::U64, false), ("out", ref_u64.clone(), true)], Type::I32, MirIntrinsic::ChanRecvState { elem_ty: Type::U64 });
    let ch_send = add_intr(&mut m, "ch_send", vec![("h", Type::U64, false), ("v", Type::U64, false), ("dl", Type::U64, false), ("rej", ref_u64, true)], Type::I32, MirIntrinsic::ChanSendWait { elem_ty: Type::U64 });
    let a_new = add_intr(&mut m, "a_new", vec![("v", Type::U64, false)], Type::U64, MirIntrinsic::AtomicU64New);
    let a_store = add_intr(&mut m, "a_store", vec![("h", Type::U64, false), ("v", Type::U64, false)], Type::Unit, MirIntrinsic::AtomicU64Store);
    let a_load = add_intr(&mut m, "a_load", vec![("h", Type::U64, false)], Type::U64, MirIntrinsic::AtomicU64Load);
    let s_new = add_intr(&mut m, "s_new", vec![], Type::U64, MirIntrinsic::TaskScopeNew);
    let s_join = add_intr(&mut m, "s_join", vec![("s", Type::U64, false)], Type::I32, MirIntrinsic::TaskScopeJoin);
    let gch = add_global_u64(&mut m, "g_ch");
    let gres = add_global_u64(&mut m, "g_res");

    let mut spinner = Function::new("spinner", Type::I32, span);
    let _c = spinner.add_param("c", Type::U64, false, span);
    let b0 = spinner.add_block();
    let b1 = spinner.add_block();
    let b2 = spinner.add_block();
    let b3 = spinner.add_block();
    let ch = spinner.add_local("ch", Type::U64, false, span);
    let rs = spinner.add_local("rs", Type::U64, false, span);
    let out = spinner.add_local("out", Type::U64, true, span);
    let st = spinner.add_local("st", Type::I32, false, span);
    let got = spinner.add_local("got", Type::Bool, false, span);
    spinner.block_mut(b0).push(Statement::Assign { place: Place::local(ch), rvalue: Rvalue::ReadGlobal(gch), span });
    spinner.block_mut(b0).push(Statement::Assign { place: Place::local(rs), rvalue: Rvalue::ReadGlobal(gres), span });
    spinner.block_mut(b0).push(Statement::Assign { place: Place::local(out), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))), span });
    spinner.block_mut(b0).set_term(Terminator::Goto(b1));
    let r = ref_local(&mut spinner, b1, out, Type::U64);
    call_ret(&mut spinner, b1, ch_recv_st, vec![Operand::copy_local(ch), Operand::Move(Place::local(r))], Some(st), b2);
    spinner.block_mut(b2).push(Statement::Assign { place: Place::local(got), rvalue: Rvalue::BinaryOp { op: BinOp::Eq, lhs: Operand::copy_local(st), rhs: Operand::Const(ConstValue::I32(1)) }, span });
    spinner.block_mut(b2).set_term(Terminator::Branch { cond: Operand::copy_local(got), then_block: b3, else_block: b1, span });
    let b4 = spinner.add_block();
    call_ret(&mut spinner, b3, a_store, vec![Operand::copy_local(rs), Operand::copy_local(out)], None, b4);
    spinner.block_mut(b4).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span });
    let f_spin = m.add_function(spinner);

    let sp_spin = add_intr(&mut m, "sp_spin", vec![("s", Type::U64, false), ("c", Type::U64, false)], Type::U64, MirIntrinsic::TaskSpawn { task_fn: f_spin, on_cancel: None, discard: None });
    let mut holder = Function::new("holder", Type::I32, span);
    let _c = holder.add_param("c", Type::U64, false, span);
    let b0 = holder.add_block();
    let b1 = holder.add_block();
    let b2 = holder.add_block();
    let b3 = holder.add_block();
    let ns = holder.add_local("ns", Type::U64, false, span);
    call_ret(&mut holder, b0, s_new, vec![], Some(ns), b1);
    call_ret(&mut holder, b1, sp_spin, vec![Operand::copy_local(ns), Operand::Const(ConstValue::U64(0))], None, b2);
    call_ret(&mut holder, b2, s_join, vec![Operand::copy_local(ns)], None, b3);
    holder.block_mut(b3).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span });
    let f_holder = m.add_function(holder);

    let mut sender = Function::new("sender", Type::I32, span);
    let _c = sender.add_param("c", Type::U64, false, span);
    let b0 = sender.add_block();
    let b1 = sender.add_block();
    let ch = sender.add_local("ch", Type::U64, false, span);
    let rej = sender.add_local("rej", Type::U64, true, span);
    sender.block_mut(b0).push(Statement::Assign { place: Place::local(ch), rvalue: Rvalue::ReadGlobal(gch), span });
    sender.block_mut(b0).push(Statement::Assign { place: Place::local(rej), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))), span });
    let r = ref_local(&mut sender, b0, rej, Type::U64);
    call_ret(&mut sender, b0, ch_send, vec![Operand::copy_local(ch), Operand::Const(ConstValue::U64(42)), Operand::Const(ConstValue::U64(u64::MAX)), Operand::Move(Place::local(r))], None, b1);
    sender.block_mut(b1).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span });
    let f_sender = m.add_function(sender);

    let scope = add_intr(&mut m, "scope", vec![("c", Type::U64, false)], Type::I32, MirIntrinsic::TaskScopeRun { tasks: vec![f_holder, f_sender], on_cancel: vec![] });
    let mut main = Function::new("main", Type::U64, span);
    let bs: Vec<_> = (0..5).map(|_| main.add_block()).collect();
    let ch = main.add_local("ch", Type::U64, false, span);
    let rs = main.add_local("rs", Type::U64, false, span);
    let out = main.add_local("out", Type::U64, false, span);
    call_ret(&mut main, bs[0], ch_new, vec![Operand::Const(ConstValue::U64(1))], Some(ch), bs[1]);
    main.block_mut(bs[1]).push(Statement::WriteGlobal { global: gch, value: Operand::copy_local(ch), span });
    call_ret(&mut main, bs[1], a_new, vec![Operand::Const(ConstValue::U64(0))], Some(rs), bs[2]);
    main.block_mut(bs[2]).push(Statement::WriteGlobal { global: gres, value: Operand::copy_local(rs), span });
    call_ret(&mut main, bs[2], scope, vec![Operand::Const(ConstValue::U64(0))], None, bs[3]);
    call_ret(&mut main, bs[3], a_load, vec![Operand::copy_local(rs)], Some(out), bs[4]);
    main.block_mut(bs[4]).set_term(Terminator::Return { value: Operand::copy_local(out), span });
    m.add_function(main);

    verify_all(&mut m).expect("verify nested_spin");
    let mut vm = Vm::with_config(&m, slime_vm::VmConfig { max_steps: 20_000, max_call_depth: 64 });
    assert_eq!(vm.call_by_name("main", vec![]), Ok(Value::U64(42)));
}

#[test]
fn socket_wait_bytes_count_nested_write_buffer_vec() {
    struct WriteParkCaps {
        now: u64,
        polled: u32,
    }
    impl CapabilityProvider for WriteParkCaps {
        fn call(&mut self, cap: &str, method: &str, _args: &[Value]) -> Result<Value, TrapCode> {
            match (cap, method) {
                ("Clock", "now_ns") => Ok(Value::U64(self.now)),
                _ => Err(TrapCode::MissingCapability),
            }
        }
        fn clock_now_ns(&mut self) -> Option<u64> {
            Some(self.now)
        }
        fn is_virtual_clock(&self) -> bool {
            true
        }
        fn advance_virtual_clock_to(&mut self, target_ns: u64) -> bool {
            if target_ns > self.now {
                self.now = target_ns;
                true
            } else {
                false
            }
        }
        fn try_call_net_in_task(
            &mut self,
            _task_id: u32,
            method: &str,
            _args: &[Value],
        ) -> Option<Result<Option<Value>, TrapCode>> {
            if method == "tcpstream_write" {
                self.polled += 1;
                Some(Ok(None))
            } else {
                None
            }
        }
    }

    let span = Span::synthetic();
    let mut m = Module::new("sock_buf_bytes");
    let res_ty = m.add_enum(slime_mir::EnumDef {
        id: slime_mir::EnumId(0),
        name: "Res".into(),
        variants: vec![
            slime_mir::VariantDef { name: "Ok".into(), payload: vec![Type::U64], span },
            slime_mir::VariantDef { name: "Err".into(), payload: vec![Type::U32], span },
        ],
        is_copy: true,
        span,
    });
    let mut writer = Function::new("writer", Type::I32, span);
    writer.needs.insert("Net");
    let _c = writer.add_param("c", Type::U64, false, span);
    let b0 = writer.add_block();
    let arr_ty = Type::Array(Box::new(Type::U32), 128);
    let buf = writer.add_local("buf", arr_ty, false, span);
    let dst = writer.add_local("res", Type::Enum(res_ty), false, span);
    writer.block_mut(b0).push(Statement::Assign {
        place: Place::local(buf),
        rvalue: Rvalue::Aggregate {
            kind: slime_mir::AggregateKind::Array(Type::U32),
            operands: vec![Operand::Const(ConstValue::U32(65)); 128],
        },
        span,
    });
    writer.block_mut(b0).push(Statement::CapabilityCall {
        cap: "Net".into(),
        method: "tcpstream_write".into(),
        args: vec![
            Operand::Const(ConstValue::U64(1)),
            Operand::copy_local(buf),
            Operand::Const(ConstValue::U64(5_000_000_000)),
        ],
        dst: Some(Place::local(dst)),
        span,
    });
    writer.block_mut(b0).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span });
    let f_writer = m.add_function(writer);
    let scope = add_intr(&mut m, "scope", vec![("c", Type::U64, false)], Type::I32, MirIntrinsic::TaskScopeRun { tasks: vec![f_writer], on_cancel: vec![] });
    let mut main = Function::new("main", Type::U32, span);
    main.needs.insert("Net");
    let b0 = main.add_block();
    let b1 = main.add_block();
    call_ret(&mut main, b0, scope, vec![Operand::Const(ConstValue::U64(0))], None, b1);
    main.block_mut(b1).set_term(Terminator::Return { value: Operand::Const(ConstValue::U32(42)), span });
    m.add_function(main);

    verify_all(&mut m).expect("verify sock_buf_bytes");
    let mut vm = Vm::new(&m);
    let mut caps = WriteParkCaps { now: 0, polled: 0 };
    assert_eq!(vm.call_by_name_with_caps("main", vec![], &mut caps, None), Ok(Value::U32(42)));
    let sock_bytes = vm.parked_wait_bytes().bytes_for(slime_vm::ParkedWaitKind::Socket);
    let expected_floor = 128 * std::mem::size_of::<Value>();
    eprintln!("socket_wait_bytes_with_128_u32_buf = {sock_bytes} B (floor={expected_floor} B)");
    assert!(
        sock_bytes >= expected_floor,
        "Socket bytes {sock_bytes} B undercounted nested buffer floor {expected_floor} B"
    );
}
