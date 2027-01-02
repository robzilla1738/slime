//! Independent blind adversarial tests for M02 autodiff and G09 recovery.
//! Authored by rev-gamma strictly before reading author's `helium2_*` test files.

use std::collections::BTreeMap;

use slime_mir::autodiff::{
    build_forward_jvp, build_reverse_grad, build_reverse_vjp, AutodiffOptions, MemoryBudget,
};
use slime_mir::graph::*;
use slime_mir::{
    verify_all, AggregateKind, BinOp, BlockId, ConstValue, EnumDef, EnumId, FieldDef, FuncId,
    Function, LocalId, MirIntrinsic, Module, Operand, Place, Rvalue, Span, Statement, StructDef,
    StructId, Terminator, Type, VariantDef,
};
use slime_vm::compute_graph::{execute_compute_graph, GraphBufferData, GraphExecError};
use slime_vm::compute_recovery::{Checkpoint, Event, RecoveryError, RecoveryPolicy};
use slime_vm::{NullCapabilities, Value, Vm};

fn sp() -> Span {
    Span::synthetic()
}

fn new_fn(
    module: &mut Module,
    name: &str,
    params: &[(&str, Type)],
    ret: Type,
) -> (slime_mir::FuncId, BlockId) {
    let mut f = Function::new(name, ret, sp());
    for (pname, ty) in params {
        f.add_param(*pname, ty.clone(), true, sp());
    }
    let b = f.add_block();
    f.entry_block = b;
    let fid = module.add_function(f);
    (fid, b)
}

fn local(m: &mut Module, fid: slime_mir::FuncId, name: &str, ty: Type) -> LocalId {
    m.functions[fid.index()].add_local(name, ty, true, sp())
}

fn assign(m: &mut Module, fid: slime_mir::FuncId, b: BlockId, place: Place, rvalue: Rvalue) {
    m.functions[fid.index()].blocks[b.index()].push(Statement::Assign {
        place,
        rvalue,
        span: sp(),
    });
}

fn ret(m: &mut Module, fid: slime_mir::FuncId, b: BlockId, op: Operand) {
    m.functions[fid.index()].blocks[b.index()].set_term(Terminator::Return {
        value: op,
        span: sp(),
    });
}

fn f64_of(v: &Value) -> f64 {
    match v {
        Value::F64(x) => *x,
        other => panic!("expected F64, got {other:?}"),
    }
}

#[test]
fn m02_non_diff_intrinsic_fails_closed_forward_and_reverse() {
    let mut m = Module::new("blind_intr");
    let mut stub = Function::new("heap_bytes_stub", Type::F64, sp());
    stub.add_param("x", Type::F64, false, sp());
    stub.intrinsic = Some(MirIntrinsic::HeapBytes);
    let sb = stub.add_block();
    stub.blocks[sb.index()].set_term(Terminator::Unreachable { span: sp() });
    let stub_id = m.add_function(stub);

    let (fid, b0) = new_fn(&mut m, "f", &[("x", Type::F64)], Type::F64);
    let b1 = m.functions[fid.index()].add_block();
    let dst = local(&mut m, fid, "y", Type::F64);
    m.functions[fid.index()].blocks[b0.index()].set_term(Terminator::Call {
        callee: Operand::FuncRef(stub_id),
        args: vec![Operand::copy_local(LocalId(0))],
        dst: Some(Place::local(dst)),
        next: b1,
        span: sp(),
    });
    ret(&mut m, fid, b1, Operand::copy_local(dst));

    let f_err = build_forward_jvp(&mut m, fid, &AutodiffOptions::default())
        .expect_err("non-diff intrinsic must fail closed in forward mode");
    assert!(
        matches!(f_err.code, "E_AD_UNSUPPORTED_OP" | "E_AD_EFFECTFUL"),
        "got {f_err:?}"
    );

    let r_err = build_reverse_grad(&mut m, fid, &AutodiffOptions::default())
        .expect_err("non-diff intrinsic must fail closed in reverse mode");
    assert!(
        matches!(r_err.code, "E_AD_UNSUPPORTED_OP" | "E_AD_EFFECTFUL"),
        "got {r_err:?}"
    );
}

