//! Blind adversarial review tests for S04 Cranelift JIT stackless heap-frame coroutines.
//!
//! Written independently before reading `crates/slime-cranelift/tests/s04_jit_heap_frames.rs`.

use slime_cranelift::{monotonic_now_ns, JitOptions, LiveSession, VerifyMode};
use slime_mir::{
    verify_module, AggregateKind, BinOp, ConstValue, FieldDef, Function, MirIntrinsic,
    Module, Operand, Place, Rvalue, Span, Statement, StructDef, StructId, Terminator, TrapCode,
    Type,
};
use slime_vm::Value;

fn sp() -> Span {
    Span::new(0, 0, 1)
}

fn add_intr(
    m: &mut Module,
    name: &str,
    params: Vec<(&str, Type)>,
    ret: Type,
    intr: MirIntrinsic,
) -> slime_mir::FuncId {
    let mut f = Function::new(name, ret, sp());
    for (pn, pt) in params {
        f.add_param(pn, pt, false, sp());
    }
    f.intrinsic = Some(intr);
    m.add_function(f)
}

fn add_triple(m: &mut Module) -> StructId {
    m.add_struct(StructDef {
        id: StructId(0),
        name: "Triple".into(),
        fields: ["a", "b", "c"]
            .into_iter()
            .map(|n| FieldDef {
                name: n.into(),
                ty: Type::U64,
                span: sp(),
                default_value: None,
            })
            .collect(),
        is_copy: true,
        is_world: false,
        span: sp(),
    })
}

fn pack4(
    f: &mut Function,
    dst: slime_mir::LocalId,
    a: slime_mir::LocalId,
    b: slime_mir::LocalId,
    c: slime_mir::LocalId,
    d: slime_mir::LocalId,
) {
    let sh1 = f.add_local("sh1", Type::U64, false, sp());
    let sh2 = f.add_local("sh2", Type::U64, false, sp());
    let sh3 = f.add_local("sh3", Type::U64, false, sp());
    let t1 = f.add_local("t1", Type::U64, false, sp());
    let t2 = f.add_local("t2", Type::U64, false, sp());
    let bb = f.blocks.len() - 1;
    let blk = f.block_mut(slime_mir::BlockId(bb as u32));
    blk.push(Statement::Assign {
        place: Place::local(sh1),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::Shl,
            lhs: Operand::copy_local(b),
            rhs: Operand::Const(ConstValue::U32(16)),
        },
        span: sp(),
    });
    blk.push(Statement::Assign {
        place: Place::local(sh2),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::Shl,
            lhs: Operand::copy_local(c),
            rhs: Operand::Const(ConstValue::U32(32)),
        },
        span: sp(),
    });
    blk.push(Statement::Assign {
        place: Place::local(sh3),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::Shl,
            lhs: Operand::copy_local(d),
            rhs: Operand::Const(ConstValue::U32(48)),
        },
        span: sp(),
    });
    blk.push(Statement::Assign {
        place: Place::local(t1),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::BitOr,
            lhs: Operand::copy_local(a),
            rhs: Operand::copy_local(sh1),
        },
        span: sp(),
    });
    blk.push(Statement::Assign {
        place: Place::local(t2),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::BitOr,
            lhs: Operand::copy_local(t1),
            rhs: Operand::copy_local(sh2),
        },
        span: sp(),
    });
    blk.push(Statement::Assign {
        place: Place::local(dst),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::BitOr,
            lhs: Operand::copy_local(t2),
            rhs: Operand::copy_local(sh3),
        },
        span: sp(),
    });
}

fn unpack_slot(
    f: &mut Function,
    blk_id: slime_mir::BlockId,
    packed: slime_mir::LocalId,
    shift: u32,
    dst: slime_mir::LocalId,
) {
    let shifted = f.add_local("unp_s", Type::U64, false, sp());
    let blk = f.block_mut(blk_id);
    blk.push(Statement::Assign {
        place: Place::local(shifted),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::Shr,
            lhs: Operand::copy_local(packed),
            rhs: Operand::Const(ConstValue::U32(shift)),
        },
        span: sp(),
    });
    blk.push(Statement::Assign {
        place: Place::local(dst),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::BitAnd,
            lhs: Operand::copy_local(shifted),
            rhs: Operand::Const(ConstValue::U64(0xFFFF)),
        },
        span: sp(),
    });
}

fn assert_eq_u64(
    f: &mut Function,
    blk_id: slime_mir::BlockId,
    lhs: Operand,
    rhs: Operand,
) {
    let ok = f.add_local("eq_u64", Type::Bool, false, sp());
    let blk = f.block_mut(blk_id);
    blk.push(Statement::Assign {
        place: Place::local(ok),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::Eq,
            lhs,
            rhs,
        },
        span: sp(),
    });
    blk.push(Statement::Assert {
        cond: Operand::copy_local(ok),
        code: TrapCode::AssertFailed,
        span: sp(),
    });
}

fn assert_eq_i32(
    f: &mut Function,
    blk_id: slime_mir::BlockId,
    lhs: Operand,
    rhs: Operand,
) {
    let ok = f.add_local("eq_i32", Type::Bool, false, sp());
    let blk = f.block_mut(blk_id);
    blk.push(Statement::Assign {
        place: Place::local(ok),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::Eq,
            lhs,
            rhs,
        },
        span: sp(),
    });
    blk.push(Statement::Assert {
        cond: Operand::copy_local(ok),
        code: TrapCode::AssertFailed,
        span: sp(),
    });
}

