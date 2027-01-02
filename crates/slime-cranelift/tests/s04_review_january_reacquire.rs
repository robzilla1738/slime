//! A second acquire by the same task must start a new ticket. The parent
//! subsequently takes the lock again, exposing a stranded owner or waiter.
use slime_cranelift::{JitOptions, LiveSession};
use slime_mir::{
    verify_module, ConstValue, FuncId, Function, LocalId, MirIntrinsic, Module, Operand, Place,
    Span, Terminator, Type,
};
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
fn multiple_tickets_in_each_task_and_parent_reacquire() {
    let span = Span::synthetic();
    let mut m = Module::new("review_reacquire");
    let new = intrinsic(
        &mut m,
        "new",
        1,
        Type::U64,
        MirIntrinsic::LockNew { elem_ty: Type::U64 },
    );
    let take = intrinsic(&mut m, "take", 1, Type::Unit, MirIntrinsic::LockAcquire);
    let release = intrinsic(&mut m, "release", 1, Type::Unit, MirIntrinsic::LockRelease);
    let drop_lock = intrinsic(&mut m, "drop_lock", 1, Type::Unit, MirIntrinsic::LockDrop { elem_ty: Type::U64, drop_fn: None });
    let scope = intrinsic(&mut m, "scope", 0, Type::U64, MirIntrinsic::TaskScopeNew);
    let join = intrinsic(&mut m, "join", 1, Type::I32, MirIntrinsic::TaskScopeJoin);
    let copy = |id| Operand::Copy(Place::local(id));
    let mut worker = Function::new("twice", Type::I32, span);
    let handle = worker.add_param("handle", Type::U64, false, span);
    let ops = [take, release, take, release]
        .into_iter()
        .map(|op| (op, vec![copy(handle)], None))
        .collect();
    let task_fn = finish(&mut m, worker, ops, Operand::Const(ConstValue::I32(0)));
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
    let mut main = Function::new("main", Type::I32, span);
    let lock = main.add_local("lock", Type::U64, false, span);
    let s = main.add_local("s", Type::U64, false, span);
    let result = main.add_local("result", Type::I32, false, span);
    let mut calls = vec![
        (new, vec![Operand::Const(ConstValue::U64(37))], Some(lock)),
        (scope, vec![], Some(s)),
    ];
    for n in 0..3 {
        let id = main.add_local(format!("id{n}"), Type::U64, false, span);
        calls.push((spawn, vec![copy(s), copy(lock)], Some(id)));
    }
    calls.push((join, vec![copy(s)], Some(result)));
    calls.extend(
        [take, release, drop_lock]
            .into_iter()
            .map(|op| (op, vec![copy(lock)], None)),
    );
    let entry = finish(&mut m, main, calls, copy(result));
    m.entry_points.push(entry);
    verify_module(&m).expect("valid direct-lock MIR");
    let mut session = LiveSession::new(m, JitOptions::default()).expect("compile direct locks");
    assert_eq!(
        session
            .call_by_name("main", vec![])
            .expect("run repeated ticket handoffs"),
        Value::I32(0)
    );
    assert_eq!(session.coro_spawned_count(), 3);
    assert_eq!(session.fiber_spawned_count(), 0);
    assert_eq!(session.coro_live_frame_bytes(), 0);
}
