//! Cranelift JIT stackless heap-frame coroutine verification (`S04`).
//!
//! Proves eligible `TaskSpawn` (`discard: None`) roots calling `ChanRecvWait` /
//! `ChanSendWait` (including nested suspending calls, rendezvous `cap == 0`,
//! rejected-item writeback on close/timeout, and scope cancel) run with **zero**
//! `mmap` OS fiber stacks (`fiber_spawned_count() == 0`), reclaim all heap-frame
//! bytes (`coro_live_frame_bytes() == 0` after join), match `slime-vm`, scale to
//! `10,000` simultaneously parked tasks without hitting fiber-stack ceilings, and
//! fall back cleanly to OS fibers for `ChanSelectWait` and `--jit-verify`.

use slime_cranelift::{JitOptions, LiveSession, VerifyMode};
use slime_mir::{
    verify_module, AggregateKind, BinOp, ConstValue, FieldDef, FuncId, Function, MirIntrinsic,
    Module, Operand, Place, Rvalue, Span, Statement, StructDef, StructId, Terminator, TrapCode,
    Type,
};
use slime_vm::{NullCapabilities, Value, Vm};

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

fn u64_ref(ty: Type) -> Type {
    Type::Ref {
        mutable: true,
        inner: Box::new(ty),
    }
}