#[test]
fn nested_chain_triple_recv_send_backpressure_and_sequential_reuse() {
    let mut m = Module::new("s04_adv_nested_chain");
    let triple_sid = add_triple(&mut m);
    let triple_ty = Type::Struct(triple_sid);
    let ref_mut_triple = Type::Ref {
        mutable: true,
        inner: Box::new(triple_ty.clone()),
    };

    let ch_new = add_intr(&mut m, "ch_new", vec![("cap", Type::U64)], Type::U64, MirIntrinsic::ChanNew { elem_ty: triple_ty.clone() });
    let ch_send = add_intr(&mut m, "ch_send", vec![("h", Type::U64), ("v", triple_ty.clone())], Type::Bool, MirIntrinsic::ChanSend { elem_ty: triple_ty.clone() });
    let ch_send_wait = add_intr(
        &mut m,
        "ch_send_wait",
        vec![("h", Type::U64), ("v", triple_ty.clone()), ("dl", Type::U64), ("rej", ref_mut_triple.clone())],
        Type::I32,
        MirIntrinsic::ChanSendWait { elem_ty: triple_ty.clone() },
    );
    let ch_recv_wait = add_intr(
        &mut m,
        "ch_recv_wait",
        vec![("h", Type::U64), ("dl", Type::U64), ("out", ref_mut_triple.clone())],
        Type::I32,
        MirIntrinsic::ChanRecvWait { elem_ty: triple_ty.clone() },
    );
    let ch_drop = add_intr(&mut m, "ch_drop", vec![("h", Type::U64)], Type::Unit, MirIntrinsic::ChanDrop);
    let au_new = add_intr(&mut m, "au_new", vec![("init", Type::U64)], Type::U64, MirIntrinsic::AtomicU64New);
    let au_add = add_intr(&mut m, "au_add", vec![("h", Type::U64), ("d", Type::U64)], Type::U64, MirIntrinsic::AtomicU64FetchAdd);
    let au_load = add_intr(&mut m, "au_load", vec![("h", Type::U64)], Type::U64, MirIntrinsic::AtomicU64Load);
    let au_drop = add_intr(&mut m, "au_drop", vec![("h", Type::U64)], Type::Unit, MirIntrinsic::AtomicU64Drop);
    let sc_new = add_intr(&mut m, "sc_new", vec![], Type::U64, MirIntrinsic::TaskScopeNew);
    let sc_join = add_intr(&mut m, "sc_join", vec![("s", Type::U64)], Type::I32, MirIntrinsic::TaskScopeJoin);

    // leaf_c(ch_req, ch_resp, acc_ref: &mut Triple, t_in: Triple) -> Triple
    // Suspends on BOTH ChanRecvWait (empty req) and ChanSendWait (bounded cap=1 resp).
    let leaf_c = {
        let mut f = Function::new("leaf_c", triple_ty.clone(), sp());
        let ch_req = f.add_param("ch_req", Type::U64, false, sp());
        let ch_resp = f.add_param("ch_resp", Type::U64, false, sp());
        let acc_ref = f.add_param("acc_ref", ref_mut_triple.clone(), true, sp());
        let t_in = f.add_param("t_in", triple_ty.clone(), false, sp());
        let rx = f.add_local("rx", triple_ty.clone(), true, sp());
        let rej = f.add_local("rej", triple_ty.clone(), true, sp());
        let r_rx = f.add_local("r_rx", ref_mut_triple.clone(), false, sp());
        let r_rej = f.add_local("r_rej", ref_mut_triple.clone(), false, sp());
        let rc = f.add_local("rc", Type::I32, false, sp());
        let s_a = f.add_local("s_a", Type::U64, false, sp());
        let s_b = f.add_local("s_b", Type::U64, false, sp());
        let s_c = f.add_local("s_c", Type::U64, false, sp());
        let out_msg = f.add_local("out_msg", triple_ty.clone(), false, sp());
        let ret_t = f.add_local("ret_t", triple_ty.clone(), false, sp());
        let b0 = f.add_block();
        let b1 = f.add_block();
        let b2 = f.add_block();

        let z = f.add_local("z", triple_ty.clone(), false, sp());
        f.block_mut(b0).push(Statement::Assign {
            place: Place::local(z),
            rvalue: Rvalue::Aggregate {
                kind: AggregateKind::Struct(triple_sid),
                operands: vec![Operand::Const(ConstValue::U64(0)); 3],
            },
            span: sp(),
        });
        f.block_mut(b0).push(Statement::Assign { place: Place::local(rx), rvalue: Rvalue::Use(Operand::copy_local(z)), span: sp() });
        f.block_mut(b0).push(Statement::Assign { place: Place::local(rej), rvalue: Rvalue::Use(Operand::copy_local(z)), span: sp() });
        f.block_mut(b0).push(Statement::Assign { place: Place::local(r_rx), rvalue: Rvalue::Borrow { mutable: true, place: Place::local(rx) }, span: sp() });
        f.block_mut(b0).set_term(Terminator::Call {
            callee: Operand::FuncRef(ch_recv_wait),
            args: vec![Operand::copy_local(ch_req), Operand::Const(ConstValue::U64(u64::MAX)), Operand::copy_local(r_rx)],
            dst: Some(Place::local(rc)),
            next: b1,
            span: sp(),
        });

        assert_eq_i32(&mut f, b1, Operand::copy_local(rc), Operand::Const(ConstValue::I32(1)));
        f.block_mut(b1).push(Statement::Assign {
            place: Place::local(s_a),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::WrapAdd,
                lhs: Operand::Copy(Place::local(rx).field(0)),
                rhs: Operand::Copy(Place::local(t_in).field(0)),
            },
            span: sp(),
        });
        f.block_mut(b1).push(Statement::Assign {
            place: Place::local(s_b),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::WrapAdd,
                lhs: Operand::Copy(Place::local(rx).field(1)),
                rhs: Operand::Copy(Place::local(t_in).field(1)),
            },
            span: sp(),
        });
        f.block_mut(b1).push(Statement::Assign {
            place: Place::local(s_c),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::WrapAdd,
                lhs: Operand::Copy(Place::local(rx).field(2)),
                rhs: Operand::Copy(Place::local(t_in).field(2)),
            },
            span: sp(),
        });
        f.block_mut(b1).push(Statement::Assign {
            place: Place::local(out_msg),
            rvalue: Rvalue::Aggregate {
                kind: AggregateKind::Struct(triple_sid),
                operands: vec![Operand::copy_local(s_a), Operand::copy_local(s_b), Operand::copy_local(s_c)],
            },
            span: sp(),
        });
        f.block_mut(b1).push(Statement::Assign { place: Place::local(r_rej), rvalue: Rvalue::Borrow { mutable: true, place: Place::local(rej) }, span: sp() });
        f.block_mut(b1).set_term(Terminator::Call {
            callee: Operand::FuncRef(ch_send_wait),
            args: vec![
                Operand::copy_local(ch_resp),
                Operand::copy_local(out_msg),
                Operand::Const(ConstValue::U64(u64::MAX)),
                Operand::copy_local(r_rej),
            ],
            dst: Some(Place::local(rc)),
            next: b2,
            span: sp(),
        });

        assert_eq_i32(&mut f, b2, Operand::copy_local(rc), Operand::Const(ConstValue::I32(1)));
        // Mutate caller's &mut Triple AFTER resuming from BOTH suspend points.
        let prev_a = f.add_local("prev_a", Type::U64, false, sp());
        let new_a = f.add_local("new_a", Type::U64, false, sp());
        f.block_mut(b2).push(Statement::Assign { place: Place::local(prev_a), rvalue: Rvalue::Use(Operand::Copy(Place::local(acc_ref).deref().field(0))), span: sp() });
        f.block_mut(b2).push(Statement::Assign { place: Place::local(new_a), rvalue: Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(prev_a), rhs: Operand::Copy(Place::local(rx).field(0)) }, span: sp() });
        f.block_mut(b2).push(Statement::Assign { place: Place::local(acc_ref).deref().field(0), rvalue: Rvalue::Use(Operand::copy_local(new_a)), span: sp() });
        f.block_mut(b2).push(Statement::Assign {
            place: Place::local(ret_t),
            rvalue: Rvalue::Aggregate {
                kind: AggregateKind::Struct(triple_sid),
                operands: vec![
                    Operand::Copy(Place::local(rx).field(0)),
                    Operand::Copy(Place::local(rx).field(1)),
                    Operand::Copy(Place::local(t_in).field(2)),
                ],
            },
            span: sp(),
        });
        f.block_mut(b2).set_term(Terminator::Return { value: Operand::move_local(ret_t), span: sp() });
        m.add_function(f)
    };

    // mid_b(packed, t_in: Triple) -> Triple
    // Calls leaf_c TWICE sequentially while holding live Triple + &mut acc across suspensions.
    let mid_b = {
        let mut f = Function::new("mid_b", triple_ty.clone(), sp());
        let packed = f.add_param("packed", Type::U64, false, sp());
        let t_in = f.add_param("t_in", triple_ty.clone(), false, sp());
        let ch_req = f.add_local("ch_req", Type::U64, false, sp());
        let ch_resp = f.add_local("ch_resp", Type::U64, false, sp());
        let acc = f.add_local("acc", triple_ty.clone(), true, sp());
        let r_acc = f.add_local("r_acc", ref_mut_triple.clone(), false, sp());
        let res1 = f.add_local("res1", triple_ty.clone(), false, sp());
        let res2 = f.add_local("res2", triple_ty.clone(), false, sp());
        let out = f.add_local("out", triple_ty.clone(), false, sp());
        let b0 = f.add_block();
        let b1 = f.add_block();
        let b2 = f.add_block();

        unpack_slot(&mut f, b0, packed, 0, ch_req);
        unpack_slot(&mut f, b0, packed, 16, ch_resp);
        f.block_mut(b0).push(Statement::Assign {
            place: Place::local(acc),
            rvalue: Rvalue::Aggregate {
                kind: AggregateKind::Struct(triple_sid),
                operands: vec![Operand::Const(ConstValue::U64(100)), Operand::Const(ConstValue::U64(0)), Operand::Const(ConstValue::U64(0))],
            },
            span: sp(),
        });
        f.block_mut(b0).push(Statement::Assign { place: Place::local(r_acc), rvalue: Rvalue::Borrow { mutable: true, place: Place::local(acc) }, span: sp() });
        f.block_mut(b0).set_term(Terminator::Call {
            callee: Operand::FuncRef(leaf_c),
            args: vec![Operand::copy_local(ch_req), Operand::copy_local(ch_resp), Operand::copy_local(r_acc), Operand::copy_local(t_in)],
            dst: Some(Place::local(res1)),
            next: b1,
            span: sp(),
        });

        // Second sequential call to leaf_c after previous child completed & dropped.
        f.block_mut(b1).set_term(Terminator::Call {
            callee: Operand::FuncRef(leaf_c),
            args: vec![Operand::copy_local(ch_req), Operand::copy_local(ch_resp), Operand::copy_local(r_acc), Operand::copy_local(res1)],
            dst: Some(Place::local(res2)),
            next: b2,
            span: sp(),
        });

        let sum_a = f.add_local("sum_a", Type::U64, false, sp());
        let sum_b = f.add_local("sum_b", Type::U64, false, sp());
        let sum_c = f.add_local("sum_c", Type::U64, false, sp());
        f.block_mut(b2).push(Statement::Assign {
            place: Place::local(sum_a),
            rvalue: Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::Copy(Place::local(acc).field(0)), rhs: Operand::Copy(Place::local(t_in).field(0)) },
            span: sp(),
        });
        f.block_mut(b2).push(Statement::Assign {
            place: Place::local(sum_b),
            rvalue: Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::Copy(Place::local(res1).field(1)), rhs: Operand::Copy(Place::local(res2).field(1)) },
            span: sp(),
        });
        f.block_mut(b2).push(Statement::Assign {
            place: Place::local(sum_c),
            rvalue: Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::Copy(Place::local(res2).field(2)), rhs: Operand::Copy(Place::local(t_in).field(2)) },
            span: sp(),
        });
        f.block_mut(b2).push(Statement::Assign {
            place: Place::local(out),
            rvalue: Rvalue::Aggregate {
                kind: AggregateKind::Struct(triple_sid),
                operands: vec![Operand::copy_local(sum_a), Operand::copy_local(sum_b), Operand::copy_local(sum_c)],
            },
            span: sp(),
        });
        f.block_mut(b2).set_term(Terminator::Return { value: Operand::move_local(out), span: sp() });
        m.add_function(f)
    };

    // root_a(packed: u64) -> i32
    let root_a = {
        let mut f = Function::new("root_a", Type::I32, sp());
        let packed = f.add_param("packed", Type::U64, false, sp());
        let acc_h = f.add_local("acc_h", Type::U64, false, sp());
        let tag = f.add_local("tag", Type::U64, false, sp());
        let t_local = f.add_local("t_local", triple_ty.clone(), false, sp());
        let mid_res = f.add_local("mid_res", triple_ty.clone(), false, sp());
        let t_a = f.add_local("t_a", Type::U64, false, sp());
        let t_b = f.add_local("t_b", Type::U64, false, sp());
        let t_c = f.add_local("t_c", Type::U64, false, sp());
        let s1 = f.add_local("s1", Type::U64, false, sp());
        let s2 = f.add_local("s2", Type::U64, false, sp());
        let s3 = f.add_local("s3", Type::U64, false, sp());
        let old = f.add_local("old", Type::U64, false, sp());
        let b0 = f.add_block();
        let b1 = f.add_block();
        let b2 = f.add_block();

        unpack_slot(&mut f, b0, packed, 32, acc_h);
        unpack_slot(&mut f, b0, packed, 48, tag);
        f.block_mut(b0).push(Statement::Assign { place: Place::local(t_a), rvalue: Rvalue::BinaryOp { op: BinOp::WrapMul, lhs: Operand::copy_local(tag), rhs: Operand::Const(ConstValue::U64(1)) }, span: sp() });
        f.block_mut(b0).push(Statement::Assign { place: Place::local(t_b), rvalue: Rvalue::BinaryOp { op: BinOp::WrapMul, lhs: Operand::copy_local(tag), rhs: Operand::Const(ConstValue::U64(10)) }, span: sp() });
        f.block_mut(b0).push(Statement::Assign { place: Place::local(t_c), rvalue: Rvalue::BinaryOp { op: BinOp::WrapMul, lhs: Operand::copy_local(tag), rhs: Operand::Const(ConstValue::U64(100)) }, span: sp() });
        f.block_mut(b0).push(Statement::Assign {
            place: Place::local(t_local),
            rvalue: Rvalue::Aggregate {
                kind: AggregateKind::Struct(triple_sid),
                operands: vec![Operand::copy_local(t_a), Operand::copy_local(t_b), Operand::copy_local(t_c)],
            },
            span: sp(),
        });
        f.block_mut(b0).set_term(Terminator::Call {
            callee: Operand::FuncRef(mid_b),
            args: vec![Operand::copy_local(packed), Operand::copy_local(t_local)],
            dst: Some(Place::local(mid_res)),
            next: b1,
            span: sp(),
        });

        // Verify saved t_local survives across the full nested suspend/resume chain!
        assert_eq_u64(&mut f, b1, Operand::Copy(Place::local(t_local).field(0)), Operand::copy_local(tag));
        f.block_mut(b1).push(Statement::Assign {
            place: Place::local(s1),
            rvalue: Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::Copy(Place::local(mid_res).field(0)), rhs: Operand::Copy(Place::local(mid_res).field(1)) },
            span: sp(),
        });
        f.block_mut(b1).push(Statement::Assign {
            place: Place::local(s2),
            rvalue: Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(s1), rhs: Operand::Copy(Place::local(mid_res).field(2)) },
            span: sp(),
        });
        f.block_mut(b1).push(Statement::Assign {
            place: Place::local(s3),
            rvalue: Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(s2), rhs: Operand::Copy(Place::local(t_local).field(2)) },
            span: sp(),
        });
        f.block_mut(b1).set_term(Terminator::Call {
            callee: Operand::FuncRef(au_add),
            args: vec![Operand::copy_local(acc_h), Operand::copy_local(s3)],
            dst: Some(Place::local(old)),
            next: b2,
            span: sp(),
        });
        f.block_mut(b2).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp() });
        m.add_function(f)
    };

    // feeder(packed) sends 16 Triples (1..=16) into ch_req using ChanSendWait.
    let feeder = {
        let mut f = Function::new("feeder", Type::I32, sp());
        let packed = f.add_param("packed", Type::U64, false, sp());
        let ch_req = f.add_local("ch_req", Type::U64, false, sp());
        let i = f.add_local("i", Type::U64, true, sp());
        let done = f.add_local("done", Type::Bool, false, sp());
        let msg = f.add_local("msg", triple_ty.clone(), false, sp());
        let rej = f.add_local("rej", triple_ty.clone(), true, sp());
        let r_rej = f.add_local("r_rej", ref_mut_triple.clone(), false, sp());
        let rc = f.add_local("rc", Type::I32, false, sp());
        let b0 = f.add_block();
        let bh = f.add_block();
        let bb = f.add_block();
        let bs = f.add_block();
        let bx = f.add_block();
        unpack_slot(&mut f, b0, packed, 0, ch_req);
        f.block_mut(b0).push(Statement::Assign { place: Place::local(i), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(1))), span: sp() });
        f.block_mut(b0).set_term(Terminator::Goto(bh));
        f.block_mut(bh).push(Statement::Assign { place: Place::local(done), rvalue: Rvalue::BinaryOp { op: BinOp::Gt, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::U64(16)) }, span: sp() });
        f.block_mut(bh).set_term(Terminator::Branch { cond: Operand::copy_local(done), then_block: bx, else_block: bb, span: sp() });
        let mb = f.add_local("mb", Type::U64, false, sp());
        let mc = f.add_local("mc", Type::U64, false, sp());
        f.block_mut(bb).push(Statement::Assign { place: Place::local(mb), rvalue: Rvalue::BinaryOp { op: BinOp::WrapMul, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::U64(2)) }, span: sp() });
        f.block_mut(bb).push(Statement::Assign { place: Place::local(mc), rvalue: Rvalue::BinaryOp { op: BinOp::WrapMul, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::U64(3)) }, span: sp() });
        f.block_mut(bb).push(Statement::Assign {
            place: Place::local(msg),
            rvalue: Rvalue::Aggregate { kind: AggregateKind::Struct(triple_sid), operands: vec![Operand::copy_local(i), Operand::copy_local(mb), Operand::copy_local(mc)] },
            span: sp(),
        });
        f.block_mut(bb).push(Statement::Assign { place: Place::local(rej), rvalue: Rvalue::Use(Operand::copy_local(msg)), span: sp() });
        f.block_mut(bb).push(Statement::Assign { place: Place::local(r_rej), rvalue: Rvalue::Borrow { mutable: true, place: Place::local(rej) }, span: sp() });
        f.block_mut(bb).set_term(Terminator::Call {
            callee: Operand::FuncRef(ch_send_wait),
            args: vec![Operand::copy_local(ch_req), Operand::copy_local(msg), Operand::Const(ConstValue::U64(u64::MAX)), Operand::copy_local(r_rej)],
            dst: Some(Place::local(rc)),
            next: bs,
            span: sp(),
        });
        assert_eq_i32(&mut f, bs, Operand::copy_local(rc), Operand::Const(ConstValue::I32(1)));
        f.block_mut(bs).push(Statement::Assign { place: Place::local(i), rvalue: Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::U64(1)) }, span: sp() });
        f.block_mut(bs).set_term(Terminator::Goto(bh));
        f.block_mut(bx).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp() });
        m.add_function(f)
    };

    // drainer(packed) drains sentinel + 16 Triples from ch_resp and accumulates sum(a+b+c) into acc_h.
    let drainer = {
        let mut f = Function::new("drainer", Type::I32, sp());
        let packed = f.add_param("packed", Type::U64, false, sp());
        let ch_resp = f.add_local("ch_resp", Type::U64, false, sp());
        let acc_h = f.add_local("acc_h", Type::U64, false, sp());
        let i = f.add_local("i", Type::U64, true, sp());
        let done = f.add_local("done", Type::Bool, false, sp());
        let rx = f.add_local("rx", triple_ty.clone(), true, sp());
        let r_rx = f.add_local("r_rx", ref_mut_triple.clone(), false, sp());
        let rc = f.add_local("rc", Type::I32, false, sp());
        let old = f.add_local("old", Type::U64, false, sp());
        let b0 = f.add_block();
        let bh = f.add_block();
        let bb = f.add_block();
        let bs = f.add_block();
        let ba = f.add_block();
        let bx = f.add_block();
        unpack_slot(&mut f, b0, packed, 16, ch_resp);
        unpack_slot(&mut f, b0, packed, 32, acc_h);
        f.block_mut(b0).push(Statement::Assign { place: Place::local(i), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))), span: sp() });
        f.block_mut(b0).set_term(Terminator::Goto(bh));
        f.block_mut(bh).push(Statement::Assign { place: Place::local(done), rvalue: Rvalue::BinaryOp { op: BinOp::Ge, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::U64(17)) }, span: sp() });
        f.block_mut(bh).set_term(Terminator::Branch { cond: Operand::copy_local(done), then_block: bx, else_block: bb, span: sp() });
        f.block_mut(bb).push(Statement::Assign {
            place: Place::local(rx),
            rvalue: Rvalue::Aggregate { kind: AggregateKind::Struct(triple_sid), operands: vec![Operand::Const(ConstValue::U64(0)); 3] },
            span: sp(),
        });
        f.block_mut(bb).push(Statement::Assign { place: Place::local(r_rx), rvalue: Rvalue::Borrow { mutable: true, place: Place::local(rx) }, span: sp() });
        f.block_mut(bb).set_term(Terminator::Call {
            callee: Operand::FuncRef(ch_recv_wait),
            args: vec![Operand::copy_local(ch_resp), Operand::Const(ConstValue::U64(u64::MAX)), Operand::copy_local(r_rx)],
            dst: Some(Place::local(rc)),
            next: bs,
            span: sp(),
        });
        assert_eq_i32(&mut f, bs, Operand::copy_local(rc), Operand::Const(ConstValue::I32(1)));
        let t1 = f.add_local("t1", Type::U64, false, sp());
        let t2 = f.add_local("t2", Type::U64, false, sp());
        f.block_mut(bs).push(Statement::Assign { place: Place::local(t1), rvalue: Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::Copy(Place::local(rx).field(0)), rhs: Operand::Copy(Place::local(rx).field(1)) }, span: sp() });
        f.block_mut(bs).push(Statement::Assign { place: Place::local(t2), rvalue: Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(t1), rhs: Operand::Copy(Place::local(rx).field(2)) }, span: sp() });
        f.block_mut(bs).set_term(Terminator::Call {
            callee: Operand::FuncRef(au_add),
            args: vec![Operand::copy_local(acc_h), Operand::copy_local(t2)],
            dst: Some(Place::local(old)),
            next: ba,
            span: sp(),
        });
        f.block_mut(ba).push(Statement::Assign { place: Place::local(i), rvalue: Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::U64(1)) }, span: sp() });
        f.block_mut(ba).set_term(Terminator::Goto(bh));
        f.block_mut(bx).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp() });
        m.add_function(f)
    };

    let sp_root = add_intr(&mut m, "sp_root", vec![("s", Type::U64), ("c", Type::U64)], Type::U64, MirIntrinsic::TaskSpawn { task_fn: root_a, on_cancel: None, discard: None });
    let sp_feed = add_intr(&mut m, "sp_feed", vec![("s", Type::U64), ("c", Type::U64)], Type::U64, MirIntrinsic::TaskSpawn { task_fn: feeder, on_cancel: None, discard: None });
    let sp_drain = add_intr(&mut m, "sp_drain", vec![("s", Type::U64), ("c", Type::U64)], Type::U64, MirIntrinsic::TaskSpawn { task_fn: drainer, on_cancel: None, discard: None });

    let run = {
        let mut f = Function::new("run", Type::U64, sp());
        f.is_pub = true;
        let ch_req = f.add_local("ch_req", Type::U64, false, sp());
        let ch_resp = f.add_local("ch_resp", Type::U64, false, sp());
        let acc_root = f.add_local("acc_root", Type::U64, false, sp());
        let acc_drain = f.add_local("acc_drain", Type::U64, false, sp());
        let sent_ok = f.add_local("sent_ok", Type::Bool, false, sp());
        let sent = f.add_local("sent", triple_ty.clone(), false, sp());
        let sc = f.add_local("sc", Type::U64, false, sp());
        let tid = f.add_local("tid", Type::U64, false, sp());
        let jrc = f.add_local("jrc", Type::I32, false, sp());
        let v_root = f.add_local("v_root", Type::U64, false, sp());
        let v_drain = f.add_local("v_drain", Type::U64, false, sp());
        let total = f.add_local("total", Type::U64, false, sp());
        let blks: Vec<_> = (0..24).map(|_| f.add_block()).collect();
        let mut bi = 0usize;
        let call = |f: &mut Function, bi: &mut usize, callee, args, dst| {
            let cur = blks[*bi];
            *bi += 1;
            let nxt = blks[*bi];
            f.block_mut(cur).set_term(Terminator::Call { callee: Operand::FuncRef(callee), args, dst, next: nxt, span: sp() });
        };

        call(&mut f, &mut bi, ch_new, vec![Operand::Const(ConstValue::U64(1))], Some(Place::local(ch_req)));
        call(&mut f, &mut bi, ch_new, vec![Operand::Const(ConstValue::U64(1))], Some(Place::local(ch_resp)));
        // Pre-fill ch_resp (cap=1) with sentinel {7, 8, 9} to force ChanSendWait backpressure.
        f.block_mut(blks[bi]).push(Statement::Assign {
            place: Place::local(sent),
            rvalue: Rvalue::Aggregate { kind: AggregateKind::Struct(triple_sid), operands: vec![Operand::Const(ConstValue::U64(7)), Operand::Const(ConstValue::U64(8)), Operand::Const(ConstValue::U64(9))] },
            span: sp(),
        });
        call(&mut f, &mut bi, ch_send, vec![Operand::copy_local(ch_resp), Operand::copy_local(sent)], Some(Place::local(sent_ok)));
        f.block_mut(blks[bi]).push(Statement::Assert { cond: Operand::copy_local(sent_ok), code: TrapCode::AssertFailed, span: sp() });
        call(&mut f, &mut bi, au_new, vec![Operand::Const(ConstValue::U64(0))], Some(Place::local(acc_root)));
        call(&mut f, &mut bi, au_new, vec![Operand::Const(ConstValue::U64(0))], Some(Place::local(acc_drain)));
        call(&mut f, &mut bi, sc_new, vec![], Some(Place::local(sc)));

        for tag in 1u64..=8 {
            let packed = f.add_local("p", Type::U64, false, sp());
            let tag_l = f.add_local("tag_l", Type::U64, false, sp());
            f.block_mut(blks[bi]).push(Statement::Assign { place: Place::local(tag_l), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(tag))), span: sp() });
            // Temporarily target current block via helper inline:
            let sh1 = f.add_local("sh1", Type::U64, false, sp());
            let sh2 = f.add_local("sh2", Type::U64, false, sp());
            let sh3 = f.add_local("sh3", Type::U64, false, sp());
            let t1 = f.add_local("t1", Type::U64, false, sp());
            let t2 = f.add_local("t2", Type::U64, false, sp());
            let blk = f.block_mut(blks[bi]);
            blk.push(Statement::Assign { place: Place::local(sh1), rvalue: Rvalue::BinaryOp { op: BinOp::Shl, lhs: Operand::copy_local(ch_resp), rhs: Operand::Const(ConstValue::U32(16)) }, span: sp() });
            blk.push(Statement::Assign { place: Place::local(sh2), rvalue: Rvalue::BinaryOp { op: BinOp::Shl, lhs: Operand::copy_local(acc_root), rhs: Operand::Const(ConstValue::U32(32)) }, span: sp() });
            blk.push(Statement::Assign { place: Place::local(sh3), rvalue: Rvalue::BinaryOp { op: BinOp::Shl, lhs: Operand::copy_local(tag_l), rhs: Operand::Const(ConstValue::U32(48)) }, span: sp() });
            blk.push(Statement::Assign { place: Place::local(t1), rvalue: Rvalue::BinaryOp { op: BinOp::BitOr, lhs: Operand::copy_local(ch_req), rhs: Operand::copy_local(sh1) }, span: sp() });
            blk.push(Statement::Assign { place: Place::local(t2), rvalue: Rvalue::BinaryOp { op: BinOp::BitOr, lhs: Operand::copy_local(t1), rhs: Operand::copy_local(sh2) }, span: sp() });
            blk.push(Statement::Assign { place: Place::local(packed), rvalue: Rvalue::BinaryOp { op: BinOp::BitOr, lhs: Operand::copy_local(t2), rhs: Operand::copy_local(sh3) }, span: sp() });
            call(&mut f, &mut bi, sp_root, vec![Operand::copy_local(sc), Operand::copy_local(packed)], Some(Place::local(tid)));
        }

        let p_io = f.add_local("p_io", Type::U64, false, sp());
        let z = f.add_local("z0", Type::U64, false, sp());
        f.block_mut(blks[bi]).push(Statement::Assign { place: Place::local(z), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))), span: sp() });
        let sh1 = f.add_local("sh1", Type::U64, false, sp());
        let sh2 = f.add_local("sh2", Type::U64, false, sp());
        let t1 = f.add_local("t1", Type::U64, false, sp());
        let blk = f.block_mut(blks[bi]);
        blk.push(Statement::Assign { place: Place::local(sh1), rvalue: Rvalue::BinaryOp { op: BinOp::Shl, lhs: Operand::copy_local(ch_resp), rhs: Operand::Const(ConstValue::U32(16)) }, span: sp() });
        blk.push(Statement::Assign { place: Place::local(sh2), rvalue: Rvalue::BinaryOp { op: BinOp::Shl, lhs: Operand::copy_local(acc_drain), rhs: Operand::Const(ConstValue::U32(32)) }, span: sp() });
        blk.push(Statement::Assign { place: Place::local(t1), rvalue: Rvalue::BinaryOp { op: BinOp::BitOr, lhs: Operand::copy_local(ch_req), rhs: Operand::copy_local(sh1) }, span: sp() });
        blk.push(Statement::Assign { place: Place::local(p_io), rvalue: Rvalue::BinaryOp { op: BinOp::BitOr, lhs: Operand::copy_local(t1), rhs: Operand::copy_local(sh2) }, span: sp() });
        call(&mut f, &mut bi, sp_feed, vec![Operand::copy_local(sc), Operand::copy_local(p_io)], Some(Place::local(tid)));
        call(&mut f, &mut bi, sp_drain, vec![Operand::copy_local(sc), Operand::copy_local(p_io)], Some(Place::local(tid)));
        call(&mut f, &mut bi, sc_join, vec![Operand::copy_local(sc)], Some(Place::local(jrc)));
        assert_eq_i32(&mut f, blks[bi], Operand::copy_local(jrc), Operand::Const(ConstValue::I32(0)));
        call(&mut f, &mut bi, au_load, vec![Operand::copy_local(acc_root)], Some(Place::local(v_root)));
        call(&mut f, &mut bi, au_load, vec![Operand::copy_local(acc_drain)], Some(Place::local(v_drain)));
        call(&mut f, &mut bi, ch_drop, vec![Operand::copy_local(ch_req)], None);
        call(&mut f, &mut bi, ch_drop, vec![Operand::copy_local(ch_resp)], None);
        call(&mut f, &mut bi, au_drop, vec![Operand::copy_local(acc_root)], None);
        call(&mut f, &mut bi, au_drop, vec![Operand::copy_local(acc_drain)], None);
        f.block_mut(blks[bi]).push(Statement::Assign {
            place: Place::local(total),
            rvalue: Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(v_root), rhs: Operand::copy_local(v_drain) },
            span: sp(),
        });
        f.block_mut(blks[bi]).set_term(Terminator::Return { value: Operand::copy_local(total), span: sp() });
        for spare in &blks[bi + 1..] {
            f.block_mut(*spare).set_term(Terminator::Unreachable { span: sp() });
        }
        m.add_function(f)
    };
    let _ = pack4;
    m.entry_points = vec![run];
    verify_module(&m).expect("verify nested chain module");

    // Independent mathematical expectation:
    // Each root tag in 1..=8 starts with t_local = (tag, 10*tag, 100*tag), calls leaf_c twice
    // consuming two distinct requests (i, 2i, 3i) from 1..=16.
    // acc_root = sum_roots(100 + tag + 200*tag) + sum_{i=1..16}(i + 2*2i + 100*tag?):
    // Let's trace exactly per root with rx1=i1, rx2=i2:
    // - res1 = (i1, 2*i1, 100*tag)
    // - res2 = (i2, 2*i2, 100*tag)
    // - acc.a = 100 + i1 + i2
    // - mid_res = (100 + i1 + i2 + tag, 2*i1 + 2*i2, 100*tag + 100*tag)
    // - root adds mid_res.a + mid_res.b + mid_res.c + t_local.c = 100 + tag + 300*tag + 3*(i1 + i2)
    // Summing over 8 roots (sum tag = 36) and all 16 items (sum i = 136):
    let sum_tag = (1u64..=8).sum::<u64>();
    let sum_i = (1u64..=16).sum::<u64>();
    let expected_root = 8 * 100 + 301 * sum_tag + 3 * sum_i;
    // ch_resp receives sentinel (7,8,9) plus:
    // - 1st call per root: (i1+tag, 2*i1+10*tag, 3*i1+100*tag) -> sum = 6*i1 + 111*tag
    // - 2nd call per root: (i2+i1, 2*i2+2*i1, 3*i2+100*tag) -> sum = 6*i2 + 3*i1 + 100*tag
    // WAIT: pairing of (i1, i2) between roots changes `3*i1`! So let's keep `expected_drain` order-independent:
    // Actually in `leaf_c`, `t_in.field(0..2)` is added to `rx` on call 2, and `res1` has `(i1, 2*i1, 100*tag)`!
    // Look: if call 1 sends `rx + t_in`, we can't predict which root gets which `i1` vs `i2`!
    // Good catch — run the exact SAME module under `verify_memory: true` (fiber baseline!) to cross-check?
    // Wait: both are nondeterministic on `3*i1`, so let's assert range bounds AND compare with exact formula!
    // Wait: `min(3*i1)` is when i1 in 1..=8 (sum=36), `max(3*i1)` is when i1 in 9..=16 (sum=100).
    let base_drain = (7 + 8 + 9) + 6 * sum_i + 211 * sum_tag;
    let min_expected = expected_root + base_drain + 3 * (1u64..=8).sum::<u64>();
    let max_expected = expected_root + base_drain + 3 * (9u64..=16).sum::<u64>();

    let mut jit = LiveSession::new(
        m,
        JitOptions {
            verify_mode: VerifyMode::Structural,
            verify_memory: false,
            ..JitOptions::default()
        },
    )
    .expect("compile coro jit");
    let Value::U64(got) = jit.call_by_name("run", vec![]).expect("run coro") else {
        panic!("expected u64");
    };
    assert!(
        (min_expected..=max_expected).contains(&got) && (got - (expected_root + base_drain)) % 3 == 0,
        "unexpected nested coroutine total {got} (expected in [{min_expected}, {max_expected}] mod 3)"
    );
    assert_eq!(jit.coro_spawned_count(), 10, "all 8 roots + feeder + drainer must use coroutines");
    assert_eq!(jit.fiber_spawned_count(), 0, "no OS fibers should be spawned");
    assert_eq!(jit.coro_live_frame_bytes(), 0, "no live coroutine frame bytes after join");
    assert_eq!(jit.alloc_count(), jit.free_count(), "alloc/free mismatch");
}

