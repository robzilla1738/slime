//! Exercise the fixed array and inactive handle emitted by lower_select_expr.
use slime_cranelift::{JitOptions, LiveSession};
use slime_mir::{
    verify_module, AggregateKind, BinOp, ConstValue, FuncId, Function, MirIntrinsic, Module,
    Operand, Place, Rvalue, Span, Statement, Terminator, TrapCode, Type,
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

fn assign(f: &mut Function, bb: slime_mir::BlockId, local: slime_mir::LocalId, rvalue: Rvalue) {
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(local),
        rvalue,
        span: sp(),
    });
}

fn ret_val(f: &mut Function, bb: slime_mir::BlockId, value: Operand) {
    f.block_mut(bb)
        .set_term(Terminator::Return { value, span: sp() });
}

fn run_select(timeout: bool) {
    let array = Type::Array(Box::new(Type::U64), 2);
    let borrow = Type::Ref {
        mutable: false,
        inner: Box::new(array.clone()),
    };
    let mut m = Module::new("s04_jit_select_array");
    let chan_new = add_intr(
        &mut m,
        "chan_new",
        vec![("cap", Type::U64)],
        Type::U64,
        MirIntrinsic::ChanNew { elem_ty: Type::U64 },
    );
    let chan_select = add_intr(
        &mut m,
        "chan_select",
        vec![
            ("chans", borrow.clone()),
            ("count", Type::U64),
            ("dl", Type::U64),
        ],
        Type::I32,
        MirIntrinsic::ChanSelectWait,
    );
    let chan_close = add_intr(
        &mut m,
        "chan_close",
        vec![("ch", Type::U64)],
        Type::Unit,
        MirIntrinsic::ChanClose,
    );
    let chan_drop = add_intr(
        &mut m,
        "chan_drop",
        vec![("ch", Type::U64)],
        Type::Unit,
        MirIntrinsic::ChanDrop,
    );
    let scope_new = add_intr(
        &mut m,
        "scope_new",
        vec![],
        Type::U64,
        MirIntrinsic::TaskScopeNew,
    );
    let scope_join = add_intr(
        &mut m,
        "scope_join",
        vec![("s", Type::U64)],
        Type::I32,
        MirIntrinsic::TaskScopeJoin,
    );

    let sel_worker = {
        let mut f = Function::new("sel_worker", Type::I32, sp());
        let ch = f.add_param("ch", Type::U64, true, sp());
        let ch_ref = f.add_local("ch_ref", borrow.clone(), false, sp());
        let rc = f.add_local("rc", Type::I32, false, sp());
        let b0 = f.add_block();
        let b1 = f.add_block();
        let b_ok = f.add_block();
        let b_bad = f.add_block();
        let ok = f.add_local("ok", Type::Bool, false, sp());
        let handles = f.add_local("handles", array, false, sp());
        assign(
            &mut f,
            b0,
            handles,
            Rvalue::Aggregate {
                kind: AggregateKind::Array(Type::U64),
                operands: vec![
                    Operand::Const(ConstValue::U64(0)),
                    Operand::Copy(Place::local(ch)),
                ],
            },
        );
        assign(
            &mut f,
            b0,
            ch_ref,
            Rvalue::Borrow {
                mutable: false,
                place: Place::local(handles),
            },
        );
        call_ret(
            &mut f,
            b0,
            chan_select,
            vec![
                Operand::Move(Place::local(ch_ref)),
                Operand::Const(ConstValue::U64(2)),
                Operand::Const(ConstValue::U64(if timeout {
                    slime_tasks::monotonic_now_ns() + 250_000_000
                } else {
                    u64::MAX
                })),
            ],
            Some(rc),
            b1,
        );
        assign(
            &mut f,
            b1,
            ok,
            Rvalue::BinaryOp {
                op: BinOp::Eq,
                lhs: Operand::Copy(Place::local(rc)),
                rhs: Operand::Const(ConstValue::I32(if timeout { -2 } else { 1 })),
            },
        );
        f.block_mut(b1).set_term(Terminator::Branch {
            cond: Operand::Copy(Place::local(ok)),
            then_block: b_ok,
            else_block: b_bad,
            span: sp(),
        });
        ret_val(&mut f, b_ok, Operand::Const(ConstValue::I32(0)));
        f.block_mut(b_bad).set_term(Terminator::Trap {
            code: TrapCode::Panic,
            span: sp(),
        });
        m.add_function(f)
    };
    let spawn_sel = add_intr(
        &mut m,
        "spawn_sel",
        vec![("s", Type::U64), ("ch", Type::U64)],
        Type::U64,
        MirIntrinsic::TaskSpawn {
            task_fn: sel_worker,
            on_cancel: None,
            discard: None,
        },
    );
    let entry = {
        let mut f = Function::new("main", Type::I32, sp());
        let ch = f.add_local("ch", Type::U64, false, sp());
        let sc = f.add_local("sc", Type::U64, false, sp());
        let tid = f.add_local("tid", Type::U64, false, sp());
        let jrc = f.add_local("jrc", Type::I32, false, sp());
        let b = (0..7).map(|_| f.add_block()).collect::<Vec<_>>();
        call_ret(
            &mut f,
            b[0],
            chan_new,
            vec![Operand::Const(ConstValue::U64(1))],
            Some(ch),
            b[1],
        );
        call_ret(&mut f, b[1], scope_new, vec![], Some(sc), b[2]);
        call_ret(
            &mut f,
            b[2],
            spawn_sel,
            vec![
                Operand::Copy(Place::local(sc)),
                Operand::Copy(Place::local(ch)),
            ],
            Some(tid),
            b[3],
        );
        let (close, join) = if timeout { (4, 3) } else { (3, 4) };
        call_ret(
            &mut f,
            b[close],
            chan_close,
            vec![Operand::Copy(Place::local(ch))],
            None,
            b[close + 1],
        );
        call_ret(
            &mut f,
            b[join],
            scope_join,
            vec![Operand::Copy(Place::local(sc))],
            Some(jrc),
            b[join + 1],
        );
        call_ret(
            &mut f,
            b[5],
            chan_drop,
            vec![Operand::Copy(Place::local(ch))],
            None,
            b[6],
        );
        ret_val(&mut f, b[6], Operand::Copy(Place::local(jrc)));
        m.add_function(f)
    };
    m.entry_points.push(entry);
    verify_module(&m).expect("verify array-backed select");

    let mut session = LiveSession::new(m, JitOptions::default()).expect("session");
    let got = session.call_by_name("main", vec![]).expect("select run");
    assert_eq!(got, Value::I32(0));
    assert_eq!(session.coro_live_frame_bytes(), 0);
    assert_eq!(session.coro_spawned_count(), 1);
    assert_eq!(session.fiber_spawned_count(), 0);
}

#[test]
fn closed_second_arm_preserves_index() {
    run_select(false);
}

#[test]
fn timer_wakes_open_selection() {
    run_select(true);
}
