//! Proof-first tests for Wave 2B Slice 4 M02:
//! 1. Non-differentiable `MirIntrinsic` fails closed (never emits silent `0.0`).
//! 2. Differentiable enum payloads work in forward & reverse AD (finite-difference verified).
//! 3. Loops mutating borrowed `Ref`/`Slice` state under `MemoryBudget::Bytes(_)` work without
//!    failing or corrupting gradients (matching `Unlimited` and finite differences).

use slime_mir::autodiff::{
    build_forward_jvp, build_reverse_grad, build_reverse_vjp, AutodiffOptions, DiffMode,
    MemoryBudget,
};
use slime_mir::ir::{
    AggregateKind, BinOp, ConstValue, Function, MirIntrinsic, Module, Operand, Place, Projection,
    Rvalue, Statement, Terminator,
};
use slime_mir::verify_all;
use slime_mir::span::Span;
use slime_mir::types::{EnumDef, EnumId, FuncId, LocalId, Type, VariantDef};
use slime_vm::{Value, Vm};

fn sp() -> Span {
    Span::synthetic()
}

fn new_fn(m: &mut Module, name: &str, params: &[(&str, Type)], ret: Type) -> (FuncId, slime_mir::BlockId) {
    let mut f = Function::new(name.to_owned(), ret, sp());
    for (pn, ty) in params {
        f.add_param((*pn).to_owned(), ty.clone(), true, sp());
    }
    let entry = f.add_block();
    f.entry_block = entry;
    (m.add_function(f), entry)
}

fn add_local(m: &mut Module, fid: FuncId, name: &str, ty: Type) -> LocalId {
    m.functions[fid.index()].add_local(name.to_owned(), ty, true, sp())
}

fn push_assign(m: &mut Module, fid: FuncId, bb: slime_mir::BlockId, dst: Place, rv: Rvalue) {
    m.functions[fid.index()].blocks[bb.index()].push(Statement::Assign {
        place: dst,
        rvalue: rv,
        span: sp(),
    });
}

fn set_ret(m: &mut Module, fid: FuncId, bb: slime_mir::BlockId, op: Operand) {
    m.functions[fid.index()].blocks[bb.index()].set_term(Terminator::Return {
        value: op,
        span: sp(),
    });
}

fn run_vm(m: &Module, name: &str, args: Vec<Value>) -> Value {
    let mut vm = Vm::new(m);
    vm.call_by_name(name, args).expect("vm call")
}

fn as_f64(v: &Value) -> f64 {
    match v {
        Value::F64(x) => *x,
        other => panic!("expected f64, got {other:?}"),
    }
}

fn as_pair(v: Value) -> (Value, Value) {
    match v {
        Value::Tuple(mut xs) if xs.len() == 2 => {
            let b = xs.pop().expect("b");
            let a = xs.pop().expect("a");
            (a, b)
        }
        other => panic!("expected pair, got {other:?}"),
    }
}

#[test]
fn m02_direct_forward_and_reverse_reject_non_diff_intrinsic_without_silent_zero() {
    // Calling internal `build_forward_jvp` / `build_reverse` directly on a non-diff intrinsic
    // (bypassing `effects::is_allowed_intrinsic`) MUST fail closed, never emit silent `0.0`.
    let mut m = Module::new("non_diff_intr");
    let mut f = Function::new("__bad_intr".to_owned(), Type::F64, sp());
    f.add_param("x".to_owned(), Type::F64, false, sp());
    f.intrinsic = Some(MirIntrinsic::HeapBytes);
    let fid = m.add_function(f);

    let plan = slime_mir::autodiff::DiffPlan {
        root_func: fid,
        call_order: vec![fid],
        active_params: vec![0],
        contracts: Default::default(),
        activity: Default::default(),
        active_ref_params: vec![],
        active_value_params: vec![0],
        diff_return: true,
    };

    let fwd_opts = AutodiffOptions {
        mode: DiffMode::Forward,
        ..Default::default()
    };
    let fwd_err = slime_mir::autodiff::forward::build_forward_jvp(&mut m, fid, &fwd_opts, &plan)
        .expect_err("forward AD must fail closed on non-diff intrinsic");
    assert_eq!(fwd_err.code, "E_AD_UNSUPPORTED_OP");

    let rev_opts = AutodiffOptions {
        mode: DiffMode::ReverseGrad,
        ..Default::default()
    };
    let rev_err = slime_mir::autodiff::reverse::build_reverse(&mut m, fid, &rev_opts, &plan)
        .expect_err("reverse AD must fail closed on non-diff intrinsic");
    assert_eq!(rev_err.code, "E_AD_UNSUPPORTED_OP");
}