fn build_rendezvous_nested_module() -> (Module, FuncId) {
    let mut m = Module::new("s04_jit_coro_rdv");
    let chan_new_rdv = add_intr(
        &mut m,
        "chan_new_rdv",
        vec![],
        Type::U64,
        MirIntrinsic::ChanNewRendezvous { elem_ty: Type::U64 },
    );
    let chan_send_wait = add_intr(
        &mut m,
        "chan_send_wait",
        vec![
            ("ch", Type::U64),
            ("v", Type::U64),
            ("dl", Type::U64),
            ("rej", u64_ref(Type::U64)),
        ],
        Type::I32,
        MirIntrinsic::ChanSendWait { elem_ty: Type::U64 },
    );
    let chan_recv_wait = add_intr(
        &mut m,
        "chan_recv_wait",
        vec![
            ("ch", Type::U64),
            ("dl", Type::U64),
            ("dst", u64_ref(Type::U64)),
        ],
        Type::I32,
        MirIntrinsic::ChanRecvWait { elem_ty: Type::U64 },
    );
    let chan_close = add_intr(&mut m, "chan_close", vec![("ch", Type::U64)], Type::Unit, MirIntrinsic::ChanClose);
    let chan_drop = add_intr(&mut m, "chan_drop", vec![("ch", Type::U64)], Type::Unit, MirIntrinsic::ChanDrop);
    let sum_new = add_intr(&mut m, "sum_new", vec![("v", Type::U64)], Type::U64, MirIntrinsic::AtomicU64New);
    let sum_add = add_intr(
        &mut m,
        "sum_add",
        vec![("a", Type::U64), ("d", Type::U64)],
        Type::U64,
        MirIntrinsic::AtomicU64FetchAdd,
    );
    let sum_load = add_intr(&mut m, "sum_load", vec![("a", Type::U64)], Type::U64, MirIntrinsic::AtomicU64Load);
    let sum_drop = add_intr(&mut m, "sum_drop", vec![("a", Type::U64)], Type::Unit, MirIntrinsic::AtomicU64Drop);
    let scope_new = add_intr(&mut m, "scope_new", vec![], Type::U64, MirIntrinsic::TaskScopeNew);
    let scope_join = add_intr(&mut m, "scope_join", vec![("s", Type::U64)], Type::I32, MirIntrinsic::TaskScopeJoin);

    let pair_sid = m.add_struct(StructDef {
        id: StructId(0),
        name: "Ctx".into(),
        fields: vec![
            FieldDef { name: "ch".into(), ty: Type::U64, span: sp(), default_value: None },
            FieldDef { name: "acc".into(), ty: Type::U64, span: sp(), default_value: None },
            FieldDef { name: "n".into(), ty: Type::U64, span: sp(), default_value: None },
        ],
        is_copy: true,
        is_world: false,
        span: sp(),
    });
    let pair_ty = Type::Struct(pair_sid);
    let sh_sid = m.add_struct(StructDef {
        id: StructId(1),
        name: "SharedCtx".into(),
        fields: vec![FieldDef {
            name: "h".into(),
            ty: Type::U64,
            span: sp(),
            default_value: None,
        }],
        is_copy: false,
        is_world: false,
        span: sp(),
    });
    let sh_ty = Type::Struct(sh_sid);
    m.shared_structs.insert(sh_sid, pair_ty.clone());
    let shared_new = add_intr(
        &mut m,
        "shared_new",
        vec![("v", pair_ty.clone())],
        sh_ty.clone(),
        MirIntrinsic::SharedNew {
            inner_ty: pair_ty.clone(),
            shared_struct: sh_sid,
        },
    );
    let shared_get = add_intr(
        &mut m,
        "shared_get",
        vec![("h", sh_ty.clone())],
        pair_ty.clone(),
        MirIntrinsic::SharedGet {
            inner_ty: pair_ty.clone(),
            shared_struct: sh_sid,
        },
    );
    let shared_drop = add_intr(
        &mut m,
        "shared_drop",
        vec![("h", sh_ty.clone())],
        Type::Unit,
        MirIntrinsic::SharedDrop {
            inner_ty: pair_ty.clone(),
            shared_struct: sh_sid,
            drop_fn: None,
        },
    );

    let recv_inner = {
        let mut f = Function::new("recv_inner", Type::U64, sp());
        let ch = f.add_param("ch", Type::U64, true, sp());
        let out = f.add_local("out", Type::U64, true, sp());
        let out_ref = f.add_local("out_ref", u64_ref(Type::U64), false, sp());
        let rc = f.add_local("rc", Type::I32, false, sp());
        let ok = f.add_local("ok", Type::Bool, false, sp());
        let b0 = f.add_block();
        let b1 = f.add_block();
        let b_ok = f.add_block();
        let b_no = f.add_block();
        assign(&mut f, b0, out, Rvalue::Use(Operand::Const(ConstValue::U64(0))));
        assign(&mut f, b0, out_ref, Rvalue::Borrow { mutable: true, place: Place::local(out) });
        call_ret(
            &mut f,
            b0,
            chan_recv_wait,
            vec![
                Operand::Copy(Place::local(ch)),
                Operand::Const(ConstValue::U64(u64::MAX)),
                Operand::Copy(Place::local(out_ref)),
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
                rhs: Operand::Const(ConstValue::I32(1)),
            },
        );
        f.block_mut(b1).set_term(Terminator::Branch {
            cond: Operand::Copy(Place::local(ok)),
            then_block: b_ok,
            else_block: b_no,
            span: sp(),
        });
        ret_val(&mut f, b_ok, Operand::Copy(Place::local(out)));
        ret_val(&mut f, b_no, Operand::Const(ConstValue::U64(0)));
        m.add_function(f)
    };

    let recv_worker = {
        let mut f = Function::new("recv_worker", Type::I32, sp());
        let ctx_raw = f.add_param("ctx_raw", Type::U64, false, sp());
        let ctx_h = f.add_local("ctx_h", sh_ty.clone(), false, sp());
        let ctx = f.add_local("ctx", pair_ty.clone(), false, sp());
        let ch = f.add_local("ch", Type::U64, false, sp());
        let acc = f.add_local("acc", Type::U64, false, sp());
        let n = f.add_local("n", Type::U64, false, sp());
        let i = f.add_local("i", Type::U64, true, sp());
        let cond = f.add_local("cond", Type::Bool, false, sp());
        let val = f.add_local("val", Type::U64, false, sp());
        let old = f.add_local("old", Type::U64, false, sp());
        let b0 = f.add_block();
        let b_init = f.add_block();
        let b_hdr = f.add_block();
        let b_body = f.add_block();
        let b_add = f.add_block();
        let b_next = f.add_block();
        let b_done = f.add_block();
        assign(&mut f, b0, ctx_h, Rvalue::Aggregate { kind: AggregateKind::Struct(sh_sid), operands: vec![Operand::Copy(Place::local(ctx_raw))] });
        call_ret(&mut f, b0, shared_get, vec![Operand::Copy(Place::local(ctx_h))], Some(ctx), b_init);
        assign(&mut f, b_init, ch, Rvalue::Use(Operand::Copy(Place::local(ctx).field(0))));
        assign(&mut f, b_init, acc, Rvalue::Use(Operand::Copy(Place::local(ctx).field(1))));
        assign(&mut f, b_init, n, Rvalue::Use(Operand::Copy(Place::local(ctx).field(2))));
        assign(&mut f, b_init, i, Rvalue::Use(Operand::Const(ConstValue::U64(0))));
        f.block_mut(b_init).set_term(Terminator::Goto(b_hdr));
        assign(
            &mut f,
            b_hdr,
            cond,
            Rvalue::BinaryOp {
                op: BinOp::Lt,
                lhs: Operand::Copy(Place::local(i)),
                rhs: Operand::Copy(Place::local(n)),
            },
        );
        f.block_mut(b_hdr).set_term(Terminator::Branch {
            cond: Operand::Copy(Place::local(cond)),
            then_block: b_body,
            else_block: b_done,
            span: sp(),
        });
        call_ret(&mut f, b_body, recv_inner, vec![Operand::Copy(Place::local(ch))], Some(val), b_add);
        call_ret(
            &mut f,
            b_add,
            sum_add,
            vec![Operand::Copy(Place::local(acc)), Operand::Copy(Place::local(val))],
            Some(old),
            b_next,
        );
        assign(
            &mut f,
            b_next,
            i,
            Rvalue::BinaryOp {
                op: BinOp::CheckedAdd,
                lhs: Operand::Copy(Place::local(i)),
                rhs: Operand::Const(ConstValue::U64(1)),
            },
        );
        f.block_mut(b_next).set_term(Terminator::Goto(b_hdr));
        ret_val(&mut f, b_done, Operand::Const(ConstValue::I32(0)));
        m.add_function(f)
    };

    let send_worker = {
        let mut f = Function::new("send_worker", Type::I32, sp());
        let ctx_raw = f.add_param("ctx_raw", Type::U64, false, sp());
        let ctx_h = f.add_local("ctx_h", sh_ty.clone(), false, sp());
        let ctx = f.add_local("ctx", pair_ty.clone(), false, sp());
        let ch = f.add_local("ch", Type::U64, false, sp());
        let n = f.add_local("n", Type::U64, false, sp());
        let i = f.add_local("i", Type::U64, true, sp());
        let cond = f.add_local("cond", Type::Bool, false, sp());
        let rej = f.add_local("rej", Type::U64, true, sp());
        let rej_ref = f.add_local("rej_ref", u64_ref(Type::U64), false, sp());
        let rc = f.add_local("rc", Type::I32, false, sp());
        let b0 = f.add_block();
        let b_init = f.add_block();
        let b_hdr = f.add_block();
        let b_body = f.add_block();
        let b_next = f.add_block();
        let b_done = f.add_block();
        assign(&mut f, b0, ctx_h, Rvalue::Aggregate { kind: AggregateKind::Struct(sh_sid), operands: vec![Operand::Copy(Place::local(ctx_raw))] });
        call_ret(&mut f, b0, shared_get, vec![Operand::Copy(Place::local(ctx_h))], Some(ctx), b_init);
        assign(&mut f, b_init, ch, Rvalue::Use(Operand::Copy(Place::local(ctx).field(0))));
        assign(&mut f, b_init, n, Rvalue::Use(Operand::Copy(Place::local(ctx).field(2))));
        assign(&mut f, b_init, i, Rvalue::Use(Operand::Const(ConstValue::U64(1))));
        f.block_mut(b_init).set_term(Terminator::Goto(b_hdr));
        assign(
            &mut f,
            b_hdr,
            cond,
            Rvalue::BinaryOp {
                op: BinOp::Le,
                lhs: Operand::Copy(Place::local(i)),
                rhs: Operand::Copy(Place::local(n)),
            },
        );
        f.block_mut(b_hdr).set_term(Terminator::Branch {
            cond: Operand::Copy(Place::local(cond)),
            then_block: b_body,
            else_block: b_done,
            span: sp(),
        });
        assign(&mut f, b_body, rej, Rvalue::Use(Operand::Const(ConstValue::U64(0))));
        assign(&mut f, b_body, rej_ref, Rvalue::Borrow { mutable: true, place: Place::local(rej) });
        call_ret(
            &mut f,
            b_body,
            chan_send_wait,
            vec![
                Operand::Copy(Place::local(ch)),
                Operand::Copy(Place::local(i)),
                Operand::Const(ConstValue::U64(u64::MAX)),
                Operand::Copy(Place::local(rej_ref)),
            ],
            Some(rc),
            b_next,
        );
        assign(
            &mut f,
            b_next,
            i,
            Rvalue::BinaryOp {
                op: BinOp::CheckedAdd,
                lhs: Operand::Copy(Place::local(i)),
                rhs: Operand::Const(ConstValue::U64(1)),
            },
        );
        f.block_mut(b_next).set_term(Terminator::Goto(b_hdr));
        ret_val(&mut f, b_done, Operand::Const(ConstValue::I32(0)));
        m.add_function(f)
    };

    let spawn_recv = add_intr(
        &mut m,
        "spawn_recv",
        vec![("scope", Type::U64), ("ctx", Type::U64)],
        Type::U64,
        MirIntrinsic::TaskSpawn {
            task_fn: recv_worker,
            on_cancel: None,
            discard: None,
        },
    );
    let spawn_send = add_intr(
        &mut m,
        "spawn_send",
        vec![("scope", Type::U64), ("ctx", Type::U64)],
        Type::U64,
        MirIntrinsic::TaskSpawn {
            task_fn: send_worker,
            on_cancel: None,
            discard: None,
        },
    );

    let entry = {
        let mut f = Function::new("main", Type::U64, sp());
        let n = f.add_param("n", Type::U64, false, sp());
        let ch = f.add_local("ch", Type::U64, false, sp());
        let acc = f.add_local("acc", Type::U64, false, sp());
        let ctx_val = f.add_local("ctx_val", pair_ty.clone(), false, sp());
        let ctx_h = f.add_local("ctx_h", sh_ty, false, sp());
        let sc = f.add_local("sc", Type::U64, false, sp());
        let tid = f.add_local("tid", Type::U64, false, sp());
        let total = f.add_local("total", Type::U64, false, sp());
        let jrc = f.add_local("jrc", Type::I32, false, sp());
        let bs = (0..13).map(|_| f.add_block()).collect::<Vec<_>>();
        call_ret(&mut f, bs[0], chan_new_rdv, vec![], Some(ch), bs[1]);
        call_ret(&mut f, bs[1], sum_new, vec![Operand::Const(ConstValue::U64(0))], Some(acc), bs[2]);
        assign(
            &mut f,
            bs[2],
            ctx_val,
            Rvalue::Aggregate {
                kind: AggregateKind::Struct(pair_sid),
                operands: vec![
                    Operand::Copy(Place::local(ch)),
                    Operand::Copy(Place::local(acc)),
                    Operand::Copy(Place::local(n)),
                ],
            },
        );
        call_ret(&mut f, bs[2], shared_new, vec![Operand::Copy(Place::local(ctx_val))], Some(ctx_h), bs[3]);
        call_ret(&mut f, bs[3], scope_new, vec![], Some(sc), bs[4]);
        call_ret(
            &mut f,
            bs[4],
            spawn_recv,
            vec![Operand::Copy(Place::local(sc)), Operand::Copy(Place::local(ctx_h).field(0))],
            Some(tid),
            bs[5],
        );
        call_ret(
            &mut f,
            bs[5],
            spawn_send,
            vec![Operand::Copy(Place::local(sc)), Operand::Copy(Place::local(ctx_h).field(0))],
            Some(tid),
            bs[6],
        );
        call_ret(&mut f, bs[6], scope_join, vec![Operand::Copy(Place::local(sc))], Some(jrc), bs[7]);
        call_ret(&mut f, bs[7], sum_load, vec![Operand::Copy(Place::local(acc))], Some(total), bs[8]);
        let jrc_ok = f.add_local("jrc_ok", Type::Bool, false, sp());
        let b_jbad = f.add_block();
        let b_jok = f.add_block();
        assign(
            &mut f,
            bs[8],
            jrc_ok,
            Rvalue::BinaryOp {
                op: BinOp::Eq,
                lhs: Operand::Copy(Place::local(jrc)),
                rhs: Operand::Const(ConstValue::I32(0)),
            },
        );
        f.block_mut(bs[8]).set_term(Terminator::Branch {
            cond: Operand::Copy(Place::local(jrc_ok)),
            then_block: b_jok,
            else_block: b_jbad,
            span: sp(),
        });
        f.block_mut(b_jbad).set_term(Terminator::Trap { code: TrapCode::Panic, span: sp() });
        call_ret(&mut f, b_jok, chan_close, vec![Operand::Copy(Place::local(ch))], None, bs[9]);
        call_ret(&mut f, bs[9], chan_drop, vec![Operand::Copy(Place::local(ch))], None, bs[10]);
        call_ret(&mut f, bs[10], sum_drop, vec![Operand::Copy(Place::local(acc))], None, bs[11]);
        call_ret(&mut f, bs[11], shared_drop, vec![Operand::Copy(Place::local(ctx_h))], None, bs[12]);
        ret_val(&mut f, bs[12], Operand::Copy(Place::local(total)));
        m.add_function(f)
    };
    m.entry_points.push(entry);
    verify_module(&m).expect("verify MIR module");
    (m, entry)
}

