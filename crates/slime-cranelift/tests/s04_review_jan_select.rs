//! Exercise successive logical prefixes of the same immutable handle array.
use slime_cranelift::{JitOptions, LiveSession};
use slime_mir::{
    verify_module, AggregateKind, BinOp, BlockId, ConstValue, FuncId, Function, LocalId,
    MirIntrinsic, Module, Operand, Place, Rvalue, Span, Statement, Terminator, TrapCode, Type,
};
use slime_vm::Value;

fn intrinsic(m: &mut Module, name: &str, args: &[Type], ret: Type, code: MirIntrinsic) -> FuncId {
    let mut f = Function::new(name, ret, Span::synthetic());
    for (n, ty) in args.iter().enumerate() {
        f.add_param(format!("arg{n}"), ty.clone(), false, Span::synthetic());
    }
    f.intrinsic = Some(code);
    m.add_function(f)
}

fn call(
    f: &mut Function,
    b: BlockId,
    id: FuncId,
    args: Vec<Operand>,
    dest: Option<LocalId>,
) -> BlockId {
    let next = f.add_block();
    f.block_mut(b).set_term(Terminator::Call {
        callee: Operand::FuncRef(id),
        args,
        dst: dest.map(Place::local),
        next,
        span: Span::synthetic(),
    });
    next
}

fn read(local: LocalId) -> Operand {
    Operand::Copy(Place::local(local))
}

fn num(n: u64) -> Operand {
    Operand::Const(ConstValue::U64(n))
}

#[test]
fn select_does_not_read_an_unselected_tail_or_reuse_prior_status() {
    let span = Span::synthetic();
    let mut m = Module::new("partial_select");
    let array = Type::Array(Box::new(Type::U64), 3);
    let view = Type::Ref {
        mutable: false,
        inner: Box::new(array.clone()),
    };
    let select = intrinsic(
        &mut m,
        "select",
        &[view.clone(), Type::U64, Type::U64],
        Type::I32,
        MirIntrinsic::ChanSelectWait,
    );

    let mut f = Function::new("probe", Type::I32, span);
    let ch = f.add_param("closed", Type::U64, false, span);
    let handles = f.add_local("handles", array, false, span);
    let reference = f.add_local("reference", view, false, span);
    let mut b = f.add_block();
    // The third slot deliberately holds a non-handle. Reading to capacity
    // instead of the logical count would report a stale handle.
    f.block_mut(b).push(Statement::Assign {
        place: Place::local(handles),
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Array(Type::U64),
            operands: vec![num(0), read(ch), num(u64::MAX)],
        },
        span,
    });
    f.block_mut(b).push(Statement::Assign {
        place: Place::local(reference),
        rvalue: Rvalue::Borrow {
            mutable: false,
            place: Place::local(handles),
        },
        span,
    });
    let bad = f.add_block();
    f.block_mut(bad).set_term(Terminator::Trap {
        code: TrapCode::Panic,
        span,
    });
    for (i, (count, expected)) in [(1, -1), (2, 1), (0, -1), (2, 1)].into_iter().enumerate() {
        let status = f.add_local(format!("status{i}"), Type::I32, false, span);
        let ok = f.add_local(format!("ok{i}"), Type::Bool, false, span);
        let check = call(
            &mut f,
            b,
            select,
            vec![read(reference), num(count), num(0)],
            Some(status),
        );
        f.block_mut(check).push(Statement::Assign {
            place: Place::local(ok),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::Eq,
                lhs: read(status),
                rhs: Operand::Const(ConstValue::I32(expected)),
            },
            span,
        });
        b = f.add_block();
        f.block_mut(check).set_term(Terminator::Branch {
            cond: read(ok),
            then_block: b,
            else_block: bad,
            span,
        });
    }
    f.block_mut(b).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::I32(0)),
        span,
    });
    let task_fn = m.add_function(f);
    let bounded = intrinsic(
        &mut m,
        "bounded",
        &[Type::U64],
        Type::U64,
        MirIntrinsic::ChanNew { elem_ty: Type::U64 },
    );
    let close = intrinsic(
        &mut m,
        "close",
        &[Type::U64],
        Type::Unit,
        MirIntrinsic::ChanClose,
    );
    let drop_chan = intrinsic(
        &mut m,
        "drop_chan",
        &[Type::U64],
        Type::Unit,
        MirIntrinsic::ChanDrop,
    );
    let scope = intrinsic(&mut m, "scope", &[], Type::U64, MirIntrinsic::TaskScopeNew);
    let spawn = intrinsic(
        &mut m,
        "spawn",
        &[Type::U64, Type::U64],
        Type::U64,
        MirIntrinsic::TaskSpawn {
            task_fn,
            on_cancel: None,
            discard: None,
        },
    );
    let join = intrinsic(
        &mut m,
        "join",
        &[Type::U64],
        Type::I32,
        MirIntrinsic::TaskScopeJoin,
    );
    let mut main = Function::new("main", Type::I32, span);
    let ch = main.add_local("channel", Type::U64, false, span);
    let group = main.add_local("group", Type::U64, false, span);
    let id = main.add_local("id", Type::U64, false, span);
    let status = main.add_local("status", Type::I32, false, span);
    let b = main.add_block();
    let b = call(&mut main, b, bounded, vec![num(2)], Some(ch));
    let b = call(&mut main, b, close, vec![read(ch)], None);
    let b = call(&mut main, b, scope, vec![], Some(group));
    let b = call(&mut main, b, spawn, vec![read(group), read(ch)], Some(id));
    let b = call(&mut main, b, join, vec![read(group)], Some(status));
    let b = call(&mut main, b, drop_chan, vec![read(ch)], None);
    main.block_mut(b).set_term(Terminator::Return {
        value: read(status),
        span,
    });
    let entry = m.add_function(main);
    m.entry_points.push(entry);
    verify_module(&m).expect("valid typed select program");
    let mut jit = LiveSession::new(m, JitOptions::default()).expect("JIT");
    assert_eq!(
        jit.call_by_name("main", vec![]).expect("join"),
        Value::I32(0)
    );
    assert_eq!(jit.coro_spawned_count(), 1);
    assert_eq!(jit.fiber_spawned_count(), 0);
    assert_eq!(jit.coro_live_frame_bytes(), 0);
}