#[test]
fn m02_enum_mixed_payload_forward_and_reverse_match_fd() {
    let mut m = Module::new("blind_enum_mixed");
    let eid = m.add_enum(EnumDef {
        id: EnumId(0),
        name: "Choice".into(),
        variants: vec![
            VariantDef { name: "None".into(), payload: vec![], span: sp() },
            VariantDef {
                name: "Scaled".into(),
                payload: vec![Type::I32, Type::F64],
                span: sp(),
            },
        ],
        is_copy: true,
        span: sp(),
    });

    // f(x: f64, tag: i32) -> f64:
    //   let e = if tag == 0 { Choice::None } else { Choice::Scaled(7, x * x) }
    //   match e { None => 3.0, Scaled(_, v) => v + x }
    let (fid, b0) = new_fn(&mut m, "f", &[("x", Type::F64), ("tag", Type::I32)], Type::F64);
    let b_none = m.functions[fid.index()].add_block();
    let b_scaled = m.functions[fid.index()].add_block();
    let b_merge = m.functions[fid.index()].add_block();
    let b_m_none = m.functions[fid.index()].add_block();
    let b_m_scaled = m.functions[fid.index()].add_block();

    let e_loc = local(&mut m, fid, "e", Type::Enum(eid));
    let is_zero = local(&mut m, fid, "is_zero", Type::Bool);
    assign(
        &mut m,
        fid,
        b0,
        Place::local(is_zero),
        Rvalue::BinaryOp {
            op: BinOp::Eq,
            lhs: Operand::copy_local(LocalId(1)),
            rhs: Operand::Const(ConstValue::I32(0)),
        },
    );
    m.functions[fid.index()].blocks[b0.index()].set_term(Terminator::Branch {
        cond: Operand::copy_local(is_zero),
        then_block: b_none,
        else_block: b_scaled,
        span: sp(),
    });

    assign(
        &mut m,
        fid,
        b_none,
        Place::local(e_loc),
        Rvalue::Aggregate {
            kind: AggregateKind::Enum { enum_id: eid, variant: 0 },
            operands: vec![],
        },
    );
    m.functions[fid.index()].blocks[b_none.index()].set_term(Terminator::Goto(b_merge));

    let x2 = local(&mut m, fid, "x2", Type::F64);
    assign(
        &mut m,
        fid,
        b_scaled,
        Place::local(x2),
        Rvalue::BinaryOp {
            op: BinOp::FMul,
            lhs: Operand::copy_local(LocalId(0)),
            rhs: Operand::copy_local(LocalId(0)),
        },
    );
    assign(
        &mut m,
        fid,
        b_scaled,
        Place::local(e_loc),
        Rvalue::Aggregate {
            kind: AggregateKind::Enum { enum_id: eid, variant: 1 },
            operands: vec![Operand::Const(ConstValue::I32(7)), Operand::copy_local(x2)],
        },
    );
    m.functions[fid.index()].blocks[b_scaled.index()].set_term(Terminator::Goto(b_merge));

    let t = local(&mut m, fid, "t", Type::U32);
    assign(&mut m, fid, b_merge, Place::local(t), Rvalue::EnumTag(Place::local(e_loc)));
    m.functions[fid.index()].blocks[b_merge.index()].set_term(Terminator::SwitchInt {
        discr: Operand::copy_local(t),
        targets: vec![(0, b_m_none)],
        otherwise: b_m_scaled,
        span: sp(),
    });

    ret(&mut m, fid, b_m_none, Operand::Const(ConstValue::F64(3.0)));
    let v = local(&mut m, fid, "v", Type::F64);
    assign(
        &mut m,
        fid,
        b_m_scaled,
        Place::local(v),
        Rvalue::Use(Operand::Copy(Place::local(e_loc).downcast(1).field(1))),
    );
    let out = local(&mut m, fid, "out", Type::F64);
    assign(
        &mut m,
        fid,
        b_m_scaled,
        Place::local(out),
        Rvalue::BinaryOp {
            op: BinOp::FAdd,
            lhs: Operand::copy_local(v),
            rhs: Operand::copy_local(LocalId(0)),
        },
    );
    ret(&mut m, fid, b_m_scaled, Operand::copy_local(out));
    verify_all(&mut m).expect("verify primal");

    let jvp = build_forward_jvp(&mut m, fid, &AutodiffOptions::default()).expect("jvp").func_id;
    let rev = build_reverse_grad(&mut m, fid, &AutodiffOptions::default()).expect("rev").func_id;
    verify_all(&mut m).expect("verify diff");

    let mut vm = Vm::new(&m);
    for (x, tag, expected_dx) in [(3.5, 1, 8.0), (3.5, 0, 0.0)] {
        // JVP signature takes all primal args first, then active tangent args: (x, tag, dx).
        let j = vm
            .call(
                jvp,
                vec![Value::F64(x), Value::I32(tag), Value::F64(1.0)],
                &mut NullCapabilities,
                None,
            )
            .expect("run jvp");
        let Value::Tuple(elems) = j else { panic!("expected tuple, got {j:?}") };
        assert!((f64_of(&elems[1]) - expected_dx).abs() < 1e-12, "tag={tag} jvp={elems:?}");

        let r = vm
            .call(
                rev,
                vec![Value::F64(x), Value::I32(tag)],
                &mut NullCapabilities,
                None,
            )
            .expect("run rev");
        let grad = match r {
            Value::F64(g) => g,
            Value::Tuple(ref els) => f64_of(&els[1]),
            other => panic!("expected F64 or (primal, grad) tuple, got {other:?}"),
        };
        assert!((grad - expected_dx).abs() < 1e-12, "tag={tag} rev={r:?}");
    }
}

#[test]
fn m02_recursive_and_mutually_recursive_enum_rejected() {
    // Direct recursive enum
    let mut m1 = Module::new("blind_rec_enum");
    let eid = m1.add_enum(EnumDef {
        id: EnumId(0),
        name: "Rec".into(),
        variants: vec![VariantDef { name: "Leaf".into(), payload: vec![Type::F64], span: sp() }],
        is_copy: false,
        span: sp(),
    });
    m1.enums[eid.index()].variants.push(VariantDef {
        name: "Node".into(),
        payload: vec![Type::Enum(eid)],
        span: sp(),
    });
    let (fid, b) = new_fn(&mut m1, "f", &[("e", Type::Enum(eid))], Type::F64);
    ret(&mut m1, fid, b, Operand::Const(ConstValue::F64(1.0)));
    let err1 = build_reverse_grad(&mut m1, fid, &AutodiffOptions::default())
        .expect_err("recursive enum must be rejected");
    assert_eq!(err1.code, "E_AD_UNSUPPORTED_TYPE", "got {err1:?}");

    // Mutually recursive struct <-> enum
    let mut m2 = Module::new("blind_mutrec_enum");
    let sid = m2.add_struct(StructDef {
        id: StructId(0),
        name: "S".into(),
        fields: vec![],
        is_copy: false,
        is_world: false,
        span: sp(),
    });
    let eid2 = m2.add_enum(EnumDef {
        id: EnumId(0),
        name: "E".into(),
        variants: vec![
            VariantDef { name: "Wrap".into(), payload: vec![Type::Struct(sid)], span: sp() },
            VariantDef { name: "Num".into(), payload: vec![Type::F64], span: sp() },
        ],
        is_copy: false,
        span: sp(),
    });
    m2.structs[sid.index()].fields.push(FieldDef {
        name: "e".into(),
        ty: Type::Enum(eid2),
        default_value: None,
        span: sp(),
    });
    let (fid2, b2) = new_fn(&mut m2, "g", &[("e", Type::Enum(eid2))], Type::F64);
    ret(&mut m2, fid2, b2, Operand::Const(ConstValue::F64(1.0)));
    let err2 = build_forward_jvp(&mut m2, fid2, &AutodiffOptions::default())
        .expect_err("mutually recursive enum must be rejected");
    assert_eq!(err2.code, "E_AD_UNSUPPORTED_TYPE", "got {err2:?}");
}