#[test]
fn m02_enum_with_differentiable_payload_forward_and_reverse() {
    // enum Shape { Empty, Scale(f64), Pair(f64, f64) }
    // fn eval(x: f64, pick: bool) -> f64 {
    //   let s = if pick { Shape::Scale(x * x) } else { Shape::Pair(x, x + 2.0) };
    //   match s {
    //     Shape::Empty => 0.0,
    //     Shape::Scale(v) => v * 3.0,
    //     Shape::Pair(a, b) => a * b,
    //   }
    // }
    // pick=true:  f(x) = 3x^2, f'(x) = 6x
    // pick=false: f(x) = x(x+2) = x^2 + 2x, f'(x) = 2x + 2
    let mut m = Module::new("enum_ad");
    let eid = m.add_enum(EnumDef {
        id: EnumId(0),
        name: "Shape".to_owned(),
        variants: vec![
            VariantDef { name: "Empty".to_owned(), payload: vec![], span: sp() },
            VariantDef { name: "Scale".to_owned(), payload: vec![Type::F64], span: sp() },
            VariantDef { name: "Pair".to_owned(), payload: vec![Type::F64, Type::F64], span: sp() },
        ],
        is_copy: true,
        span: sp(),
    });
    let (fid, entry) = new_fn(&mut m, "eval", &[("x", Type::F64), ("pick", Type::Bool)], Type::F64);
    let x = LocalId(0);
    let pick = LocalId(1);
    let s = add_local(&mut m, fid, "s", Type::Enum(eid));
    let x2 = add_local(&mut m, fid, "x2", Type::F64);
    let xp2 = add_local(&mut m, fid, "xp2", Type::F64);
    let tag = add_local(&mut m, fid, "tag", Type::U32);
    let v = add_local(&mut m, fid, "v", Type::F64);
    let a = add_local(&mut m, fid, "a", Type::F64);
    let b = add_local(&mut m, fid, "b", Type::F64);
    let res = add_local(&mut m, fid, "res", Type::F64);

    let b_scale = m.functions[fid.index()].add_block();
    let b_pair = m.functions[fid.index()].add_block();
    let b_match = m.functions[fid.index()].add_block();
    let arm_empty = m.functions[fid.index()].add_block();
    let arm_scale = m.functions[fid.index()].add_block();
    let arm_pair = m.functions[fid.index()].add_block();
    let exit = m.functions[fid.index()].add_block();

    m.functions[fid.index()].blocks[entry.index()].set_term(Terminator::Branch {
        cond: Operand::copy_local(pick),
        then_block: b_scale,
        else_block: b_pair,
        span: sp(),
    });

    push_assign(&mut m, fid, b_scale, Place::local(x2), Rvalue::BinaryOp {
        op: BinOp::FMul,
        lhs: Operand::copy_local(x),
        rhs: Operand::copy_local(x),
    });
    push_assign(&mut m, fid, b_scale, Place::local(s), Rvalue::Aggregate {
        kind: AggregateKind::Enum { enum_id: eid, variant: 1 },
        operands: vec![Operand::copy_local(x2)],
    });
    m.functions[fid.index()].blocks[b_scale.index()].set_term(Terminator::Goto(b_match));

    push_assign(&mut m, fid, b_pair, Place::local(xp2), Rvalue::BinaryOp {
        op: BinOp::FAdd,
        lhs: Operand::copy_local(x),
        rhs: Operand::Const(ConstValue::F64(2.0)),
    });
    push_assign(&mut m, fid, b_pair, Place::local(s), Rvalue::Aggregate {
        kind: AggregateKind::Enum { enum_id: eid, variant: 2 },
        operands: vec![Operand::copy_local(x), Operand::copy_local(xp2)],
    });
    m.functions[fid.index()].blocks[b_pair.index()].set_term(Terminator::Goto(b_match));

    push_assign(&mut m, fid, b_match, Place::local(tag), Rvalue::EnumTag(Place::local(s)));
    m.functions[fid.index()].blocks[b_match.index()].set_term(Terminator::SwitchInt {
        discr: Operand::copy_local(tag),
        targets: vec![(0, arm_empty), (1, arm_scale), (2, arm_pair)],
        otherwise: arm_empty,
        span: sp(),
    });

    push_assign(&mut m, fid, arm_empty, Place::local(res), Rvalue::Use(Operand::Const(ConstValue::F64(0.0))));
    m.functions[fid.index()].blocks[arm_empty.index()].set_term(Terminator::Goto(exit));

    push_assign(
        &mut m,
        fid,
        arm_scale,
        Place::local(v),
        Rvalue::Use(Operand::Copy(Place {
            local: s,
            projections: vec![Projection::Downcast(1), Projection::Field(0)],
        })),
    );
    push_assign(&mut m, fid, arm_scale, Place::local(res), Rvalue::BinaryOp {
        op: BinOp::FMul,
        lhs: Operand::copy_local(v),
        rhs: Operand::Const(ConstValue::F64(3.0)),
    });
    m.functions[fid.index()].blocks[arm_scale.index()].set_term(Terminator::Goto(exit));

    push_assign(
        &mut m,
        fid,
        arm_pair,
        Place::local(a),
        Rvalue::Use(Operand::Copy(Place {
            local: s,
            projections: vec![Projection::Downcast(2), Projection::Field(0)],
        })),
    );
    push_assign(
        &mut m,
        fid,
        arm_pair,
        Place::local(b),
        Rvalue::Use(Operand::Copy(Place {
            local: s,
            projections: vec![Projection::Downcast(2), Projection::Field(1)],
        })),
    );
    push_assign(&mut m, fid, arm_pair, Place::local(res), Rvalue::BinaryOp {
        op: BinOp::FMul,
        lhs: Operand::copy_local(a),
        rhs: Operand::copy_local(b),
    });
    m.functions[fid.index()].blocks[arm_pair.index()].set_term(Terminator::Goto(exit));

    set_ret(&mut m, fid, exit, Operand::copy_local(res));
    verify_all(&mut m).expect("verify primal");

    let fwd = build_forward_jvp(
        &mut m,
        fid,
        &AutodiffOptions {
            active_params: Some(vec![0]),
            generated_name: Some("eval_fwd".into()),
            ..Default::default()
        },
    )
    .expect("forward AD on enum payload");
    let rev = build_reverse_grad(
        &mut m,
        fid,
        &AutodiffOptions {
            active_params: Some(vec![0]),
            generated_name: Some("eval_rev".into()),
            ..Default::default()
        },
    )
    .expect("reverse AD on enum payload");
    verify_all(&mut m).expect("verify AD enum functions");

    for &xv in &[2.5_f64, -1.75_f64] {
        for &pick_v in &[true, false] {
            let eps = 1e-6;
            let f_hi = as_f64(&run_vm(&m, "eval", vec![Value::F64(xv + eps), Value::Bool(pick_v)]));
            let f_lo = as_f64(&run_vm(&m, "eval", vec![Value::F64(xv - eps), Value::Bool(pick_v)]));
            let fd = (f_hi - f_lo) / (2.0 * eps);
            let (fy, fdy) = as_pair(run_vm(&m, &fwd.func_name, vec![Value::F64(xv), Value::Bool(pick_v), Value::F64(1.0)]));
            let (ry, rdx) = as_pair(run_vm(&m, &rev.func_name, vec![Value::F64(xv), Value::Bool(pick_v)]));
            assert!((as_f64(&fdy) - fd).abs() < 1e-7, "fwd mismatch x={xv} pick={pick_v}: {} vs {fd}", as_f64(&fdy));
            assert!((as_f64(&rdx) - fd).abs() < 1e-7, "rev mismatch x={xv} pick={pick_v}: {} vs {fd}", as_f64(&rdx));
            assert_eq!(as_f64(&fy).to_bits(), as_f64(&ry).to_bits());
        }
    }
}