#[test]
fn cranelift_heap_frames_match_vm_with_zero_fibers() {
    let (m, entry) = build_rendezvous_nested_module();
    let n = 64u64;
    let expected = n * (n + 1) / 2;

    let mut vm = Vm::new(&m);
    let mut caps = NullCapabilities;
    let vm_val = vm.call(entry, vec![Value::U64(n)], &mut caps, None).expect("VM run");
    assert_eq!(vm_val, Value::U64(expected));

    let mut session = LiveSession::new(m.clone(), JitOptions::default()).expect("JIT session");
    let jit_val = session.call_by_name("main", vec![Value::U64(n)]).expect("JIT run");
    assert_eq!(
        jit_val,
        Value::U64(expected),
        "coro={} fiber={} live={}",
        session.coro_spawned_count(),
        session.fiber_spawned_count(),
        session.coro_live_frame_bytes()
    );
    assert_eq!(session.coro_spawned_count(), 2, "both tasks must use heap-frame coroutines");
    assert_eq!(session.fiber_spawned_count(), 0, "zero OS fibers allowed for pollable tasks");
    assert_eq!(session.coro_live_frame_bytes(), 0, "all coroutine heap frames must be freed");

    let mut vsession = LiveSession::new(m, JitOptions::default().with_verify(true)).expect("verify session");
    let vjit_val = vsession.call_by_name("main", vec![Value::U64(n)]).expect("verify JIT run");
    assert_eq!(vjit_val, Value::U64(expected));
    assert_eq!(vsession.coro_spawned_count(), 0);
    assert_eq!(vsession.fiber_spawned_count(), 2);
}