#[test]
fn send_and_recv_wait_close_timeout_and_cancel_reject_wide_struct() {
    let mut m = Module::new("s04_adv_close_timeout_cancel");
    let triple_sid = add_triple(&mut m);
    let triple_ty = Type::Struct(triple_sid);
    let ref_mut_triple = Type::Ref {
        mutable: true,
        inner: Box::new(triple_ty.clone()),
    };

    let ch_new = add_intr(&mut m, "ch_new", vec![("cap", Type::U64)], Type::U64, MirIntrinsic::ChanNew { elem_ty: triple_ty.clone() });
    let ch_send = add_intr(&mut m, "ch_send", vec![("h", Type::U64), ("v", triple_ty.clone())], Type::Bool, MirIntrinsic::ChanSend { elem_ty: triple_ty.clone() });
    let ch_send_wait = add_intr(
        &mut m,
        "ch_send_wait",
        vec![("h", Type::U64), ("v", triple_ty.clone()), ("dl", Type::U64), ("rej", ref_mut_triple.clone())],
        Type::I32,
        MirIntrinsic::ChanSendWait { elem_ty: triple_ty.clone() },
    );
    let ch_recv_wait = add_intr(
        &mut m,
        "ch_recv_wait",
        vec![("h", Type::U64), ("dl", Type::U64), ("out", ref_mut_triple.clone())],
        Type::I32,
        MirIntrinsic::ChanRecvWait { elem_ty: triple_ty.clone() },
    );
    let ch_close = add_intr(&mut m, "ch_close", vec![("h", Type::U64)], Type::Unit, MirIntrinsic::ChanClose);
    let ch_stat = add_intr(&mut m, "ch_stat", vec![("h", Type::U64), ("f", Type::U64)], Type::U64, MirIntrinsic::ChanStat);
    let ch_drop = add_intr(&mut m, "ch_drop", vec![("h", Type::U64)], Type::Unit, MirIntrinsic::ChanDrop);
    let sc_new = add_intr(&mut m, "sc_new", vec![], Type::U64, MirIntrinsic::TaskScopeNew);
    let sc_join = add_intr(&mut m, "sc_join", vec![("s", Type::U64)], Type::I32, MirIntrinsic::TaskScopeJoin);

    // Subcase 2a: sender parks on full cap=1 channel with distinct 24-byte Triple; closer closes once send_waiters==1.
    let s1 = 0x1111_2222_3333_4444u64;
    let s2 = 0x5555_6666_7777_8888u64;
    let s3 = 0x9999_AAAA_BBBB_CCCCu64;

    let send_closed = {
        let mut f = Function::new("send_closed", Type::I32, sp());
        let ch = f.add_param("ch", Type::U64, false, sp());
        let msg = f.add_local("msg", triple_ty.clone(), false, sp());
        let rej = f.add_local("rej", triple_ty.clone(), true, sp());
        let r_rej = f.add_local("r_rej", ref_mut_triple.clone(), false, sp());
        let rc = f.add_local("rc", Type::I32, false, sp());
        let b0 = f.add_block();
        let b1 = f.add_block();
        f.block_mut(b0).push(Statement::Assign {
            place: Place::local(msg),
            rvalue: Rvalue::Aggregate { kind: AggregateKind::Struct(triple_sid), operands: vec![Operand::Const(ConstValue::U64(s1)), Operand::Const(ConstValue::U64(s2)), Operand::Const(ConstValue::U64(s3))] },
            span: sp(),
        });
        f.block_mut(b0).push(Statement::Assign {
            place: Place::local(rej),
            rvalue: Rvalue::Aggregate { kind: AggregateKind::Struct(triple_sid), operands: vec![Operand::Const(ConstValue::U64(0)); 3] },
            span: sp(),
        });
        f.block_mut(b0).push(Statement::Assign { place: Place::local(r_rej), rvalue: Rvalue::Borrow { mutable: true, place: Place::local(rej) }, span: sp() });
        f.block_mut(b0).set_term(Terminator::Call {
            callee: Operand::FuncRef(ch_send_wait),
            args: vec![Operand::copy_local(ch), Operand::copy_local(msg), Operand::Const(ConstValue::U64(u64::MAX)), Operand::copy_local(r_rej)],
            dst: Some(Place::local(rc)),
            next: b1,
            span: sp(),
        });
        assert_eq_i32(&mut f, b1, Operand::copy_local(rc), Operand::Const(ConstValue::I32(-1)));
        assert_eq_u64(&mut f, b1, Operand::Copy(Place::local(rej).field(0)), Operand::Const(ConstValue::U64(s1)));
        assert_eq_u64(&mut f, b1, Operand::Copy(Place::local(rej).field(1)), Operand::Const(ConstValue::U64(s2)));
        assert_eq_u64(&mut f, b1, Operand::Copy(Place::local(rej).field(2)), Operand::Const(ConstValue::U64(s3)));
        f.block_mut(b1).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp() });
        m.add_function(f)
    };

    let closer = {
        let mut f = Function::new("closer", Type::I32, sp());
        let packed = f.add_param("packed", Type::U64, false, sp());
        let ch = f.add_local("ch", Type::U64, false, sp());
        let yield_ch = f.add_local("yield_ch", Type::U64, false, sp());
        let sw = f.add_local("sw", Type::U64, false, sp());
        let ready = f.add_local("ready", Type::Bool, false, sp());
        let tmp = f.add_local("tmp", triple_ty.clone(), true, sp());
        let r_tmp = f.add_local("r_tmp", ref_mut_triple.clone(), false, sp());
        let rc = f.add_local("rc", Type::I32, false, sp());
        let b0 = f.add_block();
        let bp = f.add_block();
        let bc = f.add_block();
        let bw = f.add_block();
        let bclose = f.add_block();
        let bx = f.add_block();
        unpack_slot(&mut f, b0, packed, 0, ch);
        unpack_slot(&mut f, b0, packed, 16, yield_ch);
        f.block_mut(b0).set_term(Terminator::Goto(bp));
        f.block_mut(bp).set_term(Terminator::Call {
            callee: Operand::FuncRef(ch_stat),
            args: vec![Operand::copy_local(ch), Operand::Const(ConstValue::U64(3))],
            dst: Some(Place::local(sw)),
            next: bc,
            span: sp(),
        });
        f.block_mut(bc).push(Statement::Assign { place: Place::local(ready), rvalue: Rvalue::BinaryOp { op: BinOp::Ge, lhs: Operand::copy_local(sw), rhs: Operand::Const(ConstValue::U64(1)) }, span: sp() });
        f.block_mut(bc).set_term(Terminator::Branch { cond: Operand::copy_local(ready), then_block: bclose, else_block: bw, span: sp() });
        f.block_mut(bw).push(Statement::Assign {
            place: Place::local(tmp),
            rvalue: Rvalue::Aggregate { kind: AggregateKind::Struct(triple_sid), operands: vec![Operand::Const(ConstValue::U64(0)); 3] },
            span: sp(),
        });
        f.block_mut(bw).push(Statement::Assign { place: Place::local(r_tmp), rvalue: Rvalue::Borrow { mutable: true, place: Place::local(tmp) }, span: sp() });
        f.block_mut(bw).set_term(Terminator::Call {
            callee: Operand::FuncRef(ch_recv_wait),
            args: vec![Operand::copy_local(yield_ch), Operand::Const(ConstValue::U64(1)), Operand::copy_local(r_tmp)],
            dst: Some(Place::local(rc)),
            next: bp,
            span: sp(),
        });
        f.block_mut(bclose).set_term(Terminator::Call {
            callee: Operand::FuncRef(ch_close),
            args: vec![Operand::copy_local(ch)],
            dst: None,
            next: bx,
            span: sp(),
        });
        f.block_mut(bx).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp() });
        m.add_function(f)
    };

    // Subcase 2b: Real timer timeout on ChanSendWait and ChanRecvWait (deadline passed in).
    let timeout_send = {
        let mut f = Function::new("timeout_send", Type::I32, sp());
        let packed = f.add_param("packed", Type::U64, false, sp());
        let ch = f.add_local("ch", Type::U64, false, sp());
        let dl_ms = f.add_local("dl_ms", Type::U64, false, sp());
        let msg = f.add_local("msg", triple_ty.clone(), false, sp());
        let rej = f.add_local("rej", triple_ty.clone(), true, sp());
        let r_rej = f.add_local("r_rej", ref_mut_triple.clone(), false, sp());
        let rc = f.add_local("rc", Type::I32, false, sp());
        let b0 = f.add_block();
        let b1 = f.add_block();
        f.block_mut(b0).push(Statement::Assign { place: Place::local(ch), rvalue: Rvalue::BinaryOp { op: BinOp::BitAnd, lhs: Operand::copy_local(packed), rhs: Operand::Const(ConstValue::U64(0xFFFF)) }, span: sp() });
        f.block_mut(b0).push(Statement::Assign { place: Place::local(dl_ms), rvalue: Rvalue::BinaryOp { op: BinOp::Shr, lhs: Operand::copy_local(packed), rhs: Operand::Const(ConstValue::U32(16)) }, span: sp() });
        f.block_mut(b0).push(Statement::Assign {
            place: Place::local(msg),
            rvalue: Rvalue::Aggregate { kind: AggregateKind::Struct(triple_sid), operands: vec![Operand::Const(ConstValue::U64(s1)), Operand::Const(ConstValue::U64(s2)), Operand::Const(ConstValue::U64(s3))] },
            span: sp(),
        });
        f.block_mut(b0).push(Statement::Assign {
            place: Place::local(rej),
            rvalue: Rvalue::Aggregate { kind: AggregateKind::Struct(triple_sid), operands: vec![Operand::Const(ConstValue::U64(0)); 3] },
            span: sp(),
        });
        f.block_mut(b0).push(Statement::Assign { place: Place::local(r_rej), rvalue: Rvalue::Borrow { mutable: true, place: Place::local(rej) }, span: sp() });
        f.block_mut(b0).set_term(Terminator::Call {
            callee: Operand::FuncRef(ch_send_wait),
            args: vec![Operand::copy_local(ch), Operand::copy_local(msg), Operand::copy_local(dl_ms), Operand::copy_local(r_rej)],
            dst: Some(Place::local(rc)),
            next: b1,
            span: sp(),
        });
        assert_eq_i32(&mut f, b1, Operand::copy_local(rc), Operand::Const(ConstValue::I32(-2)));
        assert_eq_u64(&mut f, b1, Operand::Copy(Place::local(rej).field(0)), Operand::Const(ConstValue::U64(s1)));
        assert_eq_u64(&mut f, b1, Operand::Copy(Place::local(rej).field(1)), Operand::Const(ConstValue::U64(s2)));
        assert_eq_u64(&mut f, b1, Operand::Copy(Place::local(rej).field(2)), Operand::Const(ConstValue::U64(s3)));
        f.block_mut(b1).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp() });
        m.add_function(f)
    };

    let timeout_recv = {
        let mut f = Function::new("timeout_recv", Type::I32, sp());
        let packed = f.add_param("packed", Type::U64, false, sp());
        let ch = f.add_local("ch", Type::U64, false, sp());
        let dl = f.add_local("dl", Type::U64, false, sp());
        let rx = f.add_local("rx", triple_ty.clone(), true, sp());
        let r_rx = f.add_local("r_rx", ref_mut_triple.clone(), false, sp());
        let rc = f.add_local("rc", Type::I32, false, sp());
        let b0 = f.add_block();
        let b1 = f.add_block();
        f.block_mut(b0).push(Statement::Assign { place: Place::local(ch), rvalue: Rvalue::BinaryOp { op: BinOp::BitAnd, lhs: Operand::copy_local(packed), rhs: Operand::Const(ConstValue::U64(0xFFFF)) }, span: sp() });
        f.block_mut(b0).push(Statement::Assign { place: Place::local(dl), rvalue: Rvalue::BinaryOp { op: BinOp::Shr, lhs: Operand::copy_local(packed), rhs: Operand::Const(ConstValue::U32(16)) }, span: sp() });
        f.block_mut(b0).push(Statement::Assign {
            place: Place::local(rx),
            rvalue: Rvalue::Aggregate { kind: AggregateKind::Struct(triple_sid), operands: vec![Operand::Const(ConstValue::U64(0)); 3] },
            span: sp(),
        });
        f.block_mut(b0).push(Statement::Assign { place: Place::local(r_rx), rvalue: Rvalue::Borrow { mutable: true, place: Place::local(rx) }, span: sp() });
        f.block_mut(b0).set_term(Terminator::Call {
            callee: Operand::FuncRef(ch_recv_wait),
            args: vec![Operand::copy_local(ch), Operand::copy_local(dl), Operand::copy_local(r_rx)],
            dst: Some(Place::local(rc)),
            next: b1,
            span: sp(),
        });
        assert_eq_i32(&mut f, b1, Operand::copy_local(rc), Operand::Const(ConstValue::I32(-2)));
        f.block_mut(b1).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp() });
        m.add_function(f)
    };

    // Subcase 2c: mid-chain cancellation (sibling returns 42 or traps DivideByZero).
    let leaf_forever_recv = {
        let mut f = Function::new("leaf_forever_recv", Type::I32, sp());
        let ch = f.add_param("ch", Type::U64, false, sp());
        let rx = f.add_local("rx", triple_ty.clone(), true, sp());
        let r_rx = f.add_local("r_rx", ref_mut_triple.clone(), false, sp());
        let rc = f.add_local("rc", Type::I32, false, sp());
        let b0 = f.add_block();
        let b1 = f.add_block();
        f.block_mut(b0).push(Statement::Assign {
            place: Place::local(rx),
            rvalue: Rvalue::Aggregate { kind: AggregateKind::Struct(triple_sid), operands: vec![Operand::Const(ConstValue::U64(0)); 3] },
            span: sp(),
        });
        f.block_mut(b0).push(Statement::Assign { place: Place::local(r_rx), rvalue: Rvalue::Borrow { mutable: true, place: Place::local(rx) }, span: sp() });
        f.block_mut(b0).set_term(Terminator::Call {
            callee: Operand::FuncRef(ch_recv_wait),
            args: vec![Operand::copy_local(ch), Operand::Const(ConstValue::U64(u64::MAX)), Operand::copy_local(r_rx)],
            dst: Some(Place::local(rc)),
            next: b1,
            span: sp(),
        });
        // On cancellation, ChanRecvWait must return -3.
        assert_eq_i32(&mut f, b1, Operand::copy_local(rc), Operand::Const(ConstValue::I32(-3)));
        f.block_mut(b1).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp() });
        m.add_function(f)
    };
    let chain_forever_recv = {
        let mut f = Function::new("chain_forever_recv", Type::I32, sp());
        let ch = f.add_param("ch", Type::U64, false, sp());
        let rc = f.add_local("rc", Type::I32, false, sp());
        let b0 = f.add_block();
        let b1 = f.add_block();
        f.block_mut(b0).set_term(Terminator::Call {
            callee: Operand::FuncRef(leaf_forever_recv),
            args: vec![Operand::copy_local(ch)],
            dst: Some(Place::local(rc)),
            next: b1,
            span: sp(),
        });
        f.block_mut(b1).set_term(Terminator::Return { value: Operand::copy_local(rc), span: sp() });
        m.add_function(f)
    };

    let leaf_forever_send = {
        let mut f = Function::new("leaf_forever_send", Type::I32, sp());
        let ch = f.add_param("ch", Type::U64, false, sp());
        let msg = f.add_local("msg", triple_ty.clone(), false, sp());
        let rej = f.add_local("rej", triple_ty.clone(), true, sp());
        let r_rej = f.add_local("r_rej", ref_mut_triple.clone(), false, sp());
        let rc = f.add_local("rc", Type::I32, false, sp());
        let b0 = f.add_block();
        let b1 = f.add_block();
        f.block_mut(b0).push(Statement::Assign {
            place: Place::local(msg),
            rvalue: Rvalue::Aggregate { kind: AggregateKind::Struct(triple_sid), operands: vec![Operand::Const(ConstValue::U64(s1)), Operand::Const(ConstValue::U64(s2)), Operand::Const(ConstValue::U64(s3))] },
            span: sp(),
        });
        f.block_mut(b0).push(Statement::Assign {
            place: Place::local(rej),
            rvalue: Rvalue::Aggregate { kind: AggregateKind::Struct(triple_sid), operands: vec![Operand::Const(ConstValue::U64(0)); 3] },
            span: sp(),
        });
        f.block_mut(b0).push(Statement::Assign { place: Place::local(r_rej), rvalue: Rvalue::Borrow { mutable: true, place: Place::local(rej) }, span: sp() });
        f.block_mut(b0).set_term(Terminator::Call {
            callee: Operand::FuncRef(ch_send_wait),
            args: vec![Operand::copy_local(ch), Operand::copy_local(msg), Operand::Const(ConstValue::U64(u64::MAX)), Operand::copy_local(r_rej)],
            dst: Some(Place::local(rc)),
            next: b1,
            span: sp(),
        });
        assert_eq_i32(&mut f, b1, Operand::copy_local(rc), Operand::Const(ConstValue::I32(-3)));
        assert_eq_u64(&mut f, b1, Operand::Copy(Place::local(rej).field(0)), Operand::Const(ConstValue::U64(s1)));
        assert_eq_u64(&mut f, b1, Operand::Copy(Place::local(rej).field(2)), Operand::Const(ConstValue::U64(s3)));
        f.block_mut(b1).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp() });
        m.add_function(f)
    };
    let chain_forever_send = {
        let mut f = Function::new("chain_forever_send", Type::I32, sp());
        let ch = f.add_param("ch", Type::U64, false, sp());
        let rc = f.add_local("rc", Type::I32, false, sp());
        let b0 = f.add_block();
        let b1 = f.add_block();
        f.block_mut(b0).set_term(Terminator::Call {
            callee: Operand::FuncRef(leaf_forever_send),
            args: vec![Operand::copy_local(ch)],
            dst: Some(Place::local(rc)),
            next: b1,
            span: sp(),
        });
        f.block_mut(b1).set_term(Terminator::Return { value: Operand::copy_local(rc), span: sp() });
        m.add_function(f)
    };

    let make_killer = |m: &mut Module, name: &str, do_trap: bool| {
        let mut f = Function::new(name, Type::I32, sp());
        let packed = f.add_param("packed", Type::U64, false, sp());
        let ch = f.add_local("ch", Type::U64, false, sp());
        let dl = f.add_local("dl", Type::U64, false, sp());
        let tmp = f.add_local("tmp", triple_ty.clone(), true, sp());
        let r_tmp = f.add_local("r_tmp", ref_mut_triple.clone(), false, sp());
        let rc = f.add_local("rc", Type::I32, false, sp());
        let b0 = f.add_block();
        let b1 = f.add_block();
        f.block_mut(b0).push(Statement::Assign { place: Place::local(ch), rvalue: Rvalue::BinaryOp { op: BinOp::BitAnd, lhs: Operand::copy_local(packed), rhs: Operand::Const(ConstValue::U64(0xFFFF)) }, span: sp() });
        f.block_mut(b0).push(Statement::Assign { place: Place::local(dl), rvalue: Rvalue::BinaryOp { op: BinOp::Shr, lhs: Operand::copy_local(packed), rhs: Operand::Const(ConstValue::U32(16)) }, span: sp() });
        f.block_mut(b0).push(Statement::Assign {
            place: Place::local(tmp),
            rvalue: Rvalue::Aggregate { kind: AggregateKind::Struct(triple_sid), operands: vec![Operand::Const(ConstValue::U64(0)); 3] },
            span: sp(),
        });
        f.block_mut(b0).push(Statement::Assign { place: Place::local(r_tmp), rvalue: Rvalue::Borrow { mutable: true, place: Place::local(tmp) }, span: sp() });
        f.block_mut(b0).set_term(Terminator::Call {
            callee: Operand::FuncRef(ch_recv_wait),
            args: vec![Operand::copy_local(ch), Operand::copy_local(dl), Operand::copy_local(r_tmp)],
            dst: Some(Place::local(rc)),
            next: b1,
            span: sp(),
        });
        if do_trap {
            f.block_mut(b1).set_term(Terminator::Trap { code: TrapCode::DivideByZero, span: sp() });
        } else {
            f.block_mut(b1).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(42)), span: sp() });
        }
        m.add_function(f)
    };
    let killer_rc = make_killer(&mut m, "killer_rc", false);
    let killer_trap = make_killer(&mut m, "killer_trap", true);

    let sp_send_closed = add_intr(&mut m, "sp_send_closed", vec![("s", Type::U64), ("c", Type::U64)], Type::U64, MirIntrinsic::TaskSpawn { task_fn: send_closed, on_cancel: None, discard: None });
    let sp_closer = add_intr(&mut m, "sp_closer", vec![("s", Type::U64), ("c", Type::U64)], Type::U64, MirIntrinsic::TaskSpawn { task_fn: closer, on_cancel: None, discard: None });
    let sp_tsend = add_intr(&mut m, "sp_tsend", vec![("s", Type::U64), ("c", Type::U64)], Type::U64, MirIntrinsic::TaskSpawn { task_fn: timeout_send, on_cancel: None, discard: None });
    let sp_trecv = add_intr(&mut m, "sp_trecv", vec![("s", Type::U64), ("c", Type::U64)], Type::U64, MirIntrinsic::TaskSpawn { task_fn: timeout_recv, on_cancel: None, discard: None });
    let sp_frecv = add_intr(&mut m, "sp_frecv", vec![("s", Type::U64), ("c", Type::U64)], Type::U64, MirIntrinsic::TaskSpawn { task_fn: chain_forever_recv, on_cancel: None, discard: None });
    let sp_fsend = add_intr(&mut m, "sp_fsend", vec![("s", Type::U64), ("c", Type::U64)], Type::U64, MirIntrinsic::TaskSpawn { task_fn: chain_forever_send, on_cancel: None, discard: None });
    let sp_krc = add_intr(&mut m, "sp_krc", vec![("s", Type::U64), ("c", Type::U64)], Type::U64, MirIntrinsic::TaskSpawn { task_fn: killer_rc, on_cancel: None, discard: None });
    let sp_ktrap = add_intr(&mut m, "sp_ktrap", vec![("s", Type::U64), ("c", Type::U64)], Type::U64, MirIntrinsic::TaskSpawn { task_fn: killer_trap, on_cancel: None, discard: None });

    let run = {
        let mut f = Function::new("run_cases", Type::I32, sp());
        f.is_pub = true;
        let dl_ns = f.add_param("dl_ns", Type::U64, false, sp());
        let ch_full = f.add_local("ch_full", Type::U64, false, sp());
        let ch_empty = f.add_local("ch_empty", Type::U64, false, sp());
        let ch_cancel_full = f.add_local("ch_cancel_full", Type::U64, false, sp());
        let ch_cancel_empty = f.add_local("ch_cancel_empty", Type::U64, false, sp());
        let ch_to_full = f.add_local("ch_to_full", Type::U64, false, sp());
        let fill = f.add_local("fill", triple_ty.clone(), false, sp());
        let ok = f.add_local("ok", Type::Bool, false, sp());
        let sc1 = f.add_local("sc1", Type::U64, false, sp());
        let sc2 = f.add_local("sc2", Type::U64, false, sp());
        let sc3 = f.add_local("sc3", Type::U64, false, sp());
        let sc4 = f.add_local("sc4", Type::U64, false, sp());
        let tid = f.add_local("tid", Type::U64, false, sp());
        let rc = f.add_local("rc", Type::I32, false, sp());
        let sw = f.add_local("sw", Type::U64, false, sp());
        let rw = f.add_local("rw", Type::U64, false, sp());
        let blks: Vec<_> = (0..45).map(|_| f.add_block()).collect();
        let mut bi = 0usize;
        let call = |f: &mut Function, bi: &mut usize, callee, args, dst| {
            let cur = blks[*bi];
            *bi += 1;
            let nxt = blks[*bi];
            f.block_mut(cur).set_term(Terminator::Call { callee: Operand::FuncRef(callee), args, dst, next: nxt, span: sp() });
        };

        f.block_mut(blks[bi]).push(Statement::Assign {
            place: Place::local(fill),
            rvalue: Rvalue::Aggregate { kind: AggregateKind::Struct(triple_sid), operands: vec![Operand::Const(ConstValue::U64(1)); 3] },
            span: sp(),
        });
        call(&mut f, &mut bi, ch_new, vec![Operand::Const(ConstValue::U64(1))], Some(Place::local(ch_full)));
        call(&mut f, &mut bi, ch_send, vec![Operand::copy_local(ch_full), Operand::copy_local(fill)], Some(Place::local(ok)));
        call(&mut f, &mut bi, ch_new, vec![Operand::Const(ConstValue::U64(1))], Some(Place::local(ch_empty)));
        call(&mut f, &mut bi, ch_new, vec![Operand::Const(ConstValue::U64(1))], Some(Place::local(ch_to_full)));
        call(&mut f, &mut bi, ch_send, vec![Operand::copy_local(ch_to_full), Operand::copy_local(fill)], Some(Place::local(ok)));
        call(&mut f, &mut bi, ch_new, vec![Operand::Const(ConstValue::U64(1))], Some(Place::local(ch_cancel_full)));
        call(&mut f, &mut bi, ch_send, vec![Operand::copy_local(ch_cancel_full), Operand::copy_local(fill)], Some(Place::local(ok)));
        call(&mut f, &mut bi, ch_new, vec![Operand::Const(ConstValue::U64(1))], Some(Place::local(ch_cancel_empty)));

        // Scope 1: close while parked on ChanSendWait.
        call(&mut f, &mut bi, sc_new, vec![], Some(Place::local(sc1)));
        let p_close = f.add_local("p_close", Type::U64, false, sp());
        let sh = f.add_local("sh", Type::U64, false, sp());
        f.block_mut(blks[bi]).push(Statement::Assign { place: Place::local(sh), rvalue: Rvalue::BinaryOp { op: BinOp::Shl, lhs: Operand::copy_local(ch_empty), rhs: Operand::Const(ConstValue::U32(16)) }, span: sp() });
        f.block_mut(blks[bi]).push(Statement::Assign { place: Place::local(p_close), rvalue: Rvalue::BinaryOp { op: BinOp::BitOr, lhs: Operand::copy_local(ch_full), rhs: Operand::copy_local(sh) }, span: sp() });
        call(&mut f, &mut bi, sp_send_closed, vec![Operand::copy_local(sc1), Operand::copy_local(ch_full)], Some(Place::local(tid)));
        call(&mut f, &mut bi, sp_closer, vec![Operand::copy_local(sc1), Operand::copy_local(p_close)], Some(Place::local(tid)));
        call(&mut f, &mut bi, sc_join, vec![Operand::copy_local(sc1)], Some(Place::local(rc)));
        assert_eq_i32(&mut f, blks[bi], Operand::copy_local(rc), Operand::Const(ConstValue::I32(0)));

        // Scope 2: timeout on both ChanSendWait and ChanRecvWait (pack dl << 16 | ch).
        let p_ts = f.add_local("p_ts", Type::U64, false, sp());
        let p_tr = f.add_local("p_tr", Type::U64, false, sp());
        let dl_sh = f.add_local("dl_sh", Type::U64, false, sp());
        f.block_mut(blks[bi]).push(Statement::Assign { place: Place::local(dl_sh), rvalue: Rvalue::BinaryOp { op: BinOp::Shl, lhs: Operand::copy_local(dl_ns), rhs: Operand::Const(ConstValue::U32(16)) }, span: sp() });
        f.block_mut(blks[bi]).push(Statement::Assign { place: Place::local(p_ts), rvalue: Rvalue::BinaryOp { op: BinOp::BitOr, lhs: Operand::copy_local(ch_to_full), rhs: Operand::copy_local(dl_sh) }, span: sp() });
        f.block_mut(blks[bi]).push(Statement::Assign { place: Place::local(p_tr), rvalue: Rvalue::BinaryOp { op: BinOp::BitOr, lhs: Operand::copy_local(ch_empty), rhs: Operand::copy_local(dl_sh) }, span: sp() });
        call(&mut f, &mut bi, sc_new, vec![], Some(Place::local(sc2)));
        call(&mut f, &mut bi, sp_tsend, vec![Operand::copy_local(sc2), Operand::copy_local(p_ts)], Some(Place::local(tid)));
        call(&mut f, &mut bi, sp_trecv, vec![Operand::copy_local(sc2), Operand::copy_local(p_tr)], Some(Place::local(tid)));
        call(&mut f, &mut bi, sc_join, vec![Operand::copy_local(sc2)], Some(Place::local(rc)));
        assert_eq_i32(&mut f, blks[bi], Operand::copy_local(rc), Operand::Const(ConstValue::I32(0)));

        // Scope 3: cancel mid-chain via sibling non-zero return 42.
        let p_kill = f.add_local("p_kill", Type::U64, false, sp());
        f.block_mut(blks[bi]).push(Statement::Assign { place: Place::local(p_kill), rvalue: Rvalue::BinaryOp { op: BinOp::BitOr, lhs: Operand::copy_local(ch_cancel_empty), rhs: Operand::copy_local(dl_sh) }, span: sp() });
        call(&mut f, &mut bi, sc_new, vec![], Some(Place::local(sc3)));
        call(&mut f, &mut bi, sp_frecv, vec![Operand::copy_local(sc3), Operand::copy_local(ch_cancel_empty)], Some(Place::local(tid)));
        call(&mut f, &mut bi, sp_fsend, vec![Operand::copy_local(sc3), Operand::copy_local(ch_cancel_full)], Some(Place::local(tid)));
        call(&mut f, &mut bi, sp_krc, vec![Operand::copy_local(sc3), Operand::copy_local(p_kill)], Some(Place::local(tid)));
        call(&mut f, &mut bi, sc_join, vec![Operand::copy_local(sc3)], Some(Place::local(rc)));
        assert_eq_i32(&mut f, blks[bi], Operand::copy_local(rc), Operand::Const(ConstValue::I32(42)));

        // Verify zero leaked waiters on both channels after cancellation.
        call(&mut f, &mut bi, ch_stat, vec![Operand::copy_local(ch_cancel_full), Operand::Const(ConstValue::U64(3))], Some(Place::local(sw)));
        assert_eq_u64(&mut f, blks[bi], Operand::copy_local(sw), Operand::Const(ConstValue::U64(0)));
        call(&mut f, &mut bi, ch_stat, vec![Operand::copy_local(ch_cancel_empty), Operand::Const(ConstValue::U64(4))], Some(Place::local(rw)));
        assert_eq_u64(&mut f, blks[bi], Operand::copy_local(rw), Operand::Const(ConstValue::U64(0)));

        // Scope 4: cancel mid-chain via sibling TrapCode::DivideByZero.
        call(&mut f, &mut bi, sc_new, vec![], Some(Place::local(sc4)));
        call(&mut f, &mut bi, sp_frecv, vec![Operand::copy_local(sc4), Operand::copy_local(ch_cancel_empty)], Some(Place::local(tid)));
        call(&mut f, &mut bi, sp_fsend, vec![Operand::copy_local(sc4), Operand::copy_local(ch_cancel_full)], Some(Place::local(tid)));
        call(&mut f, &mut bi, sp_ktrap, vec![Operand::copy_local(sc4), Operand::copy_local(p_kill)], Some(Place::local(tid)));
        call(&mut f, &mut bi, sc_join, vec![Operand::copy_local(sc4)], Some(Place::local(rc)));
        assert_eq_i32(&mut f, blks[bi], Operand::copy_local(rc), Operand::Const(ConstValue::I32(TrapCode::DivideByZero as i32)));

        call(&mut f, &mut bi, ch_stat, vec![Operand::copy_local(ch_cancel_full), Operand::Const(ConstValue::U64(3))], Some(Place::local(sw)));
        assert_eq_u64(&mut f, blks[bi], Operand::copy_local(sw), Operand::Const(ConstValue::U64(0)));
        call(&mut f, &mut bi, ch_stat, vec![Operand::copy_local(ch_cancel_empty), Operand::Const(ConstValue::U64(4))], Some(Place::local(rw)));
        assert_eq_u64(&mut f, blks[bi], Operand::copy_local(rw), Operand::Const(ConstValue::U64(0)));

        call(&mut f, &mut bi, ch_drop, vec![Operand::copy_local(ch_full)], None);
        call(&mut f, &mut bi, ch_drop, vec![Operand::copy_local(ch_empty)], None);
        call(&mut f, &mut bi, ch_drop, vec![Operand::copy_local(ch_to_full)], None);
        call(&mut f, &mut bi, ch_drop, vec![Operand::copy_local(ch_cancel_full)], None);
        call(&mut f, &mut bi, ch_drop, vec![Operand::copy_local(ch_cancel_empty)], None);
        f.block_mut(blks[bi]).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp() });
        for spare in &blks[bi + 1..] {
            f.block_mut(*spare).set_term(Terminator::Unreachable { span: sp() });
        }
        m.add_function(f)
    };
    m.entry_points = vec![run];
    verify_module(&m).expect("verify close/timeout/cancel module");

    let mut jit = LiveSession::new(
        m,
        JitOptions {
            verify_mode: VerifyMode::Structural,
            verify_memory: false,
            ..JitOptions::default()
        },
    )
    .expect("compile close/timeout/cancel jit");
    let dl = monotonic_now_ns() + 25_000_000;
    assert_eq!(
        jit.call_by_name("run_cases", vec![Value::U64(dl)]).expect("run_cases"),
        Value::I32(0)
    );
    assert_eq!(jit.coro_spawned_count(), 10, "expected 10 coroutines across 4 scopes");
    assert_eq!(jit.fiber_spawned_count(), 0, "no OS fibers should be spawned");
    assert_eq!(jit.coro_live_frame_bytes(), 0, "zero leaked coroutine frame bytes");
    assert_eq!(jit.alloc_count(), jit.free_count(), "alloc/free mismatch");
}