#[test]
fn m02_enum_parameter_and_return_vjp() {
    // fn unwrap_or_zero(e: Shape) -> Shape (identity/transform on active enum param + return)
    let mut m = Module::new("enum_param_ret");
    let eid = m.add_enum(EnumDef {
        id: EnumId(0),
        name: "MaybeF".to_owned(),
        variants: vec![
            VariantDef { name: "None".to_owned(), payload: vec![], span: sp() },
            VariantDef { name: "Some".to_owned(), payload: vec![Type::F64], span: sp() },
        ],
        is_copy: true,
        span: sp(),
    });
    let (fid, entry) = new_fn(&mut m, "sq_some", &[("e", Type::Enum(eid))], Type::F64);
    let e = LocalId(0);
    let tag = add_local(&mut m, fid, "tag", Type::U32);
    let v = add_local(&mut m, fid, "v", Type::F64);
    let out = add_local(&mut m, fid, "out", Type::F64);
    let arm_none = m.functions[fid.index()].add_block();
    let arm_some = m.functions[fid.index()].add_block();
    let exit = m.functions[fid.index()].add_block();
    push_assign(&mut m, fid, entry, Place::local(tag), Rvalue::EnumTag(Place::local(e)));
    m.functions[fid.index()].blocks[entry.index()].set_term(Terminator::SwitchInt {
        discr: Operand::copy_local(tag),
        targets: vec![(0, arm_none), (1, arm_some)],
        otherwise: arm_none,
        span: sp(),
    });
    push_assign(&mut m, fid, arm_none, Place::local(out), Rvalue::Use(Operand::Const(ConstValue::F64(1.0))));
    m.functions[fid.index()].blocks[arm_none.index()].set_term(Terminator::Goto(exit));
    push_assign(&mut m, fid, arm_some, Place::local(v), Rvalue::Use(Operand::Copy(Place {
        local: e,
        projections: vec![Projection::Downcast(1), Projection::Field(0)],
    })));
    push_assign(&mut m, fid, arm_some, Place::local(out), Rvalue::BinaryOp {
        op: BinOp::FMul,
        lhs: Operand::copy_local(v),
        rhs: Operand::copy_local(v),
    });
    m.functions[fid.index()].blocks[arm_some.index()].set_term(Terminator::Goto(exit));
    set_ret(&mut m, fid, exit, Operand::copy_local(out));
    verify_all(&mut m).expect("verify primal");

    let rev = build_reverse_vjp(
        &mut m,
        fid,
        &AutodiffOptions {
            generated_name: Some("sq_some_vjp".into()),
            ..Default::default()
        },
    )
    .expect("reverse VJP over enum param");
    verify_all(&mut m).expect("verify VJP");
    let (y, de) = as_pair(run_vm(&m, &rev.func_name, vec![
        Value::Enum { id: eid, variant: 1, payload: vec![Value::F64(3.0)] },
        Value::F64(2.0),
    ]));
    assert!((as_f64(&y) - 9.0).abs() < 1e-12);
    match de {
        Value::Enum { variant: 1, payload, .. } => {
            assert!((as_f64(&payload[0]) - 12.0).abs() < 1e-12, "expected 2*2*3=12, got {:?}", payload[0]);
        }
        other => panic!("expected Some(12.0), got {other:?}"),
    }
    let (yn, den) = as_pair(run_vm(&m, &rev.func_name, vec![
        Value::Enum { id: eid, variant: 0, payload: vec![] },
        Value::F64(2.0),
    ]));
    assert!((as_f64(&yn) - 1.0).abs() < 1e-12);
    assert!(matches!(den, Value::Enum { variant: 0, payload, .. } if payload.is_empty()));
}