#[test]
fn m02_enum_non_unit_zero_variant_vec2_reverse_soundness() {
    // Adversarial: enum with NO unit variant where variant 0 holds Vec2 (non-scalar!).
    // `v = E::V(Vec2(x, 2*x)); s = E::S(3*x);` and return sum of both via VJP on (E, E) -> f64
    // or directly construct an enum adjoint with `V(Vec2(3.0, 4.0))` + `S(5.0)` using `emit_tangent_add`.
    let mut m = Module::new("blind_enum_vec2_zero");
    let eid = m.add_enum(EnumDef {
        id: EnumId(0),
        name: "EV".into(),
        variants: vec![
            VariantDef { name: "V".into(), payload: vec![Type::Vec2], span: sp() },
            VariantDef { name: "S".into(), payload: vec![Type::F64], span: sp() },
        ],
        is_copy: true,
        span: sp(),
    });
    let (fid, b0) = new_fn(&mut m, "f", &[("e", Type::Enum(eid))], Type::F64);
    let b_v = m.functions[fid.index()].add_block();
    let b_s = m.functions[fid.index()].add_block();
    let tag = local(&mut m, fid, "tag", Type::U32);
    assign(&mut m, fid, b0, Place::local(tag), Rvalue::EnumTag(Place::local(LocalId(0))));
    m.functions[fid.index()].blocks[b0.index()].set_term(Terminator::SwitchInt {
        discr: Operand::copy_local(tag),
        targets: vec![(0, b_v)],
        otherwise: b_s,
        span: sp(),
    });
    let vec = local(&mut m, fid, "vec", Type::Vec2);
    assign(&mut m, fid, b_v, Place::local(vec), Rvalue::Use(Operand::Copy(Place::local(LocalId(0)).downcast(0).field(0))));
    let c0 = local(&mut m, fid, "c0", Type::F32);
    assign(&mut m, fid, b_v, Place::local(c0), Rvalue::Use(Operand::Copy(Place::local(vec).field(0))));
    let c0_d = local(&mut m, fid, "c0_d", Type::F64);
    assign(&mut m, fid, b_v, Place::local(c0_d), Rvalue::Cast { kind: slime_mir::CastKind::F32ToF64, operand: Operand::copy_local(c0) });
    ret(&mut m, fid, b_v, Operand::copy_local(c0_d));
    let s = local(&mut m, fid, "s", Type::F64);
    assign(&mut m, fid, b_s, Place::local(s), Rvalue::Use(Operand::Copy(Place::local(LocalId(0)).downcast(1).field(0))));
    ret(&mut m, fid, b_s, Operand::copy_local(s));

    // Also test emit_tangent_add directly on V(Vec2(3, 4)) + S(5).
    let mut ctx_fn = Function::new("add_ev", Type::Enum(eid), sp());
    ctx_fn.add_param("l", Type::Enum(eid), true, sp());
    ctx_fn.add_param("r", Type::Enum(eid), true, sp());
    let cb = ctx_fn.add_block();
    ctx_fn.entry_block = cb;
    let mut ctx = slime_mir::autodiff::derivatives::EmitCtx::new(&mut ctx_fn, cb, sp());
    let sum = slime_mir::autodiff::types::emit_tangent_add(
        &m,
        &mut ctx,
        &Type::Enum(eid),
        Operand::copy_local(LocalId(0)),
        Operand::copy_local(LocalId(1)),
        sp(),
    );
    let end_bb = ctx.cur_bb;
    ctx.func.blocks[end_bb.index()].set_term(Terminator::Return {
        value: Operand::copy_local(sum),
        span: sp(),
    });
    let add_id = m.add_function(ctx_fn);
    let mut vm = Vm::new(&m);
    let lhs = Value::Enum { id: eid, variant: 0, payload: vec![Value::Vec2([3.0, 4.0])] };
    let rhs = Value::Enum { id: eid, variant: 1, payload: vec![Value::F64(5.0)] };
    let got = vm
        .call(add_id, vec![lhs.clone(), rhs], &mut NullCapabilities, None)
        .expect("run emit_tangent_add");
    assert_eq!(
        got, lhs,
        "non-unit zero variant V(Vec2(3.0, 4.0)) must NOT be misclassified as zero and dropped in favor of S(5.0)!"
    );
    let _ = fid;
}