#[test]
fn parked_host_live_table_and_rejected_table_send_wait_reattach() {
    let mut m = Module::new("s04_adv_table_host_recycle");
    let elem_id = m.add_table_type("U64Row", Type::U64);
    let table_id = m.add_table("Rows", elem_id);
    let tbl_ty = Type::Table(elem_id);
    let hdl_ty = Type::Handle(table_id);
    let ref_mut_tbl = Type::Ref {
        mutable: true,
        inner: Box::new(tbl_ty.clone()),
    };
    let ref_mut_u64 = Type::Ref {
        mutable: true,
        inner: Box::new(Type::U64),
    };

    let ch_u_new = add_intr(&mut m, "ch_u_new", vec![("cap", Type::U64)], Type::U64, MirIntrinsic::ChanNew { elem_ty: Type::U64 });
    let ch_u_send = add_intr(&mut m, "ch_u_send", vec![("h", Type::U64), ("v", Type::U64)], Type::Bool, MirIntrinsic::ChanSend { elem_ty: Type::U64 });
    let ch_u_recv_wait = add_intr(&mut m, "ch_u_recv_wait", vec![("h", Type::U64), ("dl", Type::U64), ("o", ref_mut_u64.clone())], Type::I32, MirIntrinsic::ChanRecvWait { elem_ty: Type::U64 });
    let ch_t_new = add_intr(&mut m, "ch_t_new", vec![("cap", Type::U64)], Type::U64, MirIntrinsic::ChanNew { elem_ty: tbl_ty.clone() });
    let ch_t_send = add_intr(&mut m, "ch_t_send", vec![("h", Type::U64), ("v", tbl_ty.clone())], Type::Bool, MirIntrinsic::ChanSend { elem_ty: tbl_ty.clone() });
    let ch_t_recv = add_intr(&mut m, "ch_t_recv", vec![("h", Type::U64), ("o", ref_mut_tbl.clone())], Type::Bool, MirIntrinsic::ChanRecv { elem_ty: tbl_ty.clone() });
    let ch_t_send_wait = add_intr(&mut m, "ch_t_send_wait", vec![("h", Type::U64), ("v", tbl_ty.clone()), ("dl", Type::U64), ("rej", ref_mut_tbl.clone())], Type::I32, MirIntrinsic::ChanSendWait { elem_ty: tbl_ty.clone() });
    let ch_close = add_intr(&mut m, "ch_close", vec![("h", Type::U64)], Type::Unit, MirIntrinsic::ChanClose);
    let ch_stat = add_intr(&mut m, "ch_stat", vec![("h", Type::U64), ("f", Type::U64)], Type::U64, MirIntrinsic::ChanStat);
    let ch_drop = add_intr(&mut m, "ch_drop", vec![("h", Type::U64)], Type::Unit, MirIntrinsic::ChanDrop);
    let au_new = add_intr(&mut m, "au_new", vec![("init", Type::U64)], Type::U64, MirIntrinsic::AtomicU64New);
    let au_add = add_intr(&mut m, "au_add", vec![("h", Type::U64), ("d", Type::U64)], Type::U64, MirIntrinsic::AtomicU64FetchAdd);
    let au_load = add_intr(&mut m, "au_load", vec![("h", Type::U64)], Type::U64, MirIntrinsic::AtomicU64Load);
    let au_drop = add_intr(&mut m, "au_drop", vec![("h", Type::U64)], Type::Unit, MirIntrinsic::AtomicU64Drop);
    let sc_new = add_intr(&mut m, "sc_new", vec![], Type::U64, MirIntrinsic::TaskScopeNew);
    let sc_join = add_intr(&mut m, "sc_join", vec![("s", Type::U64)], Type::I32, MirIntrinsic::TaskScopeJoin);

    // Holds a live Table across ChanRecvWait -> non-recyclable parked_host!
    let live_tbl_coro = {
        let mut f = Function::new("live_tbl_coro", Type::I32, sp());
        let packed = f.add_param("packed", Type::U64, false, sp());
        let ch_u = f.add_local("ch_u", Type::U64, false, sp());
        let acc = f.add_local("acc", Type::U64, false, sp());
        let tbl = f.add_local("tbl", tbl_ty.clone(), true, sp());
        let hdl = f.add_local("hdl", hdl_ty.clone(), false, sp());
        let rx = f.add_local("rx", Type::U64, true, sp());
        let r_rx = f.add_local("r_rx", ref_mut_u64.clone(), false, sp());
        let rc = f.add_local("rc", Type::I32, false, sp());
        let v0 = f.add_local("v0", Type::U64, false, sp());
        let v1 = f.add_local("v1", Type::U64, false, sp());
        let v2 = f.add_local("v2", Type::U64, false, sp());
        let s1 = f.add_local("s1", Type::U64, false, sp());
        let s2 = f.add_local("s2", Type::U64, false, sp());
        let old = f.add_local("old", Type::U64, false, sp());
        let b0 = f.add_block();
        let b1 = f.add_block();
        let b2 = f.add_block();
        unpack_slot(&mut f, b0, packed, 0, ch_u);
        unpack_slot(&mut f, b0, packed, 16, acc);
        f.block_mut(b0).push(Statement::Assign { place: Place::local(tbl), rvalue: Rvalue::TableNew { table_id, capacity: Operand::Const(ConstValue::U32(4)) }, span: sp() });
        f.block_mut(b0).push(Statement::Assign { place: Place::local(hdl), rvalue: Rvalue::TableInsert { table: Place::local(tbl), value: Operand::Const(ConstValue::U64(11)) }, span: sp() });
        f.block_mut(b0).push(Statement::Assign { place: Place::local(hdl), rvalue: Rvalue::TableInsert { table: Place::local(tbl), value: Operand::Const(ConstValue::U64(22)) }, span: sp() });
        f.block_mut(b0).push(Statement::Assign { place: Place::local(hdl), rvalue: Rvalue::TableInsert { table: Place::local(tbl), value: Operand::Const(ConstValue::U64(33)) }, span: sp() });
        f.block_mut(b0).push(Statement::Assign { place: Place::local(rx), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))), span: sp() });
        f.block_mut(b0).push(Statement::Assign { place: Place::local(r_rx), rvalue: Rvalue::Borrow { mutable: true, place: Place::local(rx) }, span: sp() });
        f.block_mut(b0).set_term(Terminator::Call {
            callee: Operand::FuncRef(ch_u_recv_wait),
            args: vec![Operand::copy_local(ch_u), Operand::Const(ConstValue::U64(u64::MAX)), Operand::copy_local(r_rx)],
            dst: Some(Place::local(rc)),
            next: b1,
            span: sp(),
        });
        assert_eq_i32(&mut f, b1, Operand::copy_local(rc), Operand::Const(ConstValue::I32(1)));
        f.block_mut(b1).push(Statement::Assign { place: Place::local(v0), rvalue: Rvalue::TableGetAt { table: Place::local(tbl), dense_index: Operand::Const(ConstValue::U32(0)) }, span: sp() });
        f.block_mut(b1).push(Statement::Assign { place: Place::local(v1), rvalue: Rvalue::TableGetAt { table: Place::local(tbl), dense_index: Operand::Const(ConstValue::U32(1)) }, span: sp() });
        f.block_mut(b1).push(Statement::Assign { place: Place::local(v2), rvalue: Rvalue::TableGetAt { table: Place::local(tbl), dense_index: Operand::Const(ConstValue::U32(2)) }, span: sp() });
        assert_eq_u64(&mut f, b1, Operand::copy_local(v0), Operand::Const(ConstValue::U64(11)));
        assert_eq_u64(&mut f, b1, Operand::copy_local(v1), Operand::Const(ConstValue::U64(22)));
        assert_eq_u64(&mut f, b1, Operand::copy_local(v2), Operand::Const(ConstValue::U64(33)));
        f.block_mut(b1).push(Statement::Assign { place: Place::local(s1), rvalue: Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(v0), rhs: Operand::copy_local(v1) }, span: sp() });
        f.block_mut(b1).push(Statement::Assign { place: Place::local(s2), rvalue: Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(s1), rhs: Operand::copy_local(v2) }, span: sp() });
        f.block_mut(b1).push(Statement::Assign { place: Place::local(s2), rvalue: Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(s2), rhs: Operand::copy_local(rx) }, span: sp() });
        f.block_mut(b1).push(Statement::Drop { place: Place::local(tbl), span: sp() });
        f.block_mut(b1).set_term(Terminator::Call {
            callee: Operand::FuncRef(au_add),
            args: vec![Operand::copy_local(acc), Operand::copy_local(s2)],
            dst: Some(Place::local(old)),
            next: b2,
            span: sp(),
        });
        f.block_mut(b2).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp() });
        m.add_function(f)
    };

    // Detaches Table into ChanSendWait on full cap=1 channel (host becomes recyclable!),
    // parks, then resumes after channel close and receives reattached Table in rej_out!
    let send_tbl_closed = {
        let mut f = Function::new("send_tbl_closed", Type::I32, sp());
        let packed = f.add_param("packed", Type::U64, false, sp());
        let ch_t = f.add_local("ch_t", Type::U64, false, sp());
        let acc = f.add_local("acc", Type::U64, false, sp());
        let tbl = f.add_local("tbl", tbl_ty.clone(), true, sp());
        let rej = f.add_local("rej", tbl_ty.clone(), true, sp());
        let r_rej = f.add_local("r_rej", ref_mut_tbl.clone(), false, sp());
        let hdl = f.add_local("hdl", hdl_ty.clone(), false, sp());
        let rc = f.add_local("rc", Type::I32, false, sp());
        let v0 = f.add_local("v0", Type::U64, false, sp());
        let v1 = f.add_local("v1", Type::U64, false, sp());
        let v2 = f.add_local("v2", Type::U64, false, sp());
        let s1 = f.add_local("s1", Type::U64, false, sp());
        let s2 = f.add_local("s2", Type::U64, false, sp());
        let old = f.add_local("old", Type::U64, false, sp());
        let b0 = f.add_block();
        let b1 = f.add_block();
        let b2 = f.add_block();
        unpack_slot(&mut f, b0, packed, 0, ch_t);
        unpack_slot(&mut f, b0, packed, 16, acc);
        f.block_mut(b0).push(Statement::Assign { place: Place::local(tbl), rvalue: Rvalue::TableNew { table_id, capacity: Operand::Const(ConstValue::U32(4)) }, span: sp() });
        f.block_mut(b0).push(Statement::Assign { place: Place::local(hdl), rvalue: Rvalue::TableInsert { table: Place::local(tbl), value: Operand::Const(ConstValue::U64(101)) }, span: sp() });
        f.block_mut(b0).push(Statement::Assign { place: Place::local(hdl), rvalue: Rvalue::TableInsert { table: Place::local(tbl), value: Operand::Const(ConstValue::U64(202)) }, span: sp() });
        f.block_mut(b0).push(Statement::Assign { place: Place::local(hdl), rvalue: Rvalue::TableInsert { table: Place::local(tbl), value: Operand::Const(ConstValue::U64(303)) }, span: sp() });
        f.block_mut(b0).push(Statement::Assign { place: Place::local(rej), rvalue: Rvalue::TableNew { table_id, capacity: Operand::Const(ConstValue::U32(0)) }, span: sp() });
        f.block_mut(b0).push(Statement::Assign { place: Place::local(r_rej), rvalue: Rvalue::Borrow { mutable: true, place: Place::local(rej) }, span: sp() });
        f.block_mut(b0).set_term(Terminator::Call {
            callee: Operand::FuncRef(ch_t_send_wait),
            args: vec![Operand::copy_local(ch_t), Operand::move_local(tbl), Operand::Const(ConstValue::U64(u64::MAX)), Operand::copy_local(r_rej)],
            dst: Some(Place::local(rc)),
            next: b1,
            span: sp(),
        });
        assert_eq_i32(&mut f, b1, Operand::copy_local(rc), Operand::Const(ConstValue::I32(-1)));
        f.block_mut(b1).push(Statement::Assign { place: Place::local(v0), rvalue: Rvalue::TableGetAt { table: Place::local(rej), dense_index: Operand::Const(ConstValue::U32(0)) }, span: sp() });
        f.block_mut(b1).push(Statement::Assign { place: Place::local(v1), rvalue: Rvalue::TableGetAt { table: Place::local(rej), dense_index: Operand::Const(ConstValue::U32(1)) }, span: sp() });
        f.block_mut(b1).push(Statement::Assign { place: Place::local(v2), rvalue: Rvalue::TableGetAt { table: Place::local(rej), dense_index: Operand::Const(ConstValue::U32(2)) }, span: sp() });
        assert_eq_u64(&mut f, b1, Operand::copy_local(v0), Operand::Const(ConstValue::U64(101)));
        assert_eq_u64(&mut f, b1, Operand::copy_local(v1), Operand::Const(ConstValue::U64(202)));
        assert_eq_u64(&mut f, b1, Operand::copy_local(v2), Operand::Const(ConstValue::U64(303)));
        f.block_mut(b1).push(Statement::Assign { place: Place::local(s1), rvalue: Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(v0), rhs: Operand::copy_local(v1) }, span: sp() });
        f.block_mut(b1).push(Statement::Assign { place: Place::local(s2), rvalue: Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(s1), rhs: Operand::copy_local(v2) }, span: sp() });
        f.block_mut(b1).push(Statement::Drop { place: Place::local(rej), span: sp() });
        f.block_mut(b1).set_term(Terminator::Call {
            callee: Operand::FuncRef(au_add),
            args: vec![Operand::copy_local(acc), Operand::copy_local(s2)],
            dst: Some(Place::local(old)),
            next: b2,
            span: sp(),
        });
        f.block_mut(b2).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp() });
        m.add_function(f)
    };

    // Recyclable sibling that holds zero buffers across suspend and triggers close once waiters ready.
    let driver_coro = {
        let mut f = Function::new("driver_coro", Type::I32, sp());
        let packed = f.add_param("packed", Type::U64, false, sp());
        let ch_u = f.add_local("ch_u", Type::U64, false, sp());
        let ch_t = f.add_local("ch_t", Type::U64, false, sp());
        let yield_ch = f.add_local("yield_ch", Type::U64, false, sp());
        let sw = f.add_local("sw", Type::U64, false, sp());
        let rw = f.add_local("rw", Type::U64, false, sp());
        let ok_s = f.add_local("ok_s", Type::Bool, false, sp());
        let ok_r = f.add_local("ok_r", Type::Bool, false, sp());
        let ready = f.add_local("ready", Type::Bool, false, sp());
        let tmp = f.add_local("tmp", Type::U64, true, sp());
        let r_tmp = f.add_local("r_tmp", ref_mut_u64.clone(), false, sp());
        let rc = f.add_local("rc", Type::I32, false, sp());
        let b0 = f.add_block();
        let bp1 = f.add_block();
        let bp2 = f.add_block();
        let bchk = f.add_block();
        let bw = f.add_block();
        let bgo1 = f.add_block();
        let bgo2 = f.add_block();
        let bgo3 = f.add_block();
        let bgo4 = f.add_block();
        let bx = f.add_block();
        unpack_slot(&mut f, b0, packed, 0, ch_u);
        unpack_slot(&mut f, b0, packed, 16, ch_t);
        unpack_slot(&mut f, b0, packed, 32, yield_ch);
        f.block_mut(b0).set_term(Terminator::Goto(bp1));
        f.block_mut(bp1).set_term(Terminator::Call {
            callee: Operand::FuncRef(ch_stat),
            args: vec![Operand::copy_local(ch_t), Operand::Const(ConstValue::U64(3))],
            dst: Some(Place::local(sw)),
            next: bp2,
            span: sp(),
        });
        f.block_mut(bp2).set_term(Terminator::Call {
            callee: Operand::FuncRef(ch_stat),
            args: vec![Operand::copy_local(ch_u), Operand::Const(ConstValue::U64(4))],
            dst: Some(Place::local(rw)),
            next: bchk,
            span: sp(),
        });
        let bchk2 = f.add_block();
        f.block_mut(bchk).push(Statement::Assign { place: Place::local(ok_s), rvalue: Rvalue::BinaryOp { op: BinOp::Ge, lhs: Operand::copy_local(sw), rhs: Operand::Const(ConstValue::U64(1)) }, span: sp() });
        f.block_mut(bchk).push(Statement::Assign { place: Place::local(ok_r), rvalue: Rvalue::BinaryOp { op: BinOp::Ge, lhs: Operand::copy_local(rw), rhs: Operand::Const(ConstValue::U64(2)) }, span: sp() });
        let _ = ready;
        f.block_mut(bchk).set_term(Terminator::Branch { cond: Operand::copy_local(ok_s), then_block: bchk2, else_block: bw, span: sp() });
        f.block_mut(bchk2).set_term(Terminator::Branch { cond: Operand::copy_local(ok_r), then_block: bgo1, else_block: bw, span: sp() });
        f.block_mut(bw).push(Statement::Assign { place: Place::local(tmp), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))), span: sp() });
        f.block_mut(bw).push(Statement::Assign { place: Place::local(r_tmp), rvalue: Rvalue::Borrow { mutable: true, place: Place::local(tmp) }, span: sp() });
        f.block_mut(bw).set_term(Terminator::Call {
            callee: Operand::FuncRef(ch_u_recv_wait),
            args: vec![Operand::copy_local(yield_ch), Operand::Const(ConstValue::U64(1)), Operand::copy_local(r_tmp)],
            dst: Some(Place::local(rc)),
            next: bp1,
            span: sp(),
        });
        let sent_ok = f.add_local("sent_ok", Type::Bool, false, sp());
        f.block_mut(bgo1).set_term(Terminator::Call {
            callee: Operand::FuncRef(ch_u_send),
            args: vec![Operand::copy_local(ch_u), Operand::Const(ConstValue::U64(1000))],
            dst: Some(Place::local(sent_ok)),
            next: bgo2,
            span: sp(),
        });
        f.block_mut(bgo2).set_term(Terminator::Call {
            callee: Operand::FuncRef(ch_u_send),
            args: vec![Operand::copy_local(ch_u), Operand::Const(ConstValue::U64(2000))],
            dst: Some(Place::local(sent_ok)),
            next: bgo3,
            span: sp(),
        });
        f.block_mut(bgo3).set_term(Terminator::Call {
            callee: Operand::FuncRef(ch_close),
            args: vec![Operand::copy_local(ch_t)],
            dst: None,
            next: bgo4,
            span: sp(),
        });
        f.block_mut(bgo4).set_term(Terminator::Goto(bx));
        f.block_mut(bx).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp() });
        m.add_function(f)
    };

    let sp_live = add_intr(&mut m, "sp_live", vec![("s", Type::U64), ("c", Type::U64)], Type::U64, MirIntrinsic::TaskSpawn { task_fn: live_tbl_coro, on_cancel: None, discard: None });
    let sp_send = add_intr(&mut m, "sp_send", vec![("s", Type::U64), ("c", Type::U64)], Type::U64, MirIntrinsic::TaskSpawn { task_fn: send_tbl_closed, on_cancel: None, discard: None });
    let sp_drv = add_intr(&mut m, "sp_drv", vec![("s", Type::U64), ("c", Type::U64)], Type::U64, MirIntrinsic::TaskSpawn { task_fn: driver_coro, on_cancel: None, discard: None });

    let run = {
        let mut f = Function::new("run_tbl", Type::U64, sp());
        f.is_pub = true;
        let ch_u = f.add_local("ch_u", Type::U64, false, sp());
        let ch_t = f.add_local("ch_t", Type::U64, false, sp());
        let yield_ch = f.add_local("yield_ch", Type::U64, false, sp());
        let acc = f.add_local("acc", Type::U64, false, sp());
        let filler = f.add_local("filler", tbl_ty.clone(), true, sp());
        let ok = f.add_local("ok", Type::Bool, false, sp());
        let sc = f.add_local("sc", Type::U64, false, sp());
        let tid = f.add_local("tid", Type::U64, false, sp());
        let jrc = f.add_local("jrc", Type::I32, false, sp());
        let out = f.add_local("out", Type::U64, false, sp());
        let drained = f.add_local("drained", tbl_ty.clone(), true, sp());
        let r_drained = f.add_local("r_drained", ref_mut_tbl.clone(), false, sp());
        let blks: Vec<_> = (0..24).map(|_| f.add_block()).collect();
        let mut bi = 0usize;
        let call = |f: &mut Function, bi: &mut usize, callee, args, dst| {
            let cur = blks[*bi];
            *bi += 1;
            let nxt = blks[*bi];
            f.block_mut(cur).set_term(Terminator::Call { callee: Operand::FuncRef(callee), args, dst, next: nxt, span: sp() });
        };
        call(&mut f, &mut bi, ch_u_new, vec![Operand::Const(ConstValue::U64(4))], Some(Place::local(ch_u)));
        call(&mut f, &mut bi, ch_u_new, vec![Operand::Const(ConstValue::U64(1))], Some(Place::local(yield_ch)));
        call(&mut f, &mut bi, ch_t_new, vec![Operand::Const(ConstValue::U64(1))], Some(Place::local(ch_t)));
        f.block_mut(blks[bi]).push(Statement::Assign { place: Place::local(filler), rvalue: Rvalue::TableNew { table_id, capacity: Operand::Const(ConstValue::U32(1)) }, span: sp() });
        call(&mut f, &mut bi, ch_t_send, vec![Operand::copy_local(ch_t), Operand::move_local(filler)], Some(Place::local(ok)));
        call(&mut f, &mut bi, au_new, vec![Operand::Const(ConstValue::U64(0))], Some(Place::local(acc)));
        call(&mut f, &mut bi, sc_new, vec![], Some(Place::local(sc)));

        let p_live = f.add_local("p_live", Type::U64, false, sp());
        let p_send = f.add_local("p_send", Type::U64, false, sp());
        let p_drv = f.add_local("p_drv", Type::U64, false, sp());
        let sh_acc = f.add_local("sh_acc", Type::U64, false, sp());
        let sh_t = f.add_local("sh_t", Type::U64, false, sp());
        let sh_y = f.add_local("sh_y", Type::U64, false, sp());
        let tmp = f.add_local("tmp", Type::U64, false, sp());
        let blk = f.block_mut(blks[bi]);
        blk.push(Statement::Assign { place: Place::local(sh_acc), rvalue: Rvalue::BinaryOp { op: BinOp::Shl, lhs: Operand::copy_local(acc), rhs: Operand::Const(ConstValue::U32(16)) }, span: sp() });
        blk.push(Statement::Assign { place: Place::local(p_live), rvalue: Rvalue::BinaryOp { op: BinOp::BitOr, lhs: Operand::copy_local(ch_u), rhs: Operand::copy_local(sh_acc) }, span: sp() });
        blk.push(Statement::Assign { place: Place::local(p_send), rvalue: Rvalue::BinaryOp { op: BinOp::BitOr, lhs: Operand::copy_local(ch_t), rhs: Operand::copy_local(sh_acc) }, span: sp() });
        blk.push(Statement::Assign { place: Place::local(sh_t), rvalue: Rvalue::BinaryOp { op: BinOp::Shl, lhs: Operand::copy_local(ch_t), rhs: Operand::Const(ConstValue::U32(16)) }, span: sp() });
        blk.push(Statement::Assign { place: Place::local(sh_y), rvalue: Rvalue::BinaryOp { op: BinOp::Shl, lhs: Operand::copy_local(yield_ch), rhs: Operand::Const(ConstValue::U32(32)) }, span: sp() });
        blk.push(Statement::Assign { place: Place::local(tmp), rvalue: Rvalue::BinaryOp { op: BinOp::BitOr, lhs: Operand::copy_local(ch_u), rhs: Operand::copy_local(sh_t) }, span: sp() });
        blk.push(Statement::Assign { place: Place::local(p_drv), rvalue: Rvalue::BinaryOp { op: BinOp::BitOr, lhs: Operand::copy_local(tmp), rhs: Operand::copy_local(sh_y) }, span: sp() });

        call(&mut f, &mut bi, sp_live, vec![Operand::copy_local(sc), Operand::copy_local(p_live)], Some(Place::local(tid)));
        call(&mut f, &mut bi, sp_live, vec![Operand::copy_local(sc), Operand::copy_local(p_live)], Some(Place::local(tid)));
        call(&mut f, &mut bi, sp_send, vec![Operand::copy_local(sc), Operand::copy_local(p_send)], Some(Place::local(tid)));
        call(&mut f, &mut bi, sp_drv, vec![Operand::copy_local(sc), Operand::copy_local(p_drv)], Some(Place::local(tid)));
        call(&mut f, &mut bi, sc_join, vec![Operand::copy_local(sc)], Some(Place::local(jrc)));
        assert_eq_i32(&mut f, blks[bi], Operand::copy_local(jrc), Operand::Const(ConstValue::I32(0)));
        call(&mut f, &mut bi, au_load, vec![Operand::copy_local(acc)], Some(Place::local(out)));
        // Drain and drop the pre-filled filler table so host alloc/free counts balance.
        f.block_mut(blks[bi]).push(Statement::Assign { place: Place::local(drained), rvalue: Rvalue::TableNew { table_id, capacity: Operand::Const(ConstValue::U32(0)) }, span: sp() });
        f.block_mut(blks[bi]).push(Statement::Assign { place: Place::local(r_drained), rvalue: Rvalue::Borrow { mutable: true, place: Place::local(drained) }, span: sp() });
        call(&mut f, &mut bi, ch_t_recv, vec![Operand::copy_local(ch_t), Operand::copy_local(r_drained)], Some(Place::local(ok)));
        f.block_mut(blks[bi]).push(Statement::Assert { cond: Operand::copy_local(ok), code: TrapCode::AssertFailed, span: sp() });
        f.block_mut(blks[bi]).push(Statement::Drop { place: Place::local(drained), span: sp() });
        call(&mut f, &mut bi, ch_drop, vec![Operand::copy_local(ch_u)], None);
        call(&mut f, &mut bi, ch_drop, vec![Operand::copy_local(ch_t)], None);
        call(&mut f, &mut bi, ch_drop, vec![Operand::copy_local(yield_ch)], None);
        call(&mut f, &mut bi, au_drop, vec![Operand::copy_local(acc)], None);
        f.block_mut(blks[bi]).set_term(Terminator::Return { value: Operand::copy_local(out), span: sp() });
        for spare in &blks[bi + 1..] {
            f.block_mut(*spare).set_term(Terminator::Unreachable { span: sp() });
        }
        m.add_function(f)
    };
    m.entry_points = vec![run];
    verify_module(&m).expect("verify table/host-recycle module");

    // Expected: 2 * (11+22+33) + (1000+2000) + (101+202+303) = 132 + 3000 + 606 = 3738.
    let mut jit = LiveSession::new(
        m,
        JitOptions {
            verify_mode: VerifyMode::Structural,
            verify_memory: false,
            ..JitOptions::default()
        },
    )
    .expect("compile table jit");
    assert_eq!(jit.call_by_name("run_tbl", vec![]).expect("run_tbl"), Value::U64(3738));
    assert_eq!(jit.coro_spawned_count(), 4);
    assert_eq!(jit.fiber_spawned_count(), 0);
    assert_eq!(jit.coro_live_frame_bytes(), 0);
    assert_eq!(jit.alloc_count(), jit.free_count());
}