#[test]
fn m02_bounded_checkpoint_loop_mutating_ref_param_matches_unlimited() {
    // fn iter_ref(x: f64, acc: &mut f64, steps: i32) -> f64 {
    //   let mut i = 0;
    //   while i < steps { *acc = *acc * x + 0.25; i += 1; }
    //   *acc
    // }
    let mut m = Module::new("cp_mut_ref");
    let rty = Type::Ref { mutable: true, inner: Box::new(Type::F64) };
    let (fid, entry) = new_fn(&mut m, "iter_ref", &[("x", Type::F64), ("acc", rty.clone()), ("steps", Type::I32)], Type::F64);
    let x = LocalId(0);
    let acc = LocalId(1);
    let steps = LocalId(2);
    let i = add_local(&mut m, fid, "i", Type::I32);
    let c = add_local(&mut m, fid, "c", Type::Bool);
    let p = add_local(&mut m, fid, "p", Type::F64);
    let n = add_local(&mut m, fid, "n", Type::F64);
    let res = add_local(&mut m, fid, "res", Type::F64);
    let hdr = m.functions[fid.index()].add_block();
    let body = m.functions[fid.index()].add_block();
    let exit = m.functions[fid.index()].add_block();

    push_assign(&mut m, fid, entry, Place::local(i), Rvalue::Use(Operand::Const(ConstValue::I32(0))));
    m.functions[fid.index()].blocks[entry.index()].set_term(Terminator::Goto(hdr));
    push_assign(&mut m, fid, hdr, Place::local(c), Rvalue::BinaryOp {
        op: BinOp::Lt,
        lhs: Operand::copy_local(i),
        rhs: Operand::copy_local(steps),
    });
    m.functions[fid.index()].blocks[hdr.index()].set_term(Terminator::Branch {
        cond: Operand::copy_local(c),
        then_block: body,
        else_block: exit,
        span: sp(),
    });
    push_assign(&mut m, fid, body, Place::local(p), Rvalue::BinaryOp {
        op: BinOp::FMul,
        lhs: Operand::Copy(Place::local(acc).deref()),
        rhs: Operand::copy_local(x),
    });
    push_assign(&mut m, fid, body, Place::local(n), Rvalue::BinaryOp {
        op: BinOp::FAdd,
        lhs: Operand::copy_local(p),
        rhs: Operand::Const(ConstValue::F64(0.25)),
    });
    push_assign(&mut m, fid, body, Place::local(acc).deref(), Rvalue::Use(Operand::copy_local(n)));
    push_assign(&mut m, fid, body, Place::local(i), Rvalue::BinaryOp {
        op: BinOp::CheckedAdd,
        lhs: Operand::copy_local(i),
        rhs: Operand::Const(ConstValue::I32(1)),
    });
    m.functions[fid.index()].blocks[body.index()].set_term(Terminator::Goto(hdr));
    push_assign(&mut m, fid, exit, Place::local(res), Rvalue::Use(Operand::Copy(Place::local(acc).deref())));
    set_ret(&mut m, fid, exit, Operand::copy_local(res));
    verify_all(&mut m).expect("verify primal");

    let unlim = build_reverse_grad(
        &mut m,
        fid,
        &AutodiffOptions {
            generated_name: Some("iter_ref_u".into()),
            ..Default::default()
        },
    )
    .expect("unlimited");
    let bounded = build_reverse_grad(
        &mut m,
        fid,
        &AutodiffOptions {
            memory_budget: MemoryBudget::Bytes(1024),
            generated_name: Some("iter_ref_b".into()),
            ..Default::default()
        },
    )
    .expect("bounded checkpointing on mut &mut f64 loop");
    verify_all(&mut m).expect("verify bounded");
    assert!(bounded.stats.checkpointed_loops >= 1);
    assert!(bounded.stats.estimated_tape_bytes <= 1024);

    // Driver calling with a local `acc_val` and `adj_acc_val`.
    let make_driver = |m: &mut Module, dname: &str, callee: FuncId| {
        let (df, db) = new_fn(m, dname, &[("x", Type::F64), ("a0", Type::F64), ("steps", Type::I32)], Type::Tuple(vec![Type::F64, Type::F64, Type::F64]));
        let a = add_local(m, df, "a", Type::F64);
        let da = add_local(m, df, "da", Type::F64);
        let ar = add_local(m, df, "ar", rty.clone());
        let dar = add_local(m, df, "dar", rty.clone());
        let pair = add_local(m, df, "pair", Type::Tuple(vec![Type::F64, Type::F64]));
        let ret = add_local(m, df, "ret", Type::Tuple(vec![Type::F64, Type::F64, Type::F64]));
        let after = m.functions[df.index()].add_block();
        push_assign(m, df, db, Place::local(a), Rvalue::Use(Operand::copy_local(LocalId(1))));
        push_assign(m, df, db, Place::local(da), Rvalue::Use(Operand::Const(ConstValue::F64(0.0))));
        push_assign(m, df, db, Place::local(ar), Rvalue::Borrow { mutable: true, place: Place::local(a) });
        push_assign(m, df, db, Place::local(dar), Rvalue::Borrow { mutable: true, place: Place::local(da) });
        m.functions[df.index()].blocks[db.index()].set_term(Terminator::Call {
            callee: Operand::FuncRef(callee),
            args: vec![Operand::copy_local(LocalId(0)), Operand::move_local(ar), Operand::copy_local(LocalId(2)), Operand::move_local(dar)],
            dst: Some(Place::local(pair)),
            next: after,
            span: sp(),
        });
        push_assign(m, df, after, Place::local(ret), Rvalue::Aggregate {
            kind: AggregateKind::Tuple,
            operands: vec![
                Operand::Copy(Place::local(pair).field(0)),
                Operand::Copy(Place::local(pair).field(1)),
                Operand::copy_local(da),
            ],
        });
        set_ret(m, df, after, Operand::copy_local(ret));
    };
    make_driver(&mut m, "drv_u", unlim.func_id);
    make_driver(&mut m, "drv_b", bounded.func_id);
    verify_all(&mut m).expect("verify drivers");

    let u = run_vm(&m, "drv_u", vec![Value::F64(1.2), Value::F64(0.5), Value::I32(12)]);
    let b = run_vm(&m, "drv_b", vec![Value::F64(1.2), Value::F64(0.5), Value::I32(12)]);
    assert_eq!(u, b, "bounded mut-ref loop must match unlimited bit-for-bit");
}