#[test]
fn m02_budget_mut_ref_param_write_only_slice_and_rw_rejection() {
    // 1. Positive: `&mut f64` mutated inside a checkpointed loop.
    let mut m = Module::new("blind_mut_ref_loop");
    let ref_ty = Type::Ref { mutable: true, inner: Box::new(Type::F64) };
    let (fid, b0) = new_fn(&mut m, "f", &[("acc", ref_ty.clone()), ("x", Type::F64), ("n", Type::U32)], Type::F64);
    let b_hdr = m.functions[fid.index()].add_block();
    let b_body = m.functions[fid.index()].add_block();
    let b_exit = m.functions[fid.index()].add_block();
    let i = local(&mut m, fid, "i", Type::U32);
    assign(&mut m, fid, b0, Place::local(i), Rvalue::Use(Operand::Const(ConstValue::U32(0))));
    m.functions[fid.index()].blocks[b0.index()].set_term(Terminator::Goto(b_hdr));
    let cond = local(&mut m, fid, "cond", Type::Bool);
    assign(&mut m, fid, b_hdr, Place::local(cond), Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::copy_local(i), rhs: Operand::copy_local(LocalId(2)) });
    m.functions[fid.index()].blocks[b_hdr.index()].set_term(Terminator::Branch { cond: Operand::copy_local(cond), then_block: b_body, else_block: b_exit, span: sp() });
    let cur = local(&mut m, fid, "cur", Type::F64);
    assign(&mut m, fid, b_body, Place::local(cur), Rvalue::Use(Operand::Copy(Place::local(LocalId(0)).deref())));
    let next = local(&mut m, fid, "next", Type::F64);
    assign(&mut m, fid, b_body, Place::local(next), Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::copy_local(cur), rhs: Operand::copy_local(LocalId(1)) });
    assign(&mut m, fid, b_body, Place::local(LocalId(0)).deref(), Rvalue::Use(Operand::copy_local(next)));
    let i1 = local(&mut m, fid, "i1", Type::U32);
    assign(&mut m, fid, b_body, Place::local(i1), Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::U32(1)) });
    assign(&mut m, fid, b_body, Place::local(i), Rvalue::Use(Operand::copy_local(i1)));
    m.functions[fid.index()].blocks[b_body.index()].set_term(Terminator::Goto(b_hdr));
    ret(&mut m, fid, b_exit, Operand::Copy(Place::local(LocalId(0)).deref()));
    verify_all(&mut m).expect("verify");

    let opts = AutodiffOptions {
        memory_budget: MemoryBudget::Bytes(128),
        ..Default::default()
    };
    let vjp = build_reverse_vjp(&mut m, fid, &opts).expect("mut ref loop under Bytes budget");
    let _ = vjp;

    // 2. Negative: read-write `&mut [f64]` loop (`s[i] = s[i] * x`) must still fail closed with E_AD_BUDGET_EXCEEDED.
    let mut mrw = Module::new("blind_rw_slice_loop");
    let sl_ty = Type::Slice { mutable: true, elem: Box::new(Type::F64) };
    let (rfid, rb0) = new_fn(&mut mrw, "rw", &[("s", sl_ty), ("x", Type::F64)], Type::F64);
    let rh = mrw.functions[rfid.index()].add_block();
    let rb = mrw.functions[rfid.index()].add_block();
    let re = mrw.functions[rfid.index()].add_block();
    let ri = local(&mut mrw, rfid, "i", Type::U64);
    let rn = local(&mut mrw, rfid, "n", Type::U64);
    assign(&mut mrw, rfid, rb0, Place::local(ri), Rvalue::Use(Operand::Const(ConstValue::U64(0))));
    assign(&mut mrw, rfid, rb0, Place::local(rn), Rvalue::Len(Place::local(LocalId(0))));
    mrw.functions[rfid.index()].blocks[rb0.index()].set_term(Terminator::Goto(rh));
    let rc = local(&mut mrw, rfid, "c", Type::Bool);
    assign(&mut mrw, rfid, rh, Place::local(rc), Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::copy_local(ri), rhs: Operand::copy_local(rn) });
    mrw.functions[rfid.index()].blocks[rh.index()].set_term(Terminator::Branch { cond: Operand::copy_local(rc), then_block: rb, else_block: re, span: sp() });
    let old = local(&mut mrw, rfid, "old", Type::F64);
    assign(&mut mrw, rfid, rb, Place::local(old), Rvalue::Use(Operand::Copy(Place::local(LocalId(0)).index(ri))));
    let prod = local(&mut mrw, rfid, "prod", Type::F64);
    assign(&mut mrw, rfid, rb, Place::local(prod), Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(old), rhs: Operand::copy_local(LocalId(1)) });
    assign(&mut mrw, rfid, rb, Place::local(LocalId(0)).index(ri), Rvalue::Use(Operand::copy_local(prod)));
    let ri1 = local(&mut mrw, rfid, "i1", Type::U64);
    assign(&mut mrw, rfid, rb, Place::local(ri1), Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(ri), rhs: Operand::Const(ConstValue::U64(1)) });
    assign(&mut mrw, rfid, rb, Place::local(ri), Rvalue::Use(Operand::copy_local(ri1)));
    mrw.functions[rfid.index()].blocks[rb.index()].set_term(Terminator::Goto(rh));
    ret(&mut mrw, rfid, re, Operand::Const(ConstValue::F64(1.0)));

    let rw_err = build_reverse_vjp(&mut mrw, rfid, &opts)
        .expect_err("read-write &mut [f64] loop must fail closed with E_AD_BUDGET_EXCEEDED");
    assert_eq!(rw_err.code, "E_AD_BUDGET_EXCEEDED", "got {rw_err:?}");
}

