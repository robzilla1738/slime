//! Verify fair ticket-lock workers can park without OS stacks.
use slime_cranelift::{JitOptions, LiveSession};
use slime_mir::{
    verify_module, ConstValue, FuncId, Function, MirIntrinsic, Module, Operand, Place, Span,
    Terminator, Type,
};
use slime_vm::Value;

fn sp() -> Span {
    Span::synthetic()
}

fn add_intr(
    m: &mut Module,
    name: &str,
    params: Vec<(&str, Type)>,
    ret: Type,
    intr: MirIntrinsic,
) -> FuncId {
    let mut f = Function::new(name, ret, sp());
    for (pname, pty) in params {
        f.add_param(pname, pty, false, sp());
    }
    f.intrinsic = Some(intr);
    m.add_function(f)
}

fn call_ret(
    f: &mut Function,
    bb: slime_mir::BlockId,
    callee: FuncId,
    args: Vec<Operand>,
    dst: Option<slime_mir::LocalId>,
    next: slime_mir::BlockId,
) {
    f.block_mut(bb).set_term(Terminator::Call {
        callee: Operand::FuncRef(callee),
        args,
        dst: dst.map(Place::local),
        next,
        span: sp(),
    });
}

fn workers(n: usize) -> LiveSession {
    let mut m = Module::new("ticket_workers");
    let new = add_intr(
        &mut m,
        "new",
        vec![("v", Type::U64)],
        Type::U64,
        MirIntrinsic::LockNew { elem_ty: Type::U64 },
    );
    let acquire = add_intr(
        &mut m,
        "acquire",
        vec![("lock", Type::U64)],
        Type::Unit,
        MirIntrinsic::LockAcquire,
    );
    let release = add_intr(
        &mut m,
        "release",
        vec![("lock", Type::U64)],
        Type::Unit,
        MirIntrinsic::LockRelease,
    );
    let dispose = add_intr(
        &mut m,
        "dispose",
        vec![("lock", Type::U64)],
        Type::Unit,
        MirIntrinsic::LockDrop { elem_ty: Type::U64, drop_fn: None },
    );
    let scope = add_intr(
        &mut m,
        "scope",
        vec![],
        Type::U64,
        MirIntrinsic::TaskScopeNew,
    );
    let join = add_intr(
        &mut m,
        "join",
        vec![("scope", Type::U64)],
        Type::I32,
        MirIntrinsic::TaskScopeJoin,
    );
    let mut worker = Function::new("worker", Type::I32, sp());
    let l = worker.add_param("l", Type::U64, false, sp());
    let first = worker.add_block();
    let second = worker.add_block();
    let end = worker.add_block();
    call_ret(
        &mut worker,
        first,
        acquire,
        vec![Operand::copy_local(l)],
        None,
        second,
    );
    call_ret(
        &mut worker,
        second,
        release,
        vec![Operand::copy_local(l)],
        None,
        end,
    );
    worker.block_mut(end).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::I32(0)),
        span: sp(),
    });
    let task_fn = m.add_function(worker);
    let spawn = add_intr(
        &mut m,
        "spawn",
        vec![("s", Type::U64), ("l", Type::U64)],
        Type::U64,
        MirIntrinsic::TaskSpawn {
            task_fn,
            discard: None,
            on_cancel: None,
        },
    );
    let mut main = Function::new("main", Type::I32, sp());
    let h = main.add_local("h", Type::U64, false, sp());
    let sc = main.add_local("sc", Type::U64, false, sp());
    let tid = main.add_local("tid", Type::U64, true, sp());
    let ret = main.add_local("ret", Type::I32, false, sp());
    let b = (0..n + 7).map(|_| main.add_block()).collect::<Vec<_>>();
    call_ret(
        &mut main,
        b[0],
        new,
        vec![Operand::Const(ConstValue::U64(0))],
        Some(h),
        b[1],
    );
    call_ret(&mut main, b[1], scope, vec![], Some(sc), b[2]);
    call_ret(
        &mut main,
        b[2],
        acquire,
        vec![Operand::copy_local(h)],
        None,
        b[3],
    );
    for i in 0..n {
        call_ret(
            &mut main,
            b[3 + i],
            spawn,
            vec![Operand::copy_local(sc), Operand::copy_local(h)],
            Some(tid),
            b[4 + i],
        );
    }
    call_ret(
        &mut main,
        b[3 + n],
        release,
        vec![Operand::copy_local(h)],
        None,
        b[4 + n],
    );
    call_ret(
        &mut main,
        b[4 + n],
        join,
        vec![Operand::copy_local(sc)],
        Some(ret),
        b[5 + n],
    );
    call_ret(
        &mut main,
        b[5 + n],
        dispose,
        vec![Operand::copy_local(h)],
        None,
        b[6 + n],
    );
    main.block_mut(b[6 + n]).set_term(Terminator::Return {
        value: Operand::copy_local(ret),
        span: sp(),
    });
    let entry = m.add_function(main);
    m.entry_points.push(entry);
    verify_module(&m).expect("lock worker MIR");
    let mut session = LiveSession::new(m, JitOptions::default()).expect("jit");
    assert_eq!(
        session.call_by_name("main", vec![]).expect("run"),
        Value::I32(0)
    );
    assert_eq!(session.coro_live_frame_bytes(), 0);
    session
}

#[test]
fn release_without_waiters() {
    let host = workers(0);
    assert_eq!(host.fiber_spawned_count(), 0);
}
#[test]
fn ticket_handoff_does_not_allocate_os_fibers() {
    let session = workers(32);
    assert_eq!(session.coro_spawned_count(), 32);
    assert_eq!(session.fiber_spawned_count(), 0);
}
