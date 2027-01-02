//! Verify that a callback can hold an outer lock while waiting for an inner lock.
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

fn run_workers(n: usize, expect: i32) -> LiveSession {
    run_callback_workers(n, expect, true)
}

fn run_callback_workers(n: usize, expect: i32, nested: bool) -> LiveSession {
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
    let mut callback = Function::new("acquire_inside", Type::I64, sp());
    let value = callback.add_param(
        "p",
        Type::Ref {
            mutable: true,
            inner: Box::new(Type::U64),
        },
        true,
        sp(),
    );
    let extra = callback.add_param("extra", Type::U64, false, sp());
    let first = callback.add_block();
    let released = if nested {
        let acquired = callback.add_block();
        let released = callback.add_block();
        call_ret(
            &mut callback,
            first,
            acquire,
            vec![Operand::Copy(Place::local(value).deref())],
            None,
            acquired,
        );
        call_ret(
            &mut callback,
            acquired,
            release,
            vec![Operand::Copy(Place::local(value).deref())],
            None,
            released,
        );
        released
    } else {
        first
    };
    callback
        .block_mut(released)
        .push(slime_mir::Statement::Assign {
            place: Place::local(value).deref(),
            rvalue: slime_mir::Rvalue::Use(Operand::copy_local(extra)),
            span: sp(),
        });
    callback.block_mut(released).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::I64(42)),
        span: sp(),
    });
    let cb = m.add_function(callback);
    let with = add_intr(
        &mut m,
        "with",
        vec![("outer", Type::U64), ("extra", Type::U64)],
        Type::I64,
        MirIntrinsic::LockWith {
            elem_ty: Type::U64,
            callback: cb,
        },
    );
    let mut worker = Function::new("worker", Type::I32, sp());
    let l = worker.add_param("l", Type::U64, false, sp());
    let result = worker.add_local("result", Type::I64, false, sp());
    let first = worker.add_block();
    let end = worker.add_block();
    call_ret(
        &mut worker,
        first,
        with,
        vec![Operand::copy_local(l), Operand::copy_local(l)],
        Some(result),
        end,
    );
    let ok = worker.add_local("ok", Type::Bool, false, sp());
    let success = worker.add_block();
    let failure = worker.add_block();
    worker.block_mut(end).push(slime_mir::Statement::Assign {
        place: Place::local(ok),
        rvalue: slime_mir::Rvalue::BinaryOp {
            op: slime_mir::BinOp::Eq,
            lhs: Operand::copy_local(result),
            rhs: Operand::Const(ConstValue::I64(42)),
        },
        span: sp(),
    });
    worker.block_mut(end).set_term(Terminator::Branch {
        cond: Operand::copy_local(ok),
        then_block: success,
        else_block: failure,
        span: sp(),
    });
    worker.block_mut(failure).set_term(Terminator::Trap {
        code: slime_mir::TrapCode::Panic,
        span: sp(),
    });
    worker.block_mut(success).set_term(Terminator::Return {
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
    let outer = main.add_local("outer", Type::U64, false, sp());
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
    let next = main.add_block();
    call_ret(
        &mut main,
        b[1],
        new,
        vec![Operand::copy_local(h)],
        Some(outer),
        next,
    );
    call_ret(&mut main, next, scope, vec![], Some(sc), b[2]);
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
            vec![Operand::copy_local(sc), Operand::copy_local(outer)],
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
    let final_bb = main.add_block();
    call_ret(
        &mut main,
        b[6 + n],
        dispose,
        vec![Operand::copy_local(outer)],
        None,
        final_bb,
    );
    main.block_mut(final_bb).set_term(Terminator::Return {
        value: Operand::copy_local(ret),
        span: sp(),
    });
    let entry = m.add_function(main);
    m.entry_points.push(entry);
    verify_module(&m).expect("lock worker MIR");
    let mut session = LiveSession::new(m, JitOptions::default()).expect("jit");
    assert_eq!(
        session.call_by_name("main", vec![]).expect("run"),
        Value::I32(expect)
    );
    assert_eq!(session.coro_live_frame_bytes(), 0);
    session
}

#[test]
fn release_without_waiters() {
    let host = run_workers(0, 0);
    assert_eq!(host.fiber_spawned_count(), 0);
}
#[test]
fn nested_callback_wait_uses_a_continuation() {
    let session = run_workers(1, 0);
    assert_eq!(session.coro_spawned_count(), 1);
    assert_eq!(session.fiber_spawned_count(), 0);
}

#[test]
fn callback_writes_are_visible_and_reentry_traps() {
    // The first callback changes the protected inner handle to its outer
    // handle. The second callback must observe that write and reject reentry.
    let session = run_workers(2, slime_mir::TrapCode::Panic as i32);
    assert_eq!(session.coro_spawned_count(), 2);
    assert_eq!(session.fiber_spawned_count(), 0);
    assert_eq!(session.alloc_count(), session.free_count());
}

#[test]
fn leaf_callback_still_waits_for_the_outer_ticket() {
    let host = run_callback_workers(12, 0, false);
    assert_eq!(host.coro_spawned_count(), 12);
    assert_eq!(host.fiber_spawned_count(), 0);
    assert_eq!(host.alloc_count(), host.free_count());
}