#[test]
fn m02_budget_pre_loop_slice_alias_soundness() {
    // Adversarial: `alias = Subslice(s, 0, len(s))` created BEFORE the loop; inside the loop
    // writes `s[i] = alias[i] * x` (reading `s` through `alias`!). Must reject with
    // `E_AD_BUDGET_EXCEEDED` rather than falsely treating `s` as write-only.
    let mut m = Module::new("blind_alias_slice_loop");
    let msl = Type::Slice { mutable: true, elem: Box::new(Type::F64) };
    let isl = Type::Slice { mutable: false, elem: Box::new(Type::F64) };
    let (fid, b0) = new_fn(&mut m, "f", &[("s", msl), ("x", Type::F64)], Type::F64);
    let b_h = m.functions[fid.index()].add_block();
    let b_b = m.functions[fid.index()].add_block();
    let b_e = m.functions[fid.index()].add_block();
    let n = local(&mut m, fid, "n", Type::U64);
    let alias = local(&mut m, fid, "alias", isl);
    let i = local(&mut m, fid, "i", Type::U64);
    assign(&mut m, fid, b0, Place::local(n), Rvalue::Len(Place::local(LocalId(0))));
    assign(
        &mut m,
        fid,
        b0,
        Place::local(alias),
        Rvalue::Subslice {
            place: Place::local(LocalId(0)),
            start: Operand::Const(ConstValue::U64(0)),
            end: Operand::copy_local(n),
            mutable: false,
        },
    );
    assign(&mut m, fid, b0, Place::local(i), Rvalue::Use(Operand::Const(ConstValue::U64(0))));
    m.functions[fid.index()].blocks[b0.index()].set_term(Terminator::Goto(b_h));
    let c = local(&mut m, fid, "c", Type::Bool);
    assign(&mut m, fid, b_h, Place::local(c), Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::copy_local(i), rhs: Operand::copy_local(n) });
    m.functions[fid.index()].blocks[b_h.index()].set_term(Terminator::Branch { cond: Operand::copy_local(c), then_block: b_b, else_block: b_e, span: sp() });
    let old = local(&mut m, fid, "old", Type::F64);
    assign(&mut m, fid, b_b, Place::local(old), Rvalue::Use(Operand::Copy(Place::local(alias).index(i))));
    let prod = local(&mut m, fid, "prod", Type::F64);
    assign(&mut m, fid, b_b, Place::local(prod), Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(old), rhs: Operand::copy_local(LocalId(1)) });
    assign(&mut m, fid, b_b, Place::local(LocalId(0)).index(i), Rvalue::Use(Operand::copy_local(prod)));
    let i1 = local(&mut m, fid, "i1", Type::U64);
    assign(&mut m, fid, b_b, Place::local(i1), Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::U64(1)) });
    assign(&mut m, fid, b_b, Place::local(i), Rvalue::Use(Operand::copy_local(i1)));
    m.functions[fid.index()].blocks[b_b.index()].set_term(Terminator::Goto(b_h));
    ret(&mut m, fid, b_e, Operand::Const(ConstValue::F64(1.0)));

    let opts = AutodiffOptions {
        memory_budget: MemoryBudget::Bytes(128),
        ..Default::default()
    };
    let err = build_reverse_vjp(&mut m, fid, &opts)
        .expect_err("pre-loop Subslice alias reading mutated &mut [f64] must NOT pass as write-only");
    assert!(
        matches!(err.code, "E_AD_BUDGET_EXCEEDED" | "E_AD_ALIASED_VIEW"),
        "got {err:?}"
    );
}

#[test]
fn m02_budget_promote_mut_ref_unhandled_rvalue_soundness() {
    // Adversarial: `promote_mut_ref_params` matches `_ => true` on Rvalue variants like
    // `ColumnsTryPush` / `TableInsert` / `Alloc` / `TableNew` and skips rewriting them!
    // Put `*p` inside `Rvalue::ColumnsTryPush { value: *p }` after mutating `*p` in a loop.
    let mut m = Module::new("blind_promote_unhandled");
    let etid = m.add_table_type("F64Row", Type::F64);
    let eid = m.add_enum(EnumDef {
        id: EnumId(0),
        name: "CapRes".into(),
        variants: vec![
            VariantDef { name: "Ok".into(), payload: vec![], span: sp() },
            VariantDef { name: "Err".into(), payload: vec![], span: sp() },
        ],
        is_copy: true,
        span: sp(),
    });
    let ref_ty = Type::Ref { mutable: true, inner: Box::new(Type::F64) };
    let (fid, b0) = new_fn(&mut m, "f", &[("p", ref_ty), ("x", Type::F64)], Type::F64);
    let bh = m.functions[fid.index()].add_block();
    let bb = m.functions[fid.index()].add_block();
    let be = m.functions[fid.index()].add_block();
    let cols = local(&mut m, fid, "cols", Type::Columns(etid));
    let i = local(&mut m, fid, "i", Type::U32);
    assign(&mut m, fid, b0, Place::local(cols), Rvalue::ColumnsNew { elem_type: etid, capacity: Operand::Const(ConstValue::U64(4)) });
    assign(&mut m, fid, b0, Place::local(i), Rvalue::Use(Operand::Const(ConstValue::U32(0))));
    m.functions[fid.index()].blocks[b0.index()].set_term(Terminator::Goto(bh));
    let c = local(&mut m, fid, "c", Type::Bool);
    assign(&mut m, fid, bh, Place::local(c), Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::U32(2)) });
    m.functions[fid.index()].blocks[bh.index()].set_term(Terminator::Branch { cond: Operand::copy_local(c), then_block: bb, else_block: be, span: sp() });
    let cur = local(&mut m, fid, "cur", Type::F64);
    assign(&mut m, fid, bb, Place::local(cur), Rvalue::Use(Operand::Copy(Place::local(LocalId(0)).deref())));
    let next = local(&mut m, fid, "next", Type::F64);
    assign(&mut m, fid, bb, Place::local(next), Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::copy_local(cur), rhs: Operand::copy_local(LocalId(1)) });
    assign(&mut m, fid, bb, Place::local(LocalId(0)).deref(), Rvalue::Use(Operand::copy_local(next)));
    let i1 = local(&mut m, fid, "i1", Type::U32);
    assign(&mut m, fid, bb, Place::local(i1), Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::U32(1)) });
    assign(&mut m, fid, bb, Place::local(i), Rvalue::Use(Operand::copy_local(i1)));
    m.functions[fid.index()].blocks[bb.index()].set_term(Terminator::Goto(bh));

    let res = local(&mut m, fid, "res", Type::Enum(eid));
    assign(
        &mut m,
        fid,
        be,
        Place::local(res),
        Rvalue::ColumnsTryPush {
            columns: Place::local(cols),
            value: Operand::Copy(Place::local(LocalId(0)).deref()),
            result_enum: eid,
        },
    );
    let pushed = local(&mut m, fid, "pushed", Type::F64);
    assign(&mut m, fid, be, Place::local(pushed), Rvalue::ColumnsGetAt { columns: Place::local(cols), index: Operand::Const(ConstValue::U64(0)) });
    ret(&mut m, fid, be, Operand::copy_local(pushed));

    let opts = AutodiffOptions {
        memory_budget: MemoryBudget::Bytes(128),
        ..Default::default()
    };
    match build_reverse_vjp(&mut m, fid, &opts) {
        Err(e) => eprintln!("promote_unhandled returned Err (safe): {e:?}"),
        Ok(built) => {
            let f_rev = &m.functions[built.func_id.index()];
            let stale_deref_in_push = f_rev.blocks.iter().any(|bl| {
                bl.stmts.iter().any(|st| {
                    matches!(
                        st,
                        Statement::Assign {
                            rvalue: Rvalue::ColumnsTryPush {
                                value: Operand::Copy(pl) | Operand::Move(pl),
                                ..
                            },
                            ..
                        } if pl.local == LocalId(0) && !pl.projections.is_empty()
                    )
                })
            });
            assert!(
                !stale_deref_in_push,
                "promote_mut_ref_params left stale `*p` inside Rvalue::ColumnsTryPush via `_ => true`!"
            );
        }
    }
}