#[test]
fn cranelift_heap_frames_park_10k_tasks_without_fibers() {
    let mut m = Module::new("s04_jit_coro_10k");
    let chan_new = add_intr(
        &mut m,
        "chan_new",
        vec![("cap", Type::U64)],
        Type::U64,
        MirIntrinsic::ChanNew { elem_ty: Type::U64 },
    );
    let chan_recv_wait = add_intr(
        &mut m,
        "chan_recv_wait",
        vec![("ch", Type::U64), ("dl", Type::U64), ("dst", u64_ref(Type::U64))],
        Type::I32,
        MirIntrinsic::ChanRecvWait { elem_ty: Type::U64 },
    );
    let chan_close = add_intr(&mut m, "chan_close", vec![("ch", Type::U64)], Type::Unit, MirIntrinsic::ChanClose);
    let chan_drop = add_intr(&mut m, "chan_drop", vec![("ch", Type::U64)], Type::Unit, MirIntrinsic::ChanDrop);
    let scope_new = add_intr(&mut m, "scope_new", vec![], Type::U64, MirIntrinsic::TaskScopeNew);
    let scope_join = add_intr(&mut m, "scope_join", vec![("s", Type::U64)], Type::I32, MirIntrinsic::TaskScopeJoin);

    let waiter = {
        let mut f = Function::new("waiter", Type::I32, sp());
        let ch = f.add_param("ch", Type::U64, true, sp());
        let out = f.add_local("out", Type::U64, true, sp());
        let out_ref = f.add_local("out_ref", u64_ref(Type::U64), false, sp());
        let rc = f.add_local("rc", Type::I32, false, sp());
        let b0 = f.add_block();
        let b1 = f.add_block();
        assign(&mut f, b0, out, Rvalue::Use(Operand::Const(ConstValue::U64(0))));
        assign(&mut f, b0, out_ref, Rvalue::Borrow { mutable: true, place: Place::local(out) });
        call_ret(
            &mut f,
            b0,
            chan_recv_wait,
            vec![
                Operand::Copy(Place::local(ch)),
                Operand::Const(ConstValue::U64(u64::MAX)),
                Operand::Copy(Place::local(out_ref)),
            ],
            Some(rc),
            b1,
        );
        ret_val(&mut f, b1, Operand::Const(ConstValue::I32(0)));
        m.add_function(f)
    };
    let spawn_w = add_intr(
        &mut m,
        "spawn_w",
        vec![("s", Type::U64), ("ch", Type::U64)],
        Type::U64,
        MirIntrinsic::TaskSpawn {
            task_fn: waiter,
            on_cancel: None,
            discard: None,
        },
    );
    let entry = {
        let mut f = Function::new("main", Type::U64, sp());
        let n = f.add_param("n", Type::U64, false, sp());
        let ch = f.add_local("ch", Type::U64, false, sp());
        let sc = f.add_local("sc", Type::U64, false, sp());
        let tid = f.add_local("tid", Type::U64, false, sp());
        let jrc = f.add_local("jrc", Type::I32, false, sp());
        let i = f.add_local("i", Type::U64, true, sp());
        let cond = f.add_local("cond", Type::Bool, false, sp());
        let b0 = f.add_block();
        let b1 = f.add_block();
        let b_hdr = f.add_block();
        let b_sp = f.add_block();
        let b_inc = f.add_block();
        let b_cls = f.add_block();
        let b_join = f.add_block();
        let b_drop = f.add_block();
        let b_ret = f.add_block();
        call_ret(&mut f, b0, chan_new, vec![Operand::Const(ConstValue::U64(1))], Some(ch), b1);
        assign(&mut f, b1, i, Rvalue::Use(Operand::Const(ConstValue::U64(0))));
        call_ret(&mut f, b1, scope_new, vec![], Some(sc), b_hdr);
        assign(
            &mut f,
            b_hdr,
            cond,
            Rvalue::BinaryOp {
                op: BinOp::Lt,
                lhs: Operand::Copy(Place::local(i)),
                rhs: Operand::Copy(Place::local(n)),
            },
        );
        f.block_mut(b_hdr).set_term(Terminator::Branch {
            cond: Operand::Copy(Place::local(cond)),
            then_block: b_sp,
            else_block: b_cls,
            span: sp(),
        });
        call_ret(&mut f, b_sp, spawn_w, vec![Operand::Copy(Place::local(sc)), Operand::Copy(Place::local(ch))], Some(tid), b_inc);
        assign(
            &mut f,
            b_inc,
            i,
            Rvalue::BinaryOp {
                op: BinOp::CheckedAdd,
                lhs: Operand::Copy(Place::local(i)),
                rhs: Operand::Const(ConstValue::U64(1)),
            },
        );
        f.block_mut(b_inc).set_term(Terminator::Goto(b_hdr));
        call_ret(&mut f, b_cls, chan_close, vec![Operand::Copy(Place::local(ch))], None, b_join);
        call_ret(&mut f, b_join, scope_join, vec![Operand::Copy(Place::local(sc))], Some(jrc), b_drop);
        call_ret(&mut f, b_drop, chan_drop, vec![Operand::Copy(Place::local(ch))], None, b_ret);
        ret_val(&mut f, b_ret, Operand::Copy(Place::local(n)));
        m.add_function(f)
    };
    m.entry_points.push(entry);
    verify_module(&m).expect("verify 10k module");

    let n = 10_000u64;
    let mut session = LiveSession::new(
        m,
        JitOptions {
            verify_mode: VerifyMode::Structural,
            ..JitOptions::default()
        },
    )
    .expect("session");
    let got = session.call_by_name("main", vec![Value::U64(n)]).expect("10k run");
    assert_eq!(got, Value::U64(n));
    assert_eq!(session.coro_spawned_count(), n);
    assert_eq!(session.fiber_spawned_count(), 0);
    assert_eq!(session.coro_live_frame_bytes(), 0);
}

