//! Independent boundary review of compact discard; helper copied from the existing S04 fixture.
use slime_cranelift::{JitOptions, LiveSession};
use slime_mir::{
    verify_module, ConstValue, FuncId, Function, MirIntrinsic, Module, Operand, Place, PrintFormat,
    Span, Statement, Terminator, Type,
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

fn run(n: usize, status: i32, with_discard: bool, static_scope: bool) -> LiveSession {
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
        value: Operand::Const(ConstValue::I32(status)),
        span: sp(),
    });
    let task_fn = m.add_function(worker);
    let discard = {
        let mut f = Function::new("discard", Type::Unit, sp());
        f.add_param("ctx", Type::U64, false, sp());
        let bb = f.add_block();
        f.block_mut(bb).push(Statement::Print {
            format: PrintFormat::Signed,
            value: Some(Operand::Const(ConstValue::I32(1))),
            newline: true,
            span: sp(),
        });
        f.block_mut(bb).set_term(Terminator::Return {
            value: Operand::Const(ConstValue::Unit),
            span: sp(),
        });
        m.add_function(f)
    };
    let on_cancel = {
        let mut f = Function::new("on_cancel", Type::Unit, sp());
        f.add_param("ctx", Type::U64, false, sp());
        let bb = f.add_block();
        f.block_mut(bb).push(Statement::Print {
            format: PrintFormat::Signed,
            value: Some(Operand::Const(ConstValue::I32(2))),
            newline: true,
            span: sp(),
        });
        f.block_mut(bb).set_term(Terminator::Return {
            value: Operand::Const(ConstValue::Unit),
            span: sp(),
        });
        m.add_function(f)
    };
    let spawn = add_intr(
        &mut m,
        "spawn",
        vec![("s", Type::U64), ("l", Type::U64)],
        Type::U64,
        MirIntrinsic::TaskSpawn {
            task_fn,
            discard: with_discard.then_some(discard),
            on_cancel: with_discard.then_some(on_cancel),
        },
    );
    let mut parent = Function::new("parent", Type::I32, sp());
    let h = parent.add_param("lock", Type::U64, false, sp());
    let rc = parent.add_local("rc", Type::I32, false, sp());
    let start = parent.add_block();
    let end = parent.add_block();
    if static_scope {
        let run_scope = add_intr(
            &mut m,
            "run_scope",
            vec![("lock", Type::U64)],
            Type::I32,
            MirIntrinsic::TaskScopeRun {
                tasks: vec![task_fn, task_fn],
                on_cancel: vec![on_cancel, on_cancel],
            },
        );
        call_ret(
            &mut parent,
            start,
            run_scope,
            vec![Operand::copy_local(h)],
            Some(rc),
            end,
        );
    } else {
        let sc = parent.add_local("sc", Type::U64, false, sp());
        let tid = parent.add_local("tid", Type::U64, true, sp());
        let limit = add_intr(
            &mut m,
            "limit",
            vec![("s", Type::U64), ("n", Type::U64), ("running", Type::Bool)],
            Type::Unit,
            MirIntrinsic::TaskScopeSetLimit,
        );
        let b = (0..4).map(|_| parent.add_block()).collect::<Vec<_>>();
        call_ret(&mut parent, start, scope, vec![], Some(sc), b[0]);
        call_ret(
            &mut parent,
            b[0],
            limit,
            vec![
                Operand::copy_local(sc),
                Operand::Const(ConstValue::U64(1)),
                Operand::Const(ConstValue::Bool(true)),
            ],
            None,
            b[1],
        );
        for i in 1..3 {
            call_ret(
                &mut parent,
                b[i],
                spawn,
                vec![Operand::copy_local(sc), Operand::copy_local(h)],
                Some(tid),
                b[i + 1],
            );
        }
        call_ret(
            &mut parent,
            b[3],
            join,
            vec![Operand::copy_local(sc)],
            Some(rc),
            end,
        );
    }
    parent.block_mut(end).set_term(Terminator::Return {
        value: Operand::copy_local(rc),
        span: sp(),
    });
    let task_fn = m.add_function(parent);
    let spawn = add_intr(
        &mut m,
        "parent_spawn",
        vec![("s", Type::U64), ("h", Type::U64)],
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
        Value::I32(status)
    );
    assert_eq!(session.coro_live_frame_bytes(), 0);
    session
}

#[test]
fn dynamic_discard_keeps_compact_workers() {
    let control = run(4, 0, false, false);
    assert_eq!(control.coro_spawned_count(), 12);
    assert_eq!(control.fiber_spawned_count(), 0);

    let hooked = run(4, 0, true, false);
    assert_eq!(hooked.coro_spawned_count(), 12);
    assert_eq!(hooked.fiber_spawned_count(), 0);
    assert_eq!(hooked.alloc_count(), hooked.free_count());

    let static_hooked = run(4, 0, true, true);
    assert_eq!(static_hooked.coro_spawned_count(), 12);
    assert_eq!(static_hooked.fiber_spawned_count(), 0);
    assert_eq!(static_hooked.alloc_count(), static_hooked.free_count());

    let mut failed = run(1, 17, true, false);
    assert_eq!(failed.coro_spawned_count(), 3);
    assert_eq!(failed.fiber_spawned_count(), 0);
    assert_eq!(failed.alloc_count(), failed.free_count());
    let output = failed.take_stdout();
    let mut hooks: Vec<_> = output.lines().collect();
    hooks.sort_unstable();
    assert_eq!(
        hooks,
        ["1", "2"],
        "one pre-start discard and one started cancellation hook"
    );

    let mut static_failed = run(1, 17, true, true);
    assert_eq!(static_failed.coro_spawned_count(), 3);
    assert_eq!(static_failed.fiber_spawned_count(), 0);
    assert_eq!(static_failed.alloc_count(), static_failed.free_count());
    assert_eq!(
        static_failed.take_stdout(),
        "2\n2\n",
        "both started tasks get one cancellation hook"
    );
}

    #[test]
    fn compact_discard_handles_empty_single_and_many_parents() {
        for n in [0usize, 1, 7] {
            let session = run(n, 0, true, false);
            assert_eq!(session.coro_spawned_count(), (n * 3) as u64);
            assert_eq!(session.fiber_spawned_count(), 0);
            assert_eq!(session.alloc_count(), session.free_count());
        }
        let failed = run(1, 17, true, false);
        assert_eq!(failed.coro_spawned_count(), 3);
        assert_eq!(failed.fiber_spawned_count(), 0);
        assert_eq!(failed.alloc_count(), failed.free_count());
    }