fn make_graph_buf(
    g: &mut ComputeGraph,
    name: &str,
    elem_ty: Type,
    shape: BufferShape,
    lifetime: BufferLifetime,
) -> BufferHandle {
    BufferHandle::new(
        g.add_buffer(BufferDecl {
            id: BufferId(0),
            name: name.into(),
            elem_ty,
            shape,
            layout: BufferLayoutKind::Std430,
            lifetime,
            byte_capacity: None,
            span: sp(),
        }),
        0,
    )
}

fn make_node(
    op: GraphOp,
    inputs: Vec<BufferHandle>,
    output: BufferHandle,
    shape: BufferShape,
) -> GraphNode {
    GraphNode {
        id: NodeId(0),
        name: "stage".into(),
        step: StepId(0),
        op,
        inputs: inputs.into_iter().map(|h| EdgeAccess::read(h, sp())).collect(),
        outputs: vec![EdgeAccess::write(output, sp())],
        after: vec![],
        shape,
        layout: BufferLayoutKind::Std430,
        numeric: NumericPolicy::default(),
        ordering: OrderingPolicy::Elementwise,
        traps: TrapPolicy::default(),
        purity: PurityContract::Pure,
        lifetime: BufferLifetime::Output,
        span: sp(),
    }
}

fn recovery_devices() -> Vec<DeviceCapabilities> {
    let mut sw = DeviceCapabilities::scalar();
    sw.kind = DeviceKind::Software;
    sw.name = "sw-tile2".into();
    sw.max_dispatch_elements = 2;
    vec![sw, DeviceCapabilities::scalar()]
}

fn make_is_pos_mir(name: &str) -> Module {
    let mut m = Module::new(name);
    let (fid, b0) = new_fn(&mut m, "is_pos", &[("x", Type::I32)], Type::Bool);
    let res = local(&mut m, fid, "res", Type::Bool);
    assign(
        &mut m,
        fid,
        b0,
        Place::local(res),
        Rvalue::BinaryOp {
            op: BinOp::Gt,
            lhs: Operand::copy_local(LocalId(0)),
            rhs: Operand::Const(ConstValue::I32(0)),
        },
    );
    ret(&mut m, fid, b0, Operand::copy_local(res));
    m
}