#[test]
fn m02_bounded_checkpoint_loop_mutating_slice_write_only_matches_unlimited() {
    // fn write_sq(x: f64, out: &mut [f64], src: &[f64]) -> f64 {
    //   let mut s = 0.0;
    //   let mut i = 0;
    //   while i < src.len() {
    //     let v = src[i] * x;
    //     out[i] = v * v;
    //     s = s + out[i];
    //     i += 1;
    //   }
    //   s
    // }
    let mut m = Module::new("cp_mut_slice");
    let msl = Type::Slice { mutable: true, elem: Box::new(Type::F64) };
    let rsl = Type::Slice { mutable: false, elem: Box::new(Type::F64) };
    let (fid, entry) = new_fn(&mut m, "wr_slice", &[("x", Type::F64), ("out", msl.clone()), ("src", rsl.clone())], Type::F64);
    let x = LocalId(0);
    let out = LocalId(1);
    let src = LocalId(2);
    let n = add_local(&mut m, fid, "n", Type::U32);
    let i = add_local(&mut m, fid, "i", Type::U32);
    let c = add_local(&mut m, fid, "c", Type::Bool);
    let s = add_local(&mut m, fid, "s", Type::F64);
    let v = add_local(&mut m, fid, "v", Type::F64);
    let v2 = add_local(&mut m, fid, "v2", Type::F64);
    let hdr = m.functions[fid.index()].add_block();
    let body = m.functions[fid.index()].add_block();
    let exit = m.functions[fid.index()].add_block();

    push_assign(&mut m, fid, entry, Place::local(n), Rvalue::Len(Place::local(src)));
    push_assign(&mut m, fid, entry, Place::local(i), Rvalue::Use(Operand::Const(ConstValue::U32(0))));
    push_assign(&mut m, fid, entry, Place::local(s), Rvalue::Use(Operand::Const(ConstValue::F64(0.0))));
    m.functions[fid.index()].blocks[entry.index()].set_term(Terminator::Goto(hdr));
    push_assign(&mut m, fid, hdr, Place::local(c), Rvalue::BinaryOp {
        op: BinOp::Lt,
        lhs: Operand::copy_local(i),
        rhs: Operand::copy_local(n),
    });
    m.functions[fid.index()].blocks[hdr.index()].set_term(Terminator::Branch {
        cond: Operand::copy_local(c),
        then_block: body,
        else_block: exit,
        span: sp(),
    });
    push_assign(&mut m, fid, body, Place::local(v), Rvalue::BinaryOp {
        op: BinOp::FMul,
        lhs: Operand::Copy(Place::local(src).index(i)),
        rhs: Operand::copy_local(x),
    });
    push_assign(&mut m, fid, body, Place::local(v2), Rvalue::BinaryOp {
        op: BinOp::FMul,
        lhs: Operand::copy_local(v),
        rhs: Operand::copy_local(v),
    });
    push_assign(&mut m, fid, body, Place::local(out).index(i), Rvalue::Use(Operand::copy_local(v2)));
    push_assign(&mut m, fid, body, Place::local(s), Rvalue::BinaryOp {
        op: BinOp::FAdd,
        lhs: Operand::copy_local(s),
        rhs: Operand::copy_local(v2),
    });
    push_assign(&mut m, fid, body, Place::local(i), Rvalue::BinaryOp {
        op: BinOp::CheckedAdd,
        lhs: Operand::copy_local(i),
        rhs: Operand::Const(ConstValue::U32(1)),
    });
    m.functions[fid.index()].blocks[body.index()].set_term(Terminator::Goto(hdr));
    set_ret(&mut m, fid, exit, Operand::copy_local(s));
    verify_all(&mut m).expect("verify primal");

    let unlim = build_reverse_grad(
        &mut m,
        fid,
        &AutodiffOptions {
            generated_name: Some("wr_slice_u".into()),
            ..Default::default()
        },
    )
    .expect("unlimited");
    let bounded = build_reverse_grad(
        &mut m,
        fid,
        &AutodiffOptions {
            memory_budget: MemoryBudget::Bytes(1024),
            generated_name: Some("wr_slice_b".into()),
            ..Default::default()
        },
    )
    .expect("bounded checkpointing on write-only mut slice loop");
    verify_all(&mut m).expect("verify bounded");
    assert!(bounded.stats.checkpointed_loops >= 1);

    let arr_ty = Type::Array(Box::new(Type::F64), 4);
    let make_driver = |m: &mut Module, dname: &str, callee: FuncId| {
        let (df, db) = new_fn(m, dname, &[("x", Type::F64)], Type::Tuple(vec![Type::F64, Type::F64, arr_ty.clone()]));
        let src_a = add_local(m, df, "src_a", arr_ty.clone());
        let out_a = add_local(m, df, "out_a", arr_ty.clone());
        let d_out = add_local(m, df, "d_out", arr_ty.clone());
        let d_src = add_local(m, df, "d_src", arr_ty.clone());
        let s_out = add_local(m, df, "s_out", msl.clone());
        let s_src = add_local(m, df, "s_src", rsl.clone());
        let s_dout = add_local(m, df, "s_dout", msl.clone());
        let s_dsrc = add_local(m, df, "s_dsrc", msl.clone());
        let pair = add_local(m, df, "pair", Type::Tuple(vec![Type::F64, Type::F64]));
        let ret = add_local(m, df, "ret", Type::Tuple(vec![Type::F64, Type::F64, arr_ty.clone()]));
        let after = m.functions[df.index()].add_block();
        let zeros = vec![Operand::Const(ConstValue::F64(0.0)); 4];
        push_assign(m, df, db, Place::local(src_a), Rvalue::Aggregate {
            kind: AggregateKind::Array(Type::F64),
            operands: vec![
                Operand::Const(ConstValue::F64(1.0)),
                Operand::Const(ConstValue::F64(2.0)),
                Operand::Const(ConstValue::F64(-1.5)),
                Operand::Const(ConstValue::F64(0.5)),
            ],
        });
        push_assign(m, df, db, Place::local(out_a), Rvalue::Aggregate { kind: AggregateKind::Array(Type::F64), operands: zeros.clone() });
        push_assign(m, df, db, Place::local(d_out), Rvalue::Aggregate { kind: AggregateKind::Array(Type::F64), operands: zeros.clone() });
        push_assign(m, df, db, Place::local(d_src), Rvalue::Aggregate { kind: AggregateKind::Array(Type::F64), operands: zeros });
        push_assign(m, df, db, Place::local(s_out), Rvalue::Subslice { place: Place::local(out_a), start: Operand::Const(ConstValue::U64(0)), end: Operand::Const(ConstValue::U64(4)), mutable: true });
        push_assign(m, df, db, Place::local(s_src), Rvalue::Subslice { place: Place::local(src_a), start: Operand::Const(ConstValue::U64(0)), end: Operand::Const(ConstValue::U64(4)), mutable: false });
        push_assign(m, df, db, Place::local(s_dout), Rvalue::Subslice { place: Place::local(d_out), start: Operand::Const(ConstValue::U64(0)), end: Operand::Const(ConstValue::U64(4)), mutable: true });
        push_assign(m, df, db, Place::local(s_dsrc), Rvalue::Subslice { place: Place::local(d_src), start: Operand::Const(ConstValue::U64(0)), end: Operand::Const(ConstValue::U64(4)), mutable: true });
        m.functions[df.index()].blocks[db.index()].set_term(Terminator::Call {
            callee: Operand::FuncRef(callee),
            args: vec![
                Operand::copy_local(LocalId(0)),
                Operand::move_local(s_out),
                Operand::copy_local(s_src),
                Operand::move_local(s_dout),
                Operand::move_local(s_dsrc),
            ],
            dst: Some(Place::local(pair)),
            next: after,
            span: sp(),
        });
        push_assign(m, df, after, Place::local(ret), Rvalue::Aggregate {
            kind: AggregateKind::Tuple,
            operands: vec![
                Operand::Copy(Place::local(pair).field(0)),
                Operand::Copy(Place::local(pair).field(1)),
                Operand::copy_local(d_src),
            ],
        });
        set_ret(m, df, after, Operand::copy_local(ret));
    };
    make_driver(&mut m, "drv_su", unlim.func_id);
    make_driver(&mut m, "drv_sb", bounded.func_id);
    verify_all(&mut m).expect("verify slice drivers");

    let u = run_vm(&m, "drv_su", vec![Value::F64(1.5)]);
    let b = run_vm(&m, "drv_sb", vec![Value::F64(1.5)]);
    assert_eq!(u, b, "bounded write-only mut slice loop must match unlimited");
}