#[test]
fn mixed_coro_and_fiber_fallbacks_plus_verify_memory() {
    let build = |discard_lock: bool| {
        let mut m = Module::new("s04_adv_fallbacks");
        let ch_new = add_intr(&mut m, "ch_new", vec![("cap", Type::U64)], Type::U64, MirIntrinsic::ChanNew { elem_ty: Type::U64 });
        let ch_send = add_intr(&mut m, "ch_send", vec![("h", Type::U64), ("v", Type::U64)], Type::Bool, MirIntrinsic::ChanSend { elem_ty: Type::U64 });
        let ch_recv_wait = add_intr(
            &mut m,
            "ch_recv_wait",
            vec![("h", Type::U64), ("dl", Type::U64), ("o", Type::Ref { mutable: true, inner: Box::new(Type::U64) })],
            Type::I32,
            MirIntrinsic::ChanRecvWait { elem_ty: Type::U64 },
        );
        let ch_select = add_intr(
            &mut m,
            "ch_select",
            vec![("hs", Type::Ref { mutable: false, inner: Box::new(Type::U64) }), ("n", Type::U64), ("dl", Type::U64)],
            Type::I32,
            MirIntrinsic::ChanSelectWait,
        );
        let ch_drop = add_intr(&mut m, "ch_drop", vec![("h", Type::U64)], Type::Unit, MirIntrinsic::ChanDrop);
        let lk_new = add_intr(&mut m, "lk_new", vec![("init", Type::U64)], Type::U64, MirIntrinsic::LockNew { elem_ty: Type::U64 });
        let lk_cb = {
            let mut f = Function::new("lk_cb", Type::U64, sp());
            let p = f.add_param("p", Type::Ref { mutable: true, inner: Box::new(Type::U64) }, true, sp());
            let d = f.add_param("d", Type::U64, false, sp());
            let v = f.add_local("v", Type::U64, false, sp());
            let bb = f.add_block();
            f.block_mut(bb).push(Statement::Assign { place: Place::local(v), rvalue: Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::Copy(Place::local(p).deref()), rhs: Operand::copy_local(d) }, span: sp() });
            f.block_mut(bb).push(Statement::Assign { place: Place::local(p).deref(), rvalue: Rvalue::Use(Operand::copy_local(v)), span: sp() });
            f.block_mut(bb).set_term(Terminator::Return { value: Operand::copy_local(v), span: sp() });
            m.add_function(f)
        };
        let lk_with = add_intr(&mut m, "lk_with", vec![("h", Type::U64), ("d", Type::U64)], Type::U64, MirIntrinsic::LockWith { elem_ty: Type::U64, callback: lk_cb });
        let lk_drop = add_intr(&mut m, "lk_drop", vec![("h", Type::U64)], Type::Unit, MirIntrinsic::LockDrop { elem_ty: Type::U64, drop_fn: None });
        let au_new = add_intr(&mut m, "au_new", vec![("init", Type::U64)], Type::U64, MirIntrinsic::AtomicU64New);
        let au_add = add_intr(&mut m, "au_add", vec![("h", Type::U64), ("d", Type::U64)], Type::U64, MirIntrinsic::AtomicU64FetchAdd);
        let au_load = add_intr(&mut m, "au_load", vec![("h", Type::U64)], Type::U64, MirIntrinsic::AtomicU64Load);
        let au_drop = add_intr(&mut m, "au_drop", vec![("h", Type::U64)], Type::Unit, MirIntrinsic::AtomicU64Drop);
        let sc_new = add_intr(&mut m, "sc_new", vec![], Type::U64, MirIntrinsic::TaskScopeNew);
        let sc_join = add_intr(&mut m, "sc_join", vec![("s", Type::U64)], Type::I32, MirIntrinsic::TaskScopeJoin);

        // Eligible coroutine root.
        let coro_ok = {
            let mut f = Function::new("coro_ok", Type::I32, sp());
            let packed = f.add_param("packed", Type::U64, false, sp());
            let ch = f.add_local("ch", Type::U64, false, sp());
            let acc = f.add_local("acc", Type::U64, false, sp());
            let rx = f.add_local("rx", Type::U64, true, sp());
            let r_rx = f.add_local("r_rx", Type::Ref { mutable: true, inner: Box::new(Type::U64) }, false, sp());
            let rc = f.add_local("rc", Type::I32, false, sp());
            let old = f.add_local("old", Type::U64, false, sp());
            let b0 = f.add_block();
            let b1 = f.add_block();
            let b2 = f.add_block();
            unpack_slot(&mut f, b0, packed, 0, ch);
            unpack_slot(&mut f, b0, packed, 16, acc);
            f.block_mut(b0).push(Statement::Assign { place: Place::local(rx), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))), span: sp() });
            f.block_mut(b0).push(Statement::Assign { place: Place::local(r_rx), rvalue: Rvalue::Borrow { mutable: true, place: Place::local(rx) }, span: sp() });
            f.block_mut(b0).set_term(Terminator::Call {
                callee: Operand::FuncRef(ch_recv_wait),
                args: vec![Operand::copy_local(ch), Operand::Const(ConstValue::U64(u64::MAX)), Operand::copy_local(r_rx)],
                dst: Some(Place::local(rc)),
                next: b1,
                span: sp(),
            });
            assert_eq_i32(&mut f, b1, Operand::copy_local(rc), Operand::Const(ConstValue::I32(1)));
            f.block_mut(b1).set_term(Terminator::Call {
                callee: Operand::FuncRef(au_add),
                args: vec![Operand::copy_local(acc), Operand::copy_local(rx)],
                dst: Some(Place::local(old)),
                next: b2,
                span: sp(),
            });
            f.block_mut(b2).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp() });
            m.add_function(f)
        };

        // Fallback 1: ChanSelectWait disqualifies coroutine lowering.
        let fiber_sel = {
            let mut f = Function::new("fiber_sel", Type::I32, sp());
            let packed = f.add_param("packed", Type::U64, false, sp());
            let ch = f.add_local("ch", Type::U64, true, sp());
            let acc = f.add_local("acc", Type::U64, false, sp());
            let r_ch = f.add_local("r_ch", Type::Ref { mutable: false, inner: Box::new(Type::U64) }, false, sp());
            let idx = f.add_local("idx", Type::I32, false, sp());
            let old = f.add_local("old", Type::U64, false, sp());
            let b0 = f.add_block();
            let b1 = f.add_block();
            let b2 = f.add_block();
            unpack_slot(&mut f, b0, packed, 0, ch);
            unpack_slot(&mut f, b0, packed, 16, acc);
            f.block_mut(b0).push(Statement::Assign { place: Place::local(r_ch), rvalue: Rvalue::Borrow { mutable: false, place: Place::local(ch) }, span: sp() });
            f.block_mut(b0).set_term(Terminator::Call {
                callee: Operand::FuncRef(ch_select),
                args: vec![Operand::copy_local(r_ch), Operand::Const(ConstValue::U64(1)), Operand::Const(ConstValue::U64(1))],
                dst: Some(Place::local(idx)),
                next: b1,
                span: sp(),
            });
            f.block_mut(b1).set_term(Terminator::Call {
                callee: Operand::FuncRef(au_add),
                args: vec![Operand::copy_local(acc), Operand::Const(ConstValue::U64(100))],
                dst: Some(Place::local(old)),
                next: b2,
                span: sp(),
            });
            f.block_mut(b2).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp() });
            m.add_function(f)
        };

        // A plain LockWith parks on the ticket. A discard hook still requires a fiber.
        let fiber_lock = {
            let mut f = Function::new("fiber_lock", Type::I32, sp());
            let packed = f.add_param("packed", Type::U64, false, sp());
            let lk = f.add_local("lk", Type::U64, false, sp());
            let acc = f.add_local("acc", Type::U64, false, sp());
            let lv = f.add_local("lv", Type::U64, false, sp());
            let old = f.add_local("old", Type::U64, false, sp());
            let b0 = f.add_block();
            let b1 = f.add_block();
            let b2 = f.add_block();
            unpack_slot(&mut f, b0, packed, 0, lk);
            unpack_slot(&mut f, b0, packed, 16, acc);
            f.block_mut(b0).set_term(Terminator::Call {
                callee: Operand::FuncRef(lk_with),
                args: vec![Operand::copy_local(lk), Operand::Const(ConstValue::U64(20))],
                dst: Some(Place::local(lv)),
                next: b1,
                span: sp(),
            });
            f.block_mut(b1).set_term(Terminator::Call {
                callee: Operand::FuncRef(au_add),
                args: vec![Operand::copy_local(acc), Operand::copy_local(lv)],
                dst: Some(Place::local(old)),
                next: b2,
                span: sp(),
            });
            f.block_mut(b2).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp() });
            m.add_function(f)
        };

        // A discard hook leaves a pollable worker eligible for a compact frame.
        let discard_fn = {
            let mut f = Function::new("discard_fn", Type::Unit, sp());
            f.add_param("ctx", Type::U64, false, sp());
            let bb = f.add_block();
            f.block_mut(bb).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp() });
            m.add_function(f)
        };
        let fiber_discard = {
            let mut f = Function::new("fiber_discard", Type::I32, sp());
            let packed = f.add_param("packed", Type::U64, false, sp());
            let ch = f.add_local("ch", Type::U64, false, sp());
            let acc = f.add_local("acc", Type::U64, false, sp());
            let rx = f.add_local("rx", Type::U64, true, sp());
            let r_rx = f.add_local("r_rx", Type::Ref { mutable: true, inner: Box::new(Type::U64) }, false, sp());
            let rc = f.add_local("rc", Type::I32, false, sp());
            let old = f.add_local("old", Type::U64, false, sp());
            let b0 = f.add_block();
            let b1 = f.add_block();
            let b2 = f.add_block();
            unpack_slot(&mut f, b0, packed, 0, ch);
            unpack_slot(&mut f, b0, packed, 16, acc);
            f.block_mut(b0).push(Statement::Assign { place: Place::local(rx), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))), span: sp() });
            f.block_mut(b0).push(Statement::Assign { place: Place::local(r_rx), rvalue: Rvalue::Borrow { mutable: true, place: Place::local(rx) }, span: sp() });
            f.block_mut(b0).set_term(Terminator::Call {
                callee: Operand::FuncRef(ch_recv_wait),
                args: vec![Operand::copy_local(ch), Operand::Const(ConstValue::U64(u64::MAX)), Operand::copy_local(r_rx)],
                dst: Some(Place::local(rc)),
                next: b1,
                span: sp(),
            });
            assert_eq_i32(&mut f, b1, Operand::copy_local(rc), Operand::Const(ConstValue::I32(1)));
            let rx_u = f.add_local("rx_u", Type::U64, false, sp());
            f.block_mut(b1).push(Statement::Assign { place: Place::local(rx_u), rvalue: Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::Const(ConstValue::U64(1)), rhs: Operand::copy_local(rx) }, span: sp() });
            f.block_mut(b1).set_term(Terminator::Call {
                callee: Operand::FuncRef(au_add),
                args: vec![Operand::copy_local(acc), Operand::copy_local(rx_u)],
                dst: Some(Place::local(old)),
                next: b2,
                span: sp(),
            });
            f.block_mut(b2).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp() });
            m.add_function(f)
        };

        let sp_coro = add_intr(&mut m, "sp_coro", vec![("s", Type::U64), ("c", Type::U64)], Type::U64, MirIntrinsic::TaskSpawn { task_fn: coro_ok, on_cancel: None, discard: None });
        let sp_sel = add_intr(&mut m, "sp_sel", vec![("s", Type::U64), ("c", Type::U64)], Type::U64, MirIntrinsic::TaskSpawn { task_fn: fiber_sel, on_cancel: None, discard: Some(discard_fn) });
        let sp_lock = add_intr(&mut m, "sp_lock", vec![("s", Type::U64), ("c", Type::U64)], Type::U64, MirIntrinsic::TaskSpawn { task_fn: fiber_lock, on_cancel: None, discard: discard_lock.then_some(discard_fn) });
        let sp_disc = add_intr(&mut m, "sp_disc", vec![("s", Type::U64), ("c", Type::U64)], Type::U64, MirIntrinsic::TaskSpawn { task_fn: fiber_discard, on_cancel: None, discard: Some(discard_fn) });

        let run = {
            let mut f = Function::new("run_mix", Type::U64, sp());
            f.is_pub = true;
            let ch = f.add_local("ch", Type::U64, false, sp());
            let ch2 = f.add_local("ch2", Type::U64, false, sp());
            let ch_sel = f.add_local("ch_sel", Type::U64, false, sp());
            let lk = f.add_local("lk", Type::U64, false, sp());
            let acc = f.add_local("acc", Type::U64, false, sp());
            let ok = f.add_local("ok", Type::Bool, false, sp());
            let sc = f.add_local("sc", Type::U64, false, sp());
            let tid = f.add_local("tid", Type::U64, false, sp());
            let jrc = f.add_local("jrc", Type::I32, false, sp());
            let out = f.add_local("out", Type::U64, false, sp());
            let blks: Vec<_> = (0..22).map(|_| f.add_block()).collect();
            let mut bi = 0usize;
            let call = |f: &mut Function, bi: &mut usize, callee, args, dst| {
                let cur = blks[*bi];
                *bi += 1;
                let nxt = blks[*bi];
                f.block_mut(cur).set_term(Terminator::Call { callee: Operand::FuncRef(callee), args, dst, next: nxt, span: sp() });
            };
            call(&mut f, &mut bi, ch_new, vec![Operand::Const(ConstValue::U64(1))], Some(Place::local(ch)));
            call(&mut f, &mut bi, ch_send, vec![Operand::copy_local(ch), Operand::Const(ConstValue::U64(7))], Some(Place::local(ok)));
            call(&mut f, &mut bi, ch_new, vec![Operand::Const(ConstValue::U64(1))], Some(Place::local(ch2)));
            call(&mut f, &mut bi, ch_send, vec![Operand::copy_local(ch2), Operand::Const(ConstValue::U64(9))], Some(Place::local(ok)));
            call(&mut f, &mut bi, ch_new, vec![Operand::Const(ConstValue::U64(1))], Some(Place::local(ch_sel)));
            call(&mut f, &mut bi, lk_new, vec![Operand::Const(ConstValue::U64(30))], Some(Place::local(lk)));
            call(&mut f, &mut bi, au_new, vec![Operand::Const(ConstValue::U64(0))], Some(Place::local(acc)));
            call(&mut f, &mut bi, sc_new, vec![], Some(Place::local(sc)));

            let sh_acc = f.add_local("sh_acc", Type::U64, false, sp());
            let p_c = f.add_local("p_c", Type::U64, false, sp());
            let p_s = f.add_local("p_s", Type::U64, false, sp());
            let p_l = f.add_local("p_l", Type::U64, false, sp());
            let p_d = f.add_local("p_d", Type::U64, false, sp());
            let blk = f.block_mut(blks[bi]);
            blk.push(Statement::Assign { place: Place::local(sh_acc), rvalue: Rvalue::BinaryOp { op: BinOp::Shl, lhs: Operand::copy_local(acc), rhs: Operand::Const(ConstValue::U32(16)) }, span: sp() });
            blk.push(Statement::Assign { place: Place::local(p_c), rvalue: Rvalue::BinaryOp { op: BinOp::BitOr, lhs: Operand::copy_local(ch), rhs: Operand::copy_local(sh_acc) }, span: sp() });
            blk.push(Statement::Assign { place: Place::local(p_s), rvalue: Rvalue::BinaryOp { op: BinOp::BitOr, lhs: Operand::copy_local(ch_sel), rhs: Operand::copy_local(sh_acc) }, span: sp() });
            blk.push(Statement::Assign { place: Place::local(p_l), rvalue: Rvalue::BinaryOp { op: BinOp::BitOr, lhs: Operand::copy_local(lk), rhs: Operand::copy_local(sh_acc) }, span: sp() });
            blk.push(Statement::Assign { place: Place::local(p_d), rvalue: Rvalue::BinaryOp { op: BinOp::BitOr, lhs: Operand::copy_local(ch2), rhs: Operand::copy_local(sh_acc) }, span: sp() });

            call(&mut f, &mut bi, sp_coro, vec![Operand::copy_local(sc), Operand::copy_local(p_c)], Some(Place::local(tid)));
            call(&mut f, &mut bi, sp_sel, vec![Operand::copy_local(sc), Operand::copy_local(p_s)], Some(Place::local(tid)));
            call(&mut f, &mut bi, sp_lock, vec![Operand::copy_local(sc), Operand::copy_local(p_l)], Some(Place::local(tid)));
            call(&mut f, &mut bi, sp_disc, vec![Operand::copy_local(sc), Operand::copy_local(p_d)], Some(Place::local(tid)));
            call(&mut f, &mut bi, sc_join, vec![Operand::copy_local(sc)], Some(Place::local(jrc)));
            assert_eq_i32(&mut f, blks[bi], Operand::copy_local(jrc), Operand::Const(ConstValue::I32(0)));
            call(&mut f, &mut bi, au_load, vec![Operand::copy_local(acc)], Some(Place::local(out)));
            call(&mut f, &mut bi, ch_drop, vec![Operand::copy_local(ch)], None);
            call(&mut f, &mut bi, ch_drop, vec![Operand::copy_local(ch2)], None);
            call(&mut f, &mut bi, ch_drop, vec![Operand::copy_local(ch_sel)], None);
            call(&mut f, &mut bi, lk_drop, vec![Operand::copy_local(lk)], None);
            call(&mut f, &mut bi, au_drop, vec![Operand::copy_local(acc)], None);
            f.block_mut(blks[bi]).set_term(Terminator::Return { value: Operand::copy_local(out), span: sp() });
            for spare in &blks[bi + 1..] {
                f.block_mut(*spare).set_term(Terminator::Unreachable { span: sp() });
            }
            m.add_function(f)
        };
        m.entry_points = vec![run];
        verify_module(&m).expect("verify fallback module");
        m
    };

    // Expected: coro_ok(7) + fiber_sel(100) + fiber_lock(30+20=50) + fiber_discard(1+9=10) = 167.
    let mut jit_coro = LiveSession::new(
        build(false),
        JitOptions {
            verify_mode: VerifyMode::Structural,
            verify_memory: false,
            ..JitOptions::default()
        },
    )
    .expect("compile mixed coro");
    assert_eq!(jit_coro.call_by_name("run_mix", vec![]).expect("run_mix coro"), Value::U64(167));
    assert_eq!(jit_coro.coro_spawned_count(), 3);
    assert_eq!(jit_coro.fiber_spawned_count(), 1);
    assert_eq!(jit_coro.coro_live_frame_bytes(), 0);
    assert_eq!(jit_coro.alloc_count(), jit_coro.free_count());

    // Both lock and channel workers with discard hooks use compact frames;
    // the indirect select worker retains its fiber fallback even with a hook.
    let mut with_discard = LiveSession::new(
        build(true),
        JitOptions {
            verify_mode: VerifyMode::Structural,
            verify_memory: false,
            ..JitOptions::default()
        },
    )
    .expect("compile lock with discard");
    assert_eq!(with_discard.call_by_name("run_mix", vec![]).expect("run_mix discard"), Value::U64(167));
    assert_eq!(with_discard.coro_spawned_count(), 3);
    assert_eq!(with_discard.fiber_spawned_count(), 1);
    assert_eq!(with_discard.coro_live_frame_bytes(), 0);
    assert_eq!(with_discard.alloc_count(), with_discard.free_count());

    let mut jit_verify = LiveSession::new(
        build(false),
        JitOptions {
            verify_mode: VerifyMode::Structural,
            verify_memory: true,
            ..JitOptions::default()
        },
    )
    .expect("compile verify_memory");
    assert_eq!(jit_verify.call_by_name("run_mix", vec![]).expect("run_mix verify"), Value::U64(167));
    assert_eq!(jit_verify.coro_spawned_count(), 0);
    assert_eq!(jit_verify.fiber_spawned_count(), 4);
    assert_eq!(jit_verify.coro_live_frame_bytes(), 0);
    assert_eq!(jit_verify.alloc_count(), jit_verify.free_count());
}
