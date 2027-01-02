//! Two outer jobs each open one-slot subtrees twice. All eight leaf
//! writes must be visible after every intermediate parent resumes.
use slime_cranelift::{JitOptions, LiveSession};
use slime_mir::{
    verify_module, ConstValue, FuncId, Function, LocalId, MirIntrinsic, Module, Operand, Place,
    Span, Terminator, Type,
};
use slime_mir::{BinOp, Rvalue, Statement};
use slime_vm::Value;

fn intrinsic(m: &mut Module, name: &str, inputs: usize, ty: Type, op: MirIntrinsic) -> FuncId {
    let span = Span::synthetic();
    let mut f = Function::new(name, ty, span);
    for arg in 0..inputs {
        f.add_param(format!("arg{arg}"), Type::U64, false, span);
    }
    f.intrinsic = Some(op);
    m.add_function(f)
}

fn finish(
    m: &mut Module,
    mut f: Function,
    calls: Vec<(FuncId, Vec<Operand>, Option<LocalId>)>,
    result: Operand,
) -> FuncId {
    let span = Span::synthetic();
    let mut bb = f.add_block();
    for (op, args, dst) in calls {
        let next = f.add_block();
        f.block_mut(bb).set_term(Terminator::Call {
            callee: Operand::FuncRef(op),
            args,
            dst: dst.map(Place::local),
            next,
            span,
        });
        bb = next;
    }
    f.block_mut(bb).set_term(Terminator::Return {
        value: result,
        span,
    });
    m.add_function(f)
}

#[test]
fn two_level_ticket_tree() {
    let span = Span::synthetic();
    let mut m = Module::new("review_chain");
    let new = intrinsic(
        &mut m,
        "new",
        1,
        Type::U64,
        MirIntrinsic::LockNew { elem_ty: Type::U64 },
    );
    let scope = intrinsic(&mut m, "scope", 0, Type::U64, MirIntrinsic::TaskScopeNew);
    let join = intrinsic(&mut m, "join", 1, Type::I32, MirIntrinsic::TaskScopeJoin);
    let dispose = intrinsic(&mut m, "dispose", 1, Type::Unit, MirIntrinsic::LockDrop { elem_ty: Type::U64, drop_fn: None });
    let mut leaf = Function::new("add", Type::U64, span);
    let handle = leaf.add_param(
        "guard",
        Type::Ref {
            mutable: true,
            inner: Box::new(Type::U64),
        },
        true,
        span,
    );
    let extra = leaf.add_param("extra", Type::U64, false, span);
    let sum = leaf.add_local("sum", Type::U64, false, span);
    let bb = leaf.add_block();
    let copy = Operand::copy_local;
    leaf.block_mut(bb).push(Statement::Assign {
        place: Place::local(sum),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::WrapAdd,
            lhs: Operand::Copy(Place::local(handle).deref()),
            rhs: copy(extra),
        },
        span,
    });
    leaf.block_mut(bb).push(Statement::Assign {
        place: Place::local(handle).deref(),
        rvalue: Rvalue::Use(copy(sum)),
        span,
    });
    leaf.block_mut(bb).set_term(Terminator::Return {
        value: copy(sum),
        span,
    });
    let callback = m.add_function(leaf);
    let add = intrinsic(
        &mut m,
        "with",
        2,
        Type::U64,
        MirIntrinsic::LockWith {
            elem_ty: Type::U64,
            callback,
        },
    );
    let mut job = Function::new("worker", Type::I32, span);
    let lock = job.add_param("lock", Type::U64, false, span);
    let first = job.add_local("first", Type::U64, false, span);
    let num = |x| Operand::Const(ConstValue::U64(x));
    let mut task_fn = finish(
        &mut m,
        job,
        vec![(add, vec![copy(lock), num(7)], Some(first))],
        Operand::Const(ConstValue::I32(0)),
    );
    let mut limit = Function::new("limit", Type::Unit, span);
    limit.add_param("handle", Type::U64, false, span);
    limit.add_param("bound", Type::U64, false, span);
    limit.add_param("running", Type::Bool, false, span);
    limit.intrinsic = Some(MirIntrinsic::TaskScopeSetLimit);
    let set_limit = m.add_function(limit);
    for name in ["branch", "trunk"] {
        let launch = intrinsic(
            &mut m,
            &format!("start_{name}"),
            2,
            Type::U64,
            MirIntrinsic::TaskSpawn {
                task_fn,
                on_cancel: None,
                discard: None,
            },
        );
        let mut f = Function::new(name, Type::I32, span);
        let guard = f.add_param("guard", Type::U64, false, span);
        let child = f.add_local("child", Type::U64, false, span);
        let left = f.add_local("left", Type::U64, false, span);
        let right = f.add_local("right", Type::U64, false, span);
        let result = f.add_local("result", Type::I32, false, span);
        task_fn = finish(
            &mut m,
            f,
            vec![
                (scope, vec![], Some(child)),
                (
                    set_limit,
                    vec![copy(child), num(1), Operand::Const(ConstValue::Bool(false))],
                    None,
                ),
                (launch, vec![copy(child), copy(guard)], Some(left)),
                (launch, vec![copy(child), copy(guard)], Some(right)),
                (join, vec![copy(child)], Some(result)),
            ],
            copy(result),
        );
    }
    let spawn = intrinsic(
        &mut m,
        "spawn",
        2,
        Type::U64,
        MirIntrinsic::TaskSpawn {
            task_fn,
            on_cancel: None,
            discard: None,
        },
    );
    let mut main = Function::new("main", Type::U64, span);
    let owner = main.add_local("owner", Type::U64, false, span);
    let s = main.add_local("s", Type::U64, false, span);
    let id = main.add_local("id", Type::U64, false, span);
    let other = main.add_local("other", Type::U64, false, span);
    let joined = main.add_local("joined", Type::I32, false, span);
    let value = main.add_local("value", Type::U64, false, span);
    let entry = finish(
        &mut m,
        main,
        vec![
            (new, vec![num(37)], Some(owner)),
            (scope, vec![], Some(s)),
            (spawn, vec![copy(s), copy(owner)], Some(id)),
            (spawn, vec![copy(s), copy(owner)], Some(other)),
            (join, vec![copy(s)], Some(joined)),
            (add, vec![copy(owner), num(0)], Some(value)),
            (dispose, vec![copy(owner)], None),
        ],
        copy(value),
    );
    m.entry_points.push(entry);
    verify_module(&m).expect("valid nested scopes");
    let mut session =
        LiveSession::new(m, JitOptions::default()).expect("compile two-level scope tree");
    assert_eq!(
        session
            .call_by_name("main", vec![])
            .expect("run two-level scope tree"),
        Value::U64(93)
    );
    assert_eq!(session.coro_spawned_count(), 14);
    assert_eq!(session.fiber_spawned_count(), 0);
    assert_eq!(session.coro_live_frame_bytes(), 0);
    assert_eq!(session.alloc_count(), session.free_count());
}
