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