#[test]
fn m02_recursive_enum_and_read_write_mut_slice_fail_closed() {
    use slime_mir::types::{EnumDef, EnumId, VariantDef};
    // 1. Recursive enum rejected cleanly with E_AD_UNSUPPORTED_TYPE.
    let mut mr = Module::new("rec_enum");
    let eid = mr.add_enum(EnumDef {
        id: EnumId(0),
        name: "Rec".into(),
        variants: vec![
            VariantDef { name: "End".into(), payload: vec![], span: sp() },
            VariantDef { name: "Node".into(), payload: vec![Type::F64, Type::Enum(EnumId(0))], span: sp() },
        ],
        is_copy: false,
        span: sp(),
    });
    let (rfid, rb) = new_fn(&mut mr, "use_rec", &[("e", Type::Enum(eid))], Type::F64);
    set_ret(&mut mr, rfid, rb, Operand::Const(ConstValue::F64(0.0)));
    let err = build_forward_jvp(&mut mr, rfid, &AutodiffOptions::default())
        .expect_err("recursive enum must fail closed");
    assert_eq!(err.code, "E_AD_UNSUPPORTED_TYPE");

    // 2. Read-and-write mutable slice loop (`s[i] = s[i] * x`) rejected under MemoryBudget::Bytes.
    let mut ms = Module::new("rw_slice");
    let msl = Type::Slice { mutable: true, elem: Box::new(Type::F64) };
    let (sfid, entry) = new_fn(&mut ms, "scale_in_place", &[("x", Type::F64), ("s", msl)], Type::F64);
    let x = LocalId(0);
    let s = LocalId(1);
    let n = add_local(&mut ms, sfid, "n", Type::U32);
    let i = add_local(&mut ms, sfid, "i", Type::U32);
    let c = add_local(&mut ms, sfid, "c", Type::Bool);
    let t = add_local(&mut ms, sfid, "t", Type::F64);
    let acc = add_local(&mut ms, sfid, "acc", Type::F64);
    let hdr = ms.functions[sfid.index()].add_block();
    let body = ms.functions[sfid.index()].add_block();
    let exit = ms.functions[sfid.index()].add_block();
    push_assign(&mut ms, sfid, entry, Place::local(n), Rvalue::Len(Place::local(s)));
    push_assign(&mut ms, sfid, entry, Place::local(i), Rvalue::Use(Operand::Const(ConstValue::U32(0))));
    push_assign(&mut ms, sfid, entry, Place::local(acc), Rvalue::Use(Operand::Const(ConstValue::F64(0.0))));
    ms.functions[sfid.index()].blocks[entry.index()].set_term(Terminator::Goto(hdr));
    push_assign(&mut ms, sfid, hdr, Place::local(c), Rvalue::BinaryOp {
        op: BinOp::Lt,
        lhs: Operand::copy_local(i),
        rhs: Operand::copy_local(n),
    });
    ms.functions[sfid.index()].blocks[hdr.index()].set_term(Terminator::Branch {
        cond: Operand::copy_local(c),
        then_block: body,
        else_block: exit,
        span: sp(),
    });
    push_assign(&mut ms, sfid, body, Place::local(t), Rvalue::BinaryOp {
        op: BinOp::FMul,
        lhs: Operand::Copy(Place::local(s).index(i)),
        rhs: Operand::copy_local(x),
    });
    push_assign(&mut ms, sfid, body, Place::local(s).index(i), Rvalue::Use(Operand::copy_local(t)));
    push_assign(&mut ms, sfid, body, Place::local(acc), Rvalue::BinaryOp {
        op: BinOp::FAdd,
        lhs: Operand::copy_local(acc),
        rhs: Operand::copy_local(t),
    });
    push_assign(&mut ms, sfid, body, Place::local(i), Rvalue::BinaryOp {
        op: BinOp::CheckedAdd,
        lhs: Operand::copy_local(i),
        rhs: Operand::Const(ConstValue::U32(1)),
    });
    ms.functions[sfid.index()].blocks[body.index()].set_term(Terminator::Goto(hdr));
    set_ret(&mut ms, sfid, exit, Operand::copy_local(acc));
    verify_all(&mut ms).expect("verify rw slice");

    let err = build_reverse_grad(
        &mut ms,
        sfid,
        &AutodiffOptions {
            memory_budget: MemoryBudget::Bytes(1024),
            ..Default::default()
        },
    )
    .expect_err("read-write mut slice loop must fail closed under MemoryBudget::Bytes");
    assert_eq!(err.code, "E_AD_BUDGET_EXCEEDED");
}