#[test]
fn g09_all_stateful_stages_mid_fault_and_resume_bit_exact() {
    let mir = make_is_pos_mir("g09_blind");
    let devices = recovery_devices();

    // 1. Filter
    {
        let vals = vec![Value::I32(-2), Value::I32(5), Value::I32(0), Value::I32(9), Value::I32(-1), Value::I32(3)];
        let mut g = ComputeGraph::new("flt");
        let inp = make_graph_buf(&mut g, "in", Type::I32, BufferShape::Dense1D(vals.len() as u64), BufferLifetime::Input);
        let out = make_graph_buf(&mut g, "out", Type::I32, BufferShape::Dynamic1D { max_len: Some(vals.len() as u64) }, BufferLifetime::Output);
        g.mark_input(inp);
        g.mark_output(out);
        g.add_node(make_node(GraphOp::Filter { predicate: FuncId(0), input: inp, stable: true, uniforms: vec![] }, vec![inp], out, BufferShape::Dense1D(vals.len() as u64)));
        let inputs = BTreeMap::from([(inp, GraphBufferData { shape: BufferShape::Dense1D(vals.len() as u64), values: vals.clone() })]);
        let expected = execute_compute_graph(&g, &mir, inputs.clone(), &devices).expect("exec").buffers[&out].clone();

        let mut cp = Checkpoint::new(&g, &mir, NodeId(0), &inputs, &devices, RecoveryPolicy { pinned: false, max_checkpoint_bytes: usize::MAX, tile_elements: 2 }).expect("cp");
        let gen0 = cp.generation();
        let t0 = cp.issue().expect("t0").expect("tile");
        let flags: Vec<Value> = t0.range().map(|i| Value::Bool(matches!(vals[i], Value::I32(k) if k > 0))).collect();
        assert_eq!(cp.complete(&t0, &flags), Ok(Event::Saved));
        let stale = cp.issue().expect("stale").expect("tile");
        assert_eq!(cp.device_lost(&gen0), Ok(Event::Recovered));
        assert_eq!(cp.complete(&stale, &[Value::Bool(true)]), Ok(Event::Stale));
        cp.finish_scalar().expect("resume");
        assert_eq!(cp.publish().expect("pub"), expected);
    }

    // 2. Reduce
    {
        let vals = vec![Value::I32(4), Value::I32(7), Value::I32(-3), Value::I32(11), Value::I32(2)];
        let mut g = ComputeGraph::new("red");
        let inp = make_graph_buf(&mut g, "in", Type::I32, BufferShape::Dense1D(vals.len() as u64), BufferLifetime::Input);
        let out = make_graph_buf(&mut g, "out", Type::I32, BufferShape::Scalar, BufferLifetime::Output);
        g.mark_input(inp);
        g.mark_output(out);
        g.add_node(make_node(GraphOp::Reduce { input: inp, op: ScanReduceOp::Add, identity: BufferValue::I32(10) }, vec![inp], out, BufferShape::Dense1D(vals.len() as u64)));
        let inputs = BTreeMap::from([(inp, GraphBufferData { shape: BufferShape::Dense1D(vals.len() as u64), values: vals })]);
        let expected = execute_compute_graph(&g, &mir, inputs.clone(), &devices).expect("exec").buffers[&out].clone();

        let mut cp = Checkpoint::new(&g, &mir, NodeId(0), &inputs, &devices, RecoveryPolicy { pinned: false, max_checkpoint_bytes: usize::MAX, tile_elements: 2 }).expect("cp");
        let gen0 = cp.generation();
        let t0 = cp.issue().expect("t0").expect("tile");
        assert_eq!(cp.complete(&t0, &[Value::I32(21)]), Ok(Event::Saved)); // 10 + 4 + 7
        assert_eq!(cp.accumulator(), Some(&Value::I32(21)));
        assert_eq!(cp.device_lost(&gen0), Ok(Event::Recovered));
        cp.finish_scalar().expect("resume");
        assert_eq!(cp.publish().expect("pub"), expected);
    }

    // 3. PrefixScan (inclusive & exclusive)
    for exclusive in [false, true] {
        let vals = vec![Value::I32(1), Value::I32(2), Value::I32(3), Value::I32(4), Value::I32(5)];
        let mut g = ComputeGraph::new("scan");
        let inp = make_graph_buf(&mut g, "in", Type::I32, BufferShape::Dense1D(vals.len() as u64), BufferLifetime::Input);
        let out = make_graph_buf(&mut g, "out", Type::I32, BufferShape::Dense1D(vals.len() as u64), BufferLifetime::Output);
        g.mark_input(inp);
        g.mark_output(out);
        g.add_node(make_node(GraphOp::PrefixScan { input: inp, op: ScanReduceOp::Add, exclusive, identity: BufferValue::I32(100) }, vec![inp], out, BufferShape::Dense1D(vals.len() as u64)));
        let inputs = BTreeMap::from([(inp, GraphBufferData { shape: BufferShape::Dense1D(vals.len() as u64), values: vals })]);
        let expected = execute_compute_graph(&g, &mir, inputs.clone(), &devices).expect("exec").buffers[&out].clone();

        let mut cp = Checkpoint::new(&g, &mir, NodeId(0), &inputs, &devices, RecoveryPolicy { pinned: false, max_checkpoint_bytes: usize::MAX, tile_elements: 2 }).expect("cp");
        let gen0 = cp.generation();
        let t0 = cp.issue().expect("t0").expect("tile");
        let first_tile = if exclusive { vec![Value::I32(100), Value::I32(101)] } else { vec![Value::I32(101), Value::I32(103)] };
        assert_eq!(cp.complete(&t0, &first_tile), Ok(Event::Saved));
        assert_eq!(cp.accumulator(), Some(&Value::I32(103)));
        assert_eq!(cp.device_lost(&gen0), Ok(Event::Recovered));
        cp.finish_scalar().expect("resume");
        assert_eq!(cp.publish().expect("pub"), expected);
    }

    // 4. Scatter conflict modes
    for conflict in [
        ScatterConflict::Sum,
        ScatterConflict::KeepFirst,
        ScatterConflict::KeepLast,
        ScatterConflict::Min,
        ScatterConflict::Max,
    ] {
        let vals = vec![Value::I32(5), Value::I32(2), Value::I32(8), Value::I32(1), Value::I32(4)];
        let idxs = vec![Value::U32(1), Value::U32(0), Value::U32(1), Value::U32(2), Value::U32(0)];
        let ident = match conflict {
            ScatterConflict::Sum => Some(BufferValue::I32(0)),
            ScatterConflict::Min => Some(BufferValue::I32(100)),
            ScatterConflict::Max => Some(BufferValue::I32(-100)),
            _ => Some(BufferValue::I32(999)),
        };
        let mut g = ComputeGraph::new("scat");
        let vb = make_graph_buf(&mut g, "v", Type::I32, BufferShape::Dense1D(vals.len() as u64), BufferLifetime::Input);
        let ib = make_graph_buf(&mut g, "i", Type::U32, BufferShape::Dense1D(idxs.len() as u64), BufferLifetime::Input);
        let ob = make_graph_buf(&mut g, "o", Type::I32, BufferShape::Dense1D(3), BufferLifetime::Output);
        g.mark_input(vb);
        g.mark_input(ib);
        g.mark_output(ob);
        g.add_node(make_node(GraphOp::Scatter { values: vb, indices: ib, target_len: 3, conflict, identity: ident }, vec![vb, ib], ob, BufferShape::Dense1D(3)));
        let inputs = BTreeMap::from([
            (vb, GraphBufferData { shape: BufferShape::Dense1D(5), values: vals.clone() }),
            (ib, GraphBufferData { shape: BufferShape::Dense1D(5), values: idxs }),
        ]);
        let expected = execute_compute_graph(&g, &mir, inputs.clone(), &devices).expect("exec").buffers[&ob].clone();

        let mut cp = Checkpoint::new(&g, &mir, NodeId(0), &inputs, &devices, RecoveryPolicy { pinned: false, max_checkpoint_bytes: usize::MAX, tile_elements: 2 }).expect("cp");
        let gen0 = cp.generation();
        let t0 = cp.issue().expect("t0").expect("tile");
        assert_eq!(cp.complete(&t0, &vals[t0.range()]), Ok(Event::Saved));
        assert_eq!(cp.device_lost(&gen0), Ok(Event::Recovered));
        cp.finish_scalar().expect("resume");
        assert_eq!(cp.publish().expect("pub"), expected, "conflict={conflict:?}");
    }
}