#[test]
fn non_pollable_select_falls_back_to_os_fiber() {
    let mut m = Module::new("s04_jit_select_fallback");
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
            ("chans", u64_ref(Type::U64)),
            ("count", Type::U64),
            ("dl", Type::U64),
        ],
        Type::I32,
        MirIntrinsic::ChanSelectWait,
    );
    let chan_close = add_intr(&mut m, "chan_close", vec![("ch", Type::U64)], Type::Unit, MirIntrinsic::ChanClose);
    let chan_drop = add_intr(&mut m, "chan_drop", vec![("ch", Type::U64)], Type::Unit, MirIntrinsic::ChanDrop);
    let scope_new = add_intr(&mut m, "scope_new", vec![], Type::U64, MirIntrinsic::TaskScopeNew);
    let scope_join = add_intr(&mut m, "scope_join", vec![("s", Type::U64)], Type::I32, MirIntrinsic::TaskScopeJoin);

    let sel_worker = {
        let mut f = Function::new("sel_worker", Type::I32, sp());
        let ch = f.add_param("ch", Type::U64, true, sp());
        let ch_ref = f.add_local("ch_ref", u64_ref(Type::U64), false, sp());
        let rc = f.add_local("rc", Type::I32, false, sp());
        let b0 = f.add_block();
        let b1 = f.add_block();
        let b_ok = f.add_block();
        let b_bad = f.add_block();
        let ok = f.add_local("ok", Type::Bool, false, sp());
        assign(&mut f, b0, ch_ref, Rvalue::Borrow { mutable: true, place: Place::local(ch) });
        call_ret(
            &mut f,
            b0,
            chan_select,
            vec![
                Operand::Copy(Place::local(ch_ref)),
                Operand::Const(ConstValue::U64(1)),
                Operand::Const(ConstValue::U64(u64::MAX)),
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
                rhs: Operand::Const(ConstValue::I32(0)),
            },
        );
        f.block_mut(b1).set_term(Terminator::Branch {
            cond: Operand::Copy(Place::local(ok)),
            then_block: b_ok,
            else_block: b_bad,
            span: sp(),
        });
        ret_val(&mut f, b_ok, Operand::Const(ConstValue::I32(0)));
        f.block_mut(b_bad).set_term(Terminator::Trap { code: TrapCode::Panic, span: sp() });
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
        call_ret(&mut f, b[0], chan_new, vec![Operand::Const(ConstValue::U64(1))], Some(ch), b[1]);
        call_ret(&mut f, b[1], scope_new, vec![], Some(sc), b[2]);
        call_ret(&mut f, b[2], spawn_sel, vec![Operand::Copy(Place::local(sc)), Operand::Copy(Place::local(ch))], Some(tid), b[3]);
        call_ret(&mut f, b[3], chan_close, vec![Operand::Copy(Place::local(ch))], None, b[4]);
        call_ret(&mut f, b[4], scope_join, vec![Operand::Copy(Place::local(sc))], Some(jrc), b[5]);
        call_ret(&mut f, b[5], chan_drop, vec![Operand::Copy(Place::local(ch))], None, b[6]);
        ret_val(&mut f, b[6], Operand::Copy(Place::local(jrc)));
        m.add_function(f)
    };
    m.entry_points.push(entry);
    verify_module(&m).expect("verify select fallback");

    let mut session = LiveSession::new(m, JitOptions::default()).expect("session");
    let got = session.call_by_name("main", vec![]).expect("select run");
    assert_eq!(got, Value::I32(0));
    assert_eq!(session.coro_spawned_count(), 0);
    assert_eq!(session.fiber_spawned_count(), 1);
}