#[test]
fn m02_enum_payload_matches_central_finite_differences() {
    use slime_mir::types::{EnumDef, EnumId, VariantDef};
    // enum Shape { Empty, Scaled(f64) }
    // f(x, flag) = match (if flag { Scaled(x*x + 2*x) } else { Empty }) { Scaled(v) => v*v, Empty => 0.0 }
    let mut m = Module::new("enum_fd");
    let eid = m.add_enum(EnumDef {
        id: EnumId(0),
        name: "Shape".into(),
        variants: vec![
            VariantDef { name: "Empty".into(), payload: vec![], span: sp() },
            VariantDef { name: "Scaled".into(), payload: vec![Type::F64], span: sp() },
        ],
        is_copy: true,
        span: sp(),
    });
    let (fid, entry) = new_fn(&mut m, "shape_loss", &[("x", Type::F64), ("flag", Type::Bool)], Type::F64);
    let x = LocalId(0);
    let flag = LocalId(1);
    let xx = add_local(&mut m, fid, "xx", Type::F64);
    let tx = add_local(&mut m, fid, "tx", Type::F64);
    let u = add_local(&mut m, fid, "u", Type::F64);
    let sh = add_local(&mut m, fid, "sh", Type::Enum(eid));
    let tag = add_local(&mut m, fid, "tag", Type::U32);
    let is_s = add_local(&mut m, fid, "is_s", Type::Bool);
    let v = add_local(&mut m, fid, "v", Type::F64);
    let out = add_local(&mut m, fid, "out", Type::F64);
    let b_some = m.functions[fid.index()].add_block();
    let b_none = m.functions[fid.index()].add_block();
    let b_match = m.functions[fid.index()].add_block();
    let b_use = m.functions[fid.index()].add_block();
    let b_zero = m.functions[fid.index()].add_block();
    let b_ret = m.functions[fid.index()].add_block();

    m.functions[fid.index()].blocks[entry.index()].set_term(Terminator::Branch {
        cond: Operand::copy_local(flag),
        then_block: b_some,
        else_block: b_none,
        span: sp(),
    });
    push_assign(&mut m, fid, b_some, Place::local(xx), Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(x), rhs: Operand::copy_local(x) });
    push_assign(&mut m, fid, b_some, Place::local(tx), Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(x), rhs: Operand::Const(ConstValue::F64(2.0)) });
    push_assign(&mut m, fid, b_some, Place::local(u), Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::copy_local(xx), rhs: Operand::copy_local(tx) });
    push_assign(&mut m, fid, b_some, Place::local(sh), Rvalue::Aggregate { kind: AggregateKind::Enum { enum_id: eid, variant: 1 }, operands: vec![Operand::copy_local(u)] });
    m.functions[fid.index()].blocks[b_some.index()].set_term(Terminator::Goto(b_match));
    push_assign(&mut m, fid, b_none, Place::local(sh), Rvalue::Aggregate { kind: AggregateKind::Enum { enum_id: eid, variant: 0 }, operands: vec![] });
    m.functions[fid.index()].blocks[b_none.index()].set_term(Terminator::Goto(b_match));
    push_assign(&mut m, fid, b_match, Place::local(tag), Rvalue::EnumTag(Place::local(sh)));
    push_assign(&mut m, fid, b_match, Place::local(is_s), Rvalue::BinaryOp { op: BinOp::Eq, lhs: Operand::copy_local(tag), rhs: Operand::Const(ConstValue::U32(1)) });
    m.functions[fid.index()].blocks[b_match.index()].set_term(Terminator::Branch { cond: Operand::copy_local(is_s), then_block: b_use, else_block: b_zero, span: sp() });
    push_assign(&mut m, fid, b_use, Place::local(v), Rvalue::Use(Operand::Copy(Place::local(sh).downcast(1).field(0))));
    push_assign(&mut m, fid, b_use, Place::local(out), Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(v), rhs: Operand::copy_local(v) });
    m.functions[fid.index()].blocks[b_use.index()].set_term(Terminator::Goto(b_ret));
    push_assign(&mut m, fid, b_zero, Place::local(out), Rvalue::Use(Operand::Const(ConstValue::F64(0.0))));
    m.functions[fid.index()].blocks[b_zero.index()].set_term(Terminator::Goto(b_ret));
    set_ret(&mut m, fid, b_ret, Operand::copy_local(out));
    verify_all(&mut m).expect("verify enum_fd");

    let fwd = build_forward_jvp(&mut m, fid, &AutodiffOptions { active_params: Some(vec![0]), ..Default::default() }).expect("fwd");
    let rev = build_reverse_grad(&mut m, fid, &AutodiffOptions { active_params: Some(vec![0]), ..Default::default() }).expect("rev");
    verify_all(&mut m).expect("verify enum_fd ad");

    let x0 = 1.75f64;
    let h = 1e-6f64;
    for flag_v in [true, false] {
        let f_plus = match run_vm(&m, "shape_loss", vec![Value::F64(x0 + h), Value::Bool(flag_v)]) { Value::F64(g) => g, o => panic!("{o:?}") };
        let f_minus = match run_vm(&m, "shape_loss", vec![Value::F64(x0 - h), Value::Bool(flag_v)]) { Value::F64(g) => g, o => panic!("{o:?}") };
        let fd = (f_plus - f_minus) / (2.0 * h);
        let (_, df) = match run_vm(&m, &fwd.func_name, vec![Value::F64(x0), Value::Bool(flag_v), Value::F64(1.0)]) {
            Value::Tuple(vs) => (vs[0].clone(), vs[1].clone()),
            o => panic!("{o:?}"),
        };
        let (_, dr) = match run_vm(&m, &rev.func_name, vec![Value::F64(x0), Value::Bool(flag_v)]) {
            Value::Tuple(vs) => (vs[0].clone(), vs[1].clone()),
            o => panic!("{o:?}"),
        };
        let df = match df { Value::F64(g) => g, o => panic!("{o:?}") };
        let dr = match dr { Value::F64(g) => g, o => panic!("{o:?}") };
        assert!((df - fd).abs() < 1e-5, "flag={flag_v} fwd={df} fd={fd}");
        assert!((dr - fd).abs() < 1e-5, "flag={flag_v} rev={dr} fd={fd}");
        assert!((df - dr).abs() < 1e-12, "flag={flag_v} fwd={df} rev={dr}");
    }
}