#[test]
fn g09_scatter_errors_empty_stages_budget_and_invalid_scan() {
    let mir = make_is_pos_mir("g09_err");
    let devices = recovery_devices();

    // ErrorOnDuplicate fails atomically without advancing cursor.
    let mut gd = ComputeGraph::new("dup");
    let vb = make_graph_buf(&mut gd, "v", Type::I32, BufferShape::Dense1D(2), BufferLifetime::Input);
    let ib = make_graph_buf(&mut gd, "i", Type::U32, BufferShape::Dense1D(2), BufferLifetime::Input);
    let ob = make_graph_buf(&mut gd, "o", Type::I32, BufferShape::Dense1D(2), BufferLifetime::Output);
    gd.mark_input(vb);
    gd.mark_input(ib);
    gd.mark_output(ob);
    gd.add_node(make_node(GraphOp::Scatter { values: vb, indices: ib, target_len: 2, conflict: ScatterConflict::ErrorOnDuplicate, identity: Some(BufferValue::I32(0)) }, vec![vb, ib], ob, BufferShape::Dense1D(2)));
    let dup_in = BTreeMap::from([
        (vb, GraphBufferData { shape: BufferShape::Dense1D(2), values: vec![Value::I32(1), Value::I32(2)] }),
        (ib, GraphBufferData { shape: BufferShape::Dense1D(2), values: vec![Value::U32(1), Value::U32(1)] }),
    ]);
    let mut cp_dup = Checkpoint::new(&gd, &mir, NodeId(0), &dup_in, &devices, RecoveryPolicy { pinned: false, max_checkpoint_bytes: usize::MAX, tile_elements: 2 }).expect("cp");
    let t = cp_dup.issue().expect("t").expect("tile");
    assert!(matches!(cp_dup.complete(&t, &[Value::I32(1), Value::I32(2)]), Err(RecoveryError::Execution(GraphExecError::ScatterConflict { index: 1, .. }))));
    assert_eq!(cp_dup.saved(), 0);
    assert_eq!(cp_dup.publish(), Err(RecoveryError::Closed));

    // OutOfBounds fails atomically.
    let oob_in = BTreeMap::from([
        (vb, GraphBufferData { shape: BufferShape::Dense1D(2), values: vec![Value::I32(1), Value::I32(2)] }),
        (ib, GraphBufferData { shape: BufferShape::Dense1D(2), values: vec![Value::U32(0), Value::U32(5)] }),
    ]);
    let mut cp_oob = Checkpoint::new(&gd, &mir, NodeId(0), &oob_in, &devices, RecoveryPolicy { pinned: false, max_checkpoint_bytes: usize::MAX, tile_elements: 2 }).expect("cp");
    let t2 = cp_oob.issue().expect("t2").expect("tile");
    assert!(matches!(cp_oob.complete(&t2, &[Value::I32(1), Value::I32(2)]), Err(RecoveryError::Execution(GraphExecError::Trap { element: 1, .. }))));
    assert_eq!(cp_oob.saved(), 0);

    // Budget enforcement on Scatter (`written` flags accounted).
    let tiny = Checkpoint::new(&gd, &mir, NodeId(0), &dup_in, &devices, RecoveryPolicy { pinned: false, max_checkpoint_bytes: 16, tile_elements: 2 });
    assert!(matches!(tiny, Err(RecoveryError::Budget { .. })));

    // Empty Reduce returns identity.
    let mut ge = ComputeGraph::new("empty_red");
    let ei = make_graph_buf(&mut ge, "in", Type::I32, BufferShape::Dense1D(0), BufferLifetime::Input);
    let eo = make_graph_buf(&mut ge, "out", Type::I32, BufferShape::Scalar, BufferLifetime::Output);
    ge.mark_input(ei);
    ge.mark_output(eo);
    ge.add_node(make_node(GraphOp::Reduce { input: ei, op: ScanReduceOp::Add, identity: BufferValue::I32(77) }, vec![ei], eo, BufferShape::Dense1D(0)));
    let ein = BTreeMap::from([(ei, GraphBufferData { shape: BufferShape::Dense1D(0), values: vec![] })]);
    let mut cp_e = Checkpoint::new(&ge, &mir, NodeId(0), &ein, &devices, RecoveryPolicy { pinned: false, max_checkpoint_bytes: usize::MAX, tile_elements: 2 }).expect("cp");
    cp_e.finish_scalar().expect("finish");
    assert_eq!(cp_e.publish().expect("pub").values, vec![Value::I32(77)]);

    // Exclusive PrefixScan rejects mismatched values[0].
    let mut gs = ComputeGraph::new("bad_scan");
    let si = make_graph_buf(&mut gs, "in", Type::I32, BufferShape::Dense1D(2), BufferLifetime::Input);
    let so = make_graph_buf(&mut gs, "out", Type::I32, BufferShape::Dense1D(2), BufferLifetime::Output);
    gs.mark_input(si);
    gs.mark_output(so);
    gs.add_node(make_node(GraphOp::PrefixScan { input: si, op: ScanReduceOp::Add, exclusive: true, identity: BufferValue::I32(10) }, vec![si], so, BufferShape::Dense1D(2)));
    let sin = BTreeMap::from([(si, GraphBufferData { shape: BufferShape::Dense1D(2), values: vec![Value::I32(1), Value::I32(2)] })]);
    let mut cp_s = Checkpoint::new(&gs, &mir, NodeId(0), &sin, &devices, RecoveryPolicy { pinned: false, max_checkpoint_bytes: usize::MAX, tile_elements: 2 }).expect("cp");
    let ts = cp_s.issue().expect("ts").expect("tile");
    assert_eq!(cp_s.complete(&ts, &[Value::I32(99), Value::I32(100)]), Err(RecoveryError::InvalidCompletion));
}
