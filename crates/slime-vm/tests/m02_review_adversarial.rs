//! Independent blind adversarial tests for M02 (`slime_mir::autodiff`).
//!
//! Written purely from `docs/v0.1.0/work/M02.md` and static audit of
//! `crates/slime-mir/src/autodiff/` without running Cargo builds yet.

use slime_mir::autodiff::{
    build_forward_jvp, build_reverse_grad, differentiate_function, AutodiffOptions, MemoryBudget,
};
use slime_mir::{
    layout::type_size_align, verify_all, AggregateKind, BinOp, BlockId, ConstValue, FieldDef,
    Function, LayoutRule, LocalId, MirIntrinsic, Module, Operand, Place, Rvalue, Span, Statement,
    StructDef, StructId, TableDef, TableId, Terminator, Type,
};
use slime_vm::{Value, Vm};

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

fn add_intrinsic_stub(
    module: &mut Module,
    name: &str,
    ty: Type,
    intr: MirIntrinsic,
) -> slime_mir::FuncId {
    let mut f = Function::new(name, ty.clone(), sp());
    f.add_param("x", ty, false, sp());
    f.intrinsic = Some(intr);
    let b = f.add_block();
    f.blocks[b.index()].set_term(Terminator::Unreachable { span: sp() });
    module.add_function(f)
}

fn push_assign(m: &mut Module, fid: slime_mir::FuncId, b: BlockId, dst: LocalId, rv: Rvalue) {
    m.functions[fid.index()].blocks[b.index()].push(Statement::Assign {
        place: Place::local(dst),
        rvalue: rv,
        span: sp(),
    });
}

fn local(m: &mut Module, fid: slime_mir::FuncId, name: &str, ty: Type) -> LocalId {
    m.functions[fid.index()].add_local(name, ty, true, sp())
}

fn set_ret(m: &mut Module, fid: slime_mir::FuncId, b: BlockId, op: Operand) {
    m.functions[fid.index()].blocks[b.index()].set_term(Terminator::Return {
        value: op,
        span: sp(),
    });
}

fn run_vm(m: &Module, name: &str, args: Vec<Value>) -> Value {
    let mut vm = Vm::new(m);
    vm.call_by_name(name, args)
        .unwrap_or_else(|e| panic!("VM `{name}` failed: {e}"))
}

fn as_f64(v: &Value) -> f64 {
    match v {
        Value::F64(x) => *x,
        Value::F32(x) => *x as f64,
        other => panic!("expected float, got {other:?}"),
    }
}

fn as_pair(v: Value) -> (Value, Value) {
    match v {
        Value::Tuple(mut xs) if xs.len() == 2 => {
            let b = xs.pop().expect("pair[1]");
            let a = xs.pop().expect("pair[0]");
            (a, b)
        }
        other => panic!("expected 2-tuple, got {other:?}"),
    }
}

fn assert_close(label: &str, ad: f64, expected: f64, abs_tol: f64, rel_tol: f64) {
    let err = (ad - expected).abs();
    let lim = abs_tol + rel_tol * ad.abs().max(expected.abs());
    assert!(
        err <= lim,
        "{label}: ad={ad:.15e}, expected={expected:.15e}, err={err:.3e} > tol={lim:.3e}"
    );
}

#[test]
fn adv_saved_needs_call_dst_reused_slot_and_mut_borrow_overwrite() {
    // 1. Acyclic: y = x * x; x = asin(z); return y + x  (x overwritten by Terminator::Call dst).
    {
        let mut m = Module::new("adv_call_dst_acyclic");
        let asin_id = add_intrinsic_stub(&mut m, "asin_f64", Type::F64, MirIntrinsic::FAsinF64);
        let (fid, b0) = new_fn(&mut m, "f", &[("x", Type::F64), ("z", Type::F64)], Type::F64);
        let y = local(&mut m, fid, "y", Type::F64);
        let out = local(&mut m, fid, "out", Type::F64);
        let b1 = m.functions[fid.index()].add_block();
        push_assign(
            &mut m,
            fid,
            b0,
            y,
            Rvalue::BinaryOp {
                op: BinOp::FMul,
                lhs: Operand::copy_local(LocalId(0)),
                rhs: Operand::copy_local(LocalId(0)),
            },
        );
        m.functions[fid.index()].blocks[b0.index()].set_term(Terminator::Call {
            callee: Operand::FuncRef(asin_id),
            args: vec![Operand::copy_local(LocalId(1))],
            dst: Some(Place::local(LocalId(0))),
            next: b1,
            span: sp(),
        });
        push_assign(
            &mut m,
            fid,
            b1,
            out,
            Rvalue::BinaryOp {
                op: BinOp::FAdd,
                lhs: Operand::copy_local(y),
                rhs: Operand::copy_local(LocalId(0)),
            },
        );
        set_ret(&mut m, fid, b1, Operand::copy_local(out));

        let rev = build_reverse_grad(&mut m, fid, &AutodiffOptions::default()).expect("rev");
        verify_all(&mut m).expect("verify");
        let x = 2.0_f64;
        let z = 0.5_f64;
        let (ry, grads) = as_pair(run_vm(&m, &rev.func_name, vec![Value::F64(x), Value::F64(z)]));
        assert_close("call_dst_primal", as_f64(&ry), x * x + z.asin(), 1e-12, 1e-12);
        let Value::Tuple(gs) = grads else {
            panic!("expected 2-tuple grads")
        };
        assert_close("call_dst_dx", as_f64(&gs[0]), 2.0 * x, 1e-12, 1e-12);
        assert_close(
            "call_dst_dz",
            as_f64(&gs[1]),
            1.0 / (1.0 - z * z).sqrt(),
            1e-12,
            1e-12,
        );
    }

    // 2. Same block: y = x * x; x = asin(x); return y + x (intrinsic reuses prior slot for x).
    {
        let mut m = Module::new("adv_intr_reused_slot");
        let asin_id = add_intrinsic_stub(&mut m, "asin_f64", Type::F64, MirIntrinsic::FAsinF64);
        let (fid, b0) = new_fn(&mut m, "f", &[("x", Type::F64)], Type::F64);
        let y = local(&mut m, fid, "y", Type::F64);
        let out = local(&mut m, fid, "out", Type::F64);
        let b1 = m.functions[fid.index()].add_block();
        push_assign(
            &mut m,
            fid,
            b0,
            y,
            Rvalue::BinaryOp {
                op: BinOp::FMul,
                lhs: Operand::copy_local(LocalId(0)),
                rhs: Operand::copy_local(LocalId(0)),
            },
        );
        m.functions[fid.index()].blocks[b0.index()].set_term(Terminator::Call {
            callee: Operand::FuncRef(asin_id),
            args: vec![Operand::copy_local(LocalId(0))],
            dst: Some(Place::local(LocalId(0))),
            next: b1,
            span: sp(),
        });
        push_assign(
            &mut m,
            fid,
            b1,
            out,
            Rvalue::BinaryOp {
                op: BinOp::FAdd,
                lhs: Operand::copy_local(y),
                rhs: Operand::copy_local(LocalId(0)),
            },
        );
        set_ret(&mut m, fid, b1, Operand::copy_local(out));

        let rev = build_reverse_grad(&mut m, fid, &AutodiffOptions::default()).expect("rev");
        verify_all(&mut m).expect("verify");
        let x = 0.6_f64;
        let (ry, rdx) = as_pair(run_vm(&m, &rev.func_name, vec![Value::F64(x)]));
        assert_close("intr_reused_primal", as_f64(&ry), x * x + x.asin(), 1e-12, 1e-12);
        let expected_dx = 2.0 * x + 1.0 / (1.0 - x * x).sqrt();
        assert_close("intr_reused_dx", as_f64(&rdx), expected_dx, 1e-12, 1e-12);
    }

    // 3. Mutable borrow overwrite after FMul: y = x * x; r = &mut x; *r = 10.0; return y.
    {
        let mut m = Module::new("adv_mut_borrow_clobber");
        let (fid, b0) = new_fn(&mut m, "f", &[("x", Type::F64)], Type::F64);
        let y = local(&mut m, fid, "y", Type::F64);
        let r = local(
            &mut m,
            fid,
            "r",
            Type::Ref {
                mutable: true,
                inner: Box::new(Type::F64),
            },
        );
        push_assign(
            &mut m,
            fid,
            b0,
            y,
            Rvalue::BinaryOp {
                op: BinOp::FMul,
                lhs: Operand::copy_local(LocalId(0)),
                rhs: Operand::copy_local(LocalId(0)),
            },
        );
        push_assign(
            &mut m,
            fid,
            b0,
            r,
            Rvalue::Borrow {
                mutable: true,
                place: Place::local(LocalId(0)),
            },
        );
        m.functions[fid.index()].blocks[b0.index()].push(Statement::Assign {
            place: Place::local(r).deref(),
            rvalue: Rvalue::Use(Operand::Const(ConstValue::F64(10.0))),
            span: sp(),
        });
        set_ret(&mut m, fid, b0, Operand::copy_local(y));

        verify_all(&mut m).expect("primal verify");
        let rev = build_reverse_grad(&mut m, fid, &AutodiffOptions::default()).expect("rev");
        verify_all(&mut m).expect("rev verify");
        let x = 2.5_f64;
        let (ry, rdx) = as_pair(run_vm(&m, &rev.func_name, vec![Value::F64(x)]));
        assert_close("borrow_clobber_primal", as_f64(&ry), x * x, 1e-12, 1e-12);
        assert_close("borrow_clobber_dx", as_f64(&rdx), 2.0 * x, 1e-12, 1e-12);
    }

    // 4. Loop block: y = x * x; x = asin(z); acc += y + x (check_written_after must see Call dst).
    {
        let mut m = Module::new("adv_loop_call_dst");
        let asin_id = add_intrinsic_stub(&mut m, "asin_f64", Type::F64, MirIntrinsic::FAsinF64);
        let (fid, entry) = new_fn(&mut m, "f", &[("x", Type::F64), ("z", Type::F64)], Type::F64);
        let i = local(&mut m, fid, "i", Type::I32);
        let acc = local(&mut m, fid, "acc", Type::F64);
        let cond = local(&mut m, fid, "cond", Type::Bool);
        let y = local(&mut m, fid, "y", Type::F64);
        let tmp = local(&mut m, fid, "tmp", Type::F64);
        let hdr = m.functions[fid.index()].add_block();
        let body = m.functions[fid.index()].add_block();
        let body2 = m.functions[fid.index()].add_block();
        let exit = m.functions[fid.index()].add_block();
        push_assign(&mut m, fid, entry, i, Rvalue::Use(Operand::Const(ConstValue::I32(0))));
        push_assign(&mut m, fid, entry, acc, Rvalue::Use(Operand::Const(ConstValue::F64(0.0))));
        m.functions[fid.index()].blocks[entry.index()].set_term(Terminator::Goto(hdr));
        push_assign(
            &mut m,
            fid,
            hdr,
            cond,
            Rvalue::BinaryOp {
                op: BinOp::Lt,
                lhs: Operand::copy_local(i),
                rhs: Operand::Const(ConstValue::I32(2)),
            },
        );
        m.functions[fid.index()].blocks[hdr.index()].set_term(Terminator::Branch {
            cond: Operand::copy_local(cond),
            then_block: body,
            else_block: exit,
            span: sp(),
        });
        push_assign(
            &mut m,
            fid,
            body,
            y,
            Rvalue::BinaryOp {
                op: BinOp::FMul,
                lhs: Operand::copy_local(LocalId(0)),
                rhs: Operand::copy_local(LocalId(0)),
            },
        );
        m.functions[fid.index()].blocks[body.index()].set_term(Terminator::Call {
            callee: Operand::FuncRef(asin_id),
            args: vec![Operand::copy_local(LocalId(1))],
            dst: Some(Place::local(LocalId(0))),
            next: body2,
            span: sp(),
        });
        push_assign(
            &mut m,
            fid,
            body2,
            tmp,
            Rvalue::BinaryOp {
                op: BinOp::FAdd,
                lhs: Operand::copy_local(y),
                rhs: Operand::copy_local(LocalId(0)),
            },
        );
        push_assign(
            &mut m,
            fid,
            body2,
            acc,
            Rvalue::BinaryOp {
                op: BinOp::FAdd,
                lhs: Operand::copy_local(acc),
                rhs: Operand::copy_local(tmp),
            },
        );
        push_assign(
            &mut m,
            fid,
            body2,
            i,
            Rvalue::BinaryOp {
                op: BinOp::CheckedAdd,
                lhs: Operand::copy_local(i),
                rhs: Operand::Const(ConstValue::I32(1)),
            },
        );
        m.functions[fid.index()].blocks[body2.index()].set_term(Terminator::Goto(hdr));
        set_ret(&mut m, fid, exit, Operand::copy_local(acc));

        let rev = build_reverse_grad(&mut m, fid, &AutodiffOptions::default()).expect("rev");
        verify_all(&mut m).expect("verify");
        let x = 2.0_f64;
        let z = 0.5_f64;
        let (_ry, grads) = as_pair(run_vm(&m, &rev.func_name, vec![Value::F64(x), Value::F64(z)]));
        let Value::Tuple(gs) = grads else {
            panic!("expected 2-tuple grads")
        };
        // iter 0 uses x=2.0 (d/dx = 4.0); iter 1 uses x=asin(0.5) (independent of initial x).
        assert_close("loop_call_dst_dx", as_f64(&gs[0]), 2.0 * x, 1e-12, 1e-12);
    }
}

#[test]
fn adv_checkpoint_ret_local_bypass_partial_def_and_abi_budget() {
    // 1. Checkpointed loop returning accumulator directly (ret_local is in live_state)
    //    AND checking actual ABI byte size of checkpoint + window buffers <= budget.
    {
        let mut m = Module::new("adv_cp_ret_accum");
        let (fid, entry) = new_fn(&mut m, "sum_sq", &[("x", Type::F64)], Type::F64);
        let acc = local(&mut m, fid, "acc", Type::F64);
        let i = local(&mut m, fid, "i", Type::I32);
        let cond = local(&mut m, fid, "cond", Type::Bool);
        let sq = local(&mut m, fid, "sq", Type::F64);
        let hdr = m.functions[fid.index()].add_block();
        let body = m.functions[fid.index()].add_block();
        let exit = m.functions[fid.index()].add_block();
        push_assign(&mut m, fid, entry, acc, Rvalue::Use(Operand::Const(ConstValue::F64(0.0))));
        push_assign(&mut m, fid, entry, i, Rvalue::Use(Operand::Const(ConstValue::I32(0))));
        m.functions[fid.index()].blocks[entry.index()].set_term(Terminator::Goto(hdr));
        push_assign(
            &mut m,
            fid,
            hdr,
            cond,
            Rvalue::BinaryOp {
                op: BinOp::Lt,
                lhs: Operand::copy_local(i),
                rhs: Operand::Const(ConstValue::I32(40)),
            },
        );
        m.functions[fid.index()].blocks[hdr.index()].set_term(Terminator::Branch {
            cond: Operand::copy_local(cond),
            then_block: body,
            else_block: exit,
            span: sp(),
        });
        push_assign(
            &mut m,
            fid,
            body,
            sq,
            Rvalue::BinaryOp {
                op: BinOp::FMul,
                lhs: Operand::copy_local(LocalId(0)),
                rhs: Operand::copy_local(LocalId(0)),
            },
        );
        push_assign(
            &mut m,
            fid,
            body,
            acc,
            Rvalue::BinaryOp {
                op: BinOp::FAdd,
                lhs: Operand::copy_local(acc),
                rhs: Operand::copy_local(sq),
            },
        );
        push_assign(
            &mut m,
            fid,
            body,
            i,
            Rvalue::BinaryOp {
                op: BinOp::CheckedAdd,
                lhs: Operand::copy_local(i),
                rhs: Operand::Const(ConstValue::I32(1)),
            },
        );
        m.functions[fid.index()].blocks[body.index()].set_term(Terminator::Goto(hdr));
        set_ret(&mut m, fid, exit, Operand::copy_local(acc));

        let budget = 256usize;
        let opts = AutodiffOptions {
            memory_budget: MemoryBudget::Bytes(budget),
            ..Default::default()
        };
        let rep = build_reverse_grad(&mut m, fid, &opts).expect("checkpointed sum_sq");
        verify_all(&mut m).expect("verify");

        let f = &m.functions[rep.func_id.index()];
        let cp_bytes = f
            .locals
            .iter()
            .find(|l| l.name == "__ad_cp_buf")
            .and_then(|l| type_size_align(&m, &l.ty, LayoutRule::Abi))
            .map_or(0, |(sz, _)| sz as usize);
        let win_bytes = f
            .locals
            .iter()
            .find(|l| l.name == "__ad_win_buf")
            .and_then(|l| type_size_align(&m, &l.ty, LayoutRule::Abi))
            .map_or(0, |(sz, _)| sz as usize);
        assert!(
            cp_bytes + win_bytes <= budget,
            "actual ABI cp({cp_bytes})+win({win_bytes})={} exceeds budget {budget}",
            cp_bytes + win_bytes
        );

        let x = 1.5_f64;
        let (ry, rdx) = as_pair(run_vm(&m, &rep.func_name, vec![Value::F64(x)]));
        assert_close("cp_ret_accum_primal", as_f64(&ry), 40.0 * x * x, 1e-12, 1e-12);
        assert_close("cp_ret_accum_dx", as_f64(&rdx), 80.0 * x, 1e-12, 1e-12);
    }

    // 2. Checkpointed function where an `if` branch bypasses the loop entirely.
    {
        let mut m = Module::new("adv_cp_bypass_loop");
        let (fid, entry) = new_fn(&mut m, "bypass", &[("x", Type::F64), ("flag", Type::Bool)], Type::F64);
        let acc = local(&mut m, fid, "acc", Type::F64);
        let i = local(&mut m, fid, "i", Type::I32);
        let cond = local(&mut m, fid, "cond", Type::Bool);
        let out = local(&mut m, fid, "out", Type::F64);
        let pre_loop = m.functions[fid.index()].add_block();
        let hdr = m.functions[fid.index()].add_block();
        let body = m.functions[fid.index()].add_block();
        let bypass = m.functions[fid.index()].add_block();
        let post = m.functions[fid.index()].add_block();
        m.functions[fid.index()].blocks[entry.index()].set_term(Terminator::Branch {
            cond: Operand::copy_local(LocalId(1)),
            then_block: pre_loop,
            else_block: bypass,
            span: sp(),
        });
        push_assign(&mut m, fid, pre_loop, acc, Rvalue::Use(Operand::Const(ConstValue::F64(0.0))));
        push_assign(&mut m, fid, pre_loop, i, Rvalue::Use(Operand::Const(ConstValue::I32(0))));
        m.functions[fid.index()].blocks[pre_loop.index()].set_term(Terminator::Goto(hdr));
        push_assign(
            &mut m,
            fid,
            hdr,
            cond,
            Rvalue::BinaryOp {
                op: BinOp::Lt,
                lhs: Operand::copy_local(i),
                rhs: Operand::Const(ConstValue::I32(10)),
            },
        );
        m.functions[fid.index()].blocks[hdr.index()].set_term(Terminator::Branch {
            cond: Operand::copy_local(cond),
            then_block: body,
            else_block: post,
            span: sp(),
        });
        push_assign(
            &mut m,
            fid,
            body,
            acc,
            Rvalue::BinaryOp {
                op: BinOp::FAdd,
                lhs: Operand::copy_local(acc),
                rhs: Operand::copy_local(LocalId(0)),
            },
        );
        push_assign(
            &mut m,
            fid,
            body,
            i,
            Rvalue::BinaryOp {
                op: BinOp::CheckedAdd,
                lhs: Operand::copy_local(i),
                rhs: Operand::Const(ConstValue::I32(1)),
            },
        );
        m.functions[fid.index()].blocks[body.index()].set_term(Terminator::Goto(hdr));
        push_assign(
            &mut m,
            fid,
            bypass,
            acc,
            Rvalue::BinaryOp {
                op: BinOp::FMul,
                lhs: Operand::copy_local(LocalId(0)),
                rhs: Operand::Const(ConstValue::F64(3.0)),
            },
        );
        m.functions[fid.index()].blocks[bypass.index()].set_term(Terminator::Goto(post));
        push_assign(
            &mut m,
            fid,
            post,
            out,
            Rvalue::BinaryOp {
                op: BinOp::FAdd,
                lhs: Operand::copy_local(acc),
                rhs: Operand::Const(ConstValue::F64(1.0)),
            },
        );
        set_ret(&mut m, fid, post, Operand::copy_local(out));

        let opts = AutodiffOptions {
            memory_budget: MemoryBudget::Bytes(512),
            active_params: Some(vec![0]),
            ..Default::default()
        };
        let rep = build_reverse_grad(&mut m, fid, &opts).expect("checkpointed bypass");
        verify_all(&mut m).expect("verify");
        let (ry, rdx) = as_pair(run_vm(
            &m,
            &rep.func_name,
            vec![Value::F64(2.0), Value::Bool(false)],
        ));
        assert_close("cp_bypass_primal", as_f64(&ry), 7.0, 1e-12, 1e-12);
        assert_close("cp_bypass_dx", as_f64(&rdx), 3.0, 1e-12, 1e-12);
    }

    // 3. Checkpointed loop doing partial struct field write before reading another field.
    {
        let mut m = Module::new("adv_cp_partial_struct");
        let sid = m.add_struct(StructDef {
            id: StructId(0),
            name: "Pair".into(),
            fields: vec![
                FieldDef { name: "a".into(), ty: Type::F64, span: sp(), default_value: None },
                FieldDef { name: "b".into(), ty: Type::F64, span: sp(), default_value: None },
            ],
            is_copy: true,
            is_world: false,
            span: sp(),
        });
        let (fid, entry) = new_fn(&mut m, "partial_s", &[("x", Type::F64)], Type::F64);
        let s = local(&mut m, fid, "s", Type::Struct(sid));
        let i = local(&mut m, fid, "i", Type::I32);
        let cond = local(&mut m, fid, "cond", Type::Bool);
        let out = local(&mut m, fid, "out", Type::F64);
        let hdr = m.functions[fid.index()].add_block();
        let body = m.functions[fid.index()].add_block();
        let exit = m.functions[fid.index()].add_block();
        push_assign(
            &mut m,
            fid,
            entry,
            s,
            Rvalue::Aggregate {
                kind: AggregateKind::Struct(sid),
                operands: vec![Operand::Const(ConstValue::F64(1.0)), Operand::copy_local(LocalId(0))],
            },
        );
        push_assign(&mut m, fid, entry, i, Rvalue::Use(Operand::Const(ConstValue::I32(0))));
        m.functions[fid.index()].blocks[entry.index()].set_term(Terminator::Goto(hdr));
        push_assign(
            &mut m,
            fid,
            hdr,
            cond,
            Rvalue::BinaryOp {
                op: BinOp::Lt,
                lhs: Operand::copy_local(i),
                rhs: Operand::Const(ConstValue::I32(25)),
            },
        );
        m.functions[fid.index()].blocks[hdr.index()].set_term(Terminator::Branch {
            cond: Operand::copy_local(cond),
            then_block: body,
            else_block: exit,
            span: sp(),
        });
        let tmp = local(&mut m, fid, "tmp", Type::F64);
        push_assign(
            &mut m,
            fid,
            body,
            tmp,
            Rvalue::BinaryOp {
                op: BinOp::FMul,
                lhs: Operand::Copy(Place::local(s).field(0)),
                rhs: Operand::Copy(Place::local(s).field(1)),
            },
        );
        m.functions[fid.index()].blocks[body.index()].push(Statement::Assign {
            place: Place::local(s).field(0),
            rvalue: Rvalue::Use(Operand::copy_local(tmp)),
            span: sp(),
        });
        push_assign(
            &mut m,
            fid,
            body,
            i,
            Rvalue::BinaryOp {
                op: BinOp::CheckedAdd,
                lhs: Operand::copy_local(i),
                rhs: Operand::Const(ConstValue::I32(1)),
            },
        );
        m.functions[fid.index()].blocks[body.index()].set_term(Terminator::Goto(hdr));
        push_assign(
            &mut m,
            fid,
            exit,
            out,
            Rvalue::BinaryOp {
                op: BinOp::FAdd,
                lhs: Operand::Copy(Place::local(s).field(0)),
                rhs: Operand::Const(ConstValue::F64(0.0)),
            },
        );
        set_ret(&mut m, fid, exit, Operand::copy_local(out));

        let opts = AutodiffOptions {
            memory_budget: MemoryBudget::Bytes(512),
            ..Default::default()
        };
        let rep = build_reverse_grad(&mut m, fid, &opts).expect("checkpointed partial struct");
        verify_all(&mut m).expect("verify");
        let x = 1.02_f64;
        let (ry, rdx) = as_pair(run_vm(&m, &rep.func_name, vec![Value::F64(x)]));
        assert_close("cp_partial_struct_primal", as_f64(&ry), x.powi(25), 1e-10, 1e-10);
        assert_close("cp_partial_struct_dx", as_f64(&rdx), 25.0 * x.powi(24), 1e-9, 1e-9);
    }
}

#[test]
fn adv_mixed_tuple_borrow_and_forward_callee_columns_view() {
    // 1. Mixed tuple field borrow: t = (7, x); p = &mut t.1; *p = *p * 3.0; return t.1.
    {
        let mut m = Module::new("adv_mixed_tuple_borrow");
        let (fid, b) = new_fn(&mut m, "mtb", &[("x", Type::F64)], Type::F64);
        let t = local(&mut m, fid, "t", Type::Tuple(vec![Type::I32, Type::F64]));
        let p = local(
            &mut m,
            fid,
            "p",
            Type::Ref {
                mutable: true,
                inner: Box::new(Type::F64),
            },
        );
        let prod = local(&mut m, fid, "prod", Type::F64);
        push_assign(
            &mut m,
            fid,
            b,
            t,
            Rvalue::Aggregate {
                kind: AggregateKind::Tuple,
                operands: vec![
                    Operand::Const(ConstValue::I32(7)),
                    Operand::copy_local(LocalId(0)),
                ],
            },
        );
        push_assign(
            &mut m,
            fid,
            b,
            p,
            Rvalue::Borrow {
                mutable: true,
                place: Place::local(t).field(1),
            },
        );
        push_assign(
            &mut m,
            fid,
            b,
            prod,
            Rvalue::BinaryOp {
                op: BinOp::FMul,
                lhs: Operand::Copy(Place::local(p).deref()),
                rhs: Operand::Const(ConstValue::F64(3.0)),
            },
        );
        m.functions[fid.index()].blocks[b.index()].push(Statement::Assign {
            place: Place::local(p).deref(),
            rvalue: Rvalue::Use(Operand::copy_local(prod)),
            span: sp(),
        });
        let out = local(&mut m, fid, "out", Type::F64);
        push_assign(&mut m, fid, b, out, Rvalue::Use(Operand::Copy(Place::local(t).field(1))));
        set_ret(&mut m, fid, b, Operand::copy_local(out));

        verify_all(&mut m).expect("primal verify");
        let rev = build_reverse_grad(&mut m, fid, &AutodiffOptions::default()).expect("rev");
        verify_all(&mut m).expect("rev verify");
        let (ry, rdx) = as_pair(run_vm(&m, &rev.func_name, vec![Value::F64(2.0)]));
        assert_close("mixed_tuple_primal", as_f64(&ry), 6.0, 1e-12, 1e-12);
        assert_close("mixed_tuple_dx", as_f64(&rdx), 3.0, 1e-12, 1e-12);
    }

    // 2. Forward JVP calling helper with 2-column immutable ColumnsView + inactive Ref callee.
    {
        let mut m = Module::new("adv_fwd_callee_cv");
        let row = m.add_struct(StructDef {
            id: StructId(0),
            name: "PairRow".into(),
            fields: vec![
                FieldDef { name: "x".into(), ty: Type::F64, span: sp(), default_value: None },
                FieldDef { name: "y".into(), ty: Type::F64, span: sp(), default_value: None },
            ],
            is_copy: true,
            is_world: false,
            span: sp(),
        });
        let etid = m.add_table_type("PairRow", Type::Struct(row));
        let cv_ty = Type::ColumnsView {
            mutable: false,
            elem_type: etid,
            fields: vec![0, 1],
        };
        let (callee, cb) = new_fn(&mut m, "sum_pair", &[("v", cv_ty.clone())], Type::F64);
        let c0 = local(&mut m, callee, "c0", Type::Slice { mutable: false, elem: Box::new(Type::F64) });
        let c1 = local(&mut m, callee, "c1", Type::Slice { mutable: false, elem: Box::new(Type::F64) });
        let i0 = local(&mut m, callee, "i0", Type::U32);
        let s = local(&mut m, callee, "s", Type::F64);
        push_assign(&mut m, callee, cb, c0, Rvalue::ColumnsViewField { view: Place::local(LocalId(0)), field_pos: 0 });
        push_assign(&mut m, callee, cb, c1, Rvalue::ColumnsViewField { view: Place::local(LocalId(0)), field_pos: 1 });
        push_assign(&mut m, callee, cb, i0, Rvalue::Use(Operand::Const(ConstValue::U32(0))));
        push_assign(
            &mut m,
            callee,
            cb,
            s,
            Rvalue::BinaryOp {
                op: BinOp::FAdd,
                lhs: Operand::Copy(Place::local(c0).index(i0)),
                rhs: Operand::Copy(Place::local(c1).index(i0)),
            },
        );
        set_ret(&mut m, callee, cb, Operand::copy_local(s));

        let (root, rb) = new_fn(&mut m, "caller", &[("v", cv_ty)], Type::F64);
        let res = local(&mut m, root, "res", Type::F64);
        let rb2 = m.functions[root.index()].add_block();
        m.functions[root.index()].blocks[rb.index()].set_term(Terminator::Call {
            callee: Operand::FuncRef(callee),
            args: vec![Operand::copy_local(LocalId(0))],
            dst: Some(Place::local(res)),
            next: rb2,
            span: sp(),
        });
        set_ret(&mut m, root, rb2, Operand::copy_local(res));

        let _fwd = build_forward_jvp(&mut m, root, &AutodiffOptions::default()).expect("fwd cv callee");
        verify_all(&mut m).expect("fwd cv callee verify");
    }
}

#[test]
fn adv_effects_and_activity_soundness() {
    // 1. Subslice backward activity propagation: arr = [0; 4]; s = &mut arr[0..4]; s[0] = x; return arr[0].
    {
        let mut m = Module::new("adv_subslice_act");
        let (fid, b) = new_fn(&mut m, "f", &[("x", Type::F64)], Type::F64);
        let arr = local(&mut m, fid, "arr", Type::Array(Box::new(Type::F64), 4));
        let s = local(&mut m, fid, "s", Type::Slice { mutable: true, elem: Box::new(Type::F64) });
        let i0 = local(&mut m, fid, "i0", Type::U32);
        let out = local(&mut m, fid, "out", Type::F64);
        push_assign(
            &mut m,
            fid,
            b,
            arr,
            Rvalue::Aggregate {
                kind: AggregateKind::Array(Type::F64),
                operands: vec![Operand::Const(ConstValue::F64(0.0)); 4],
            },
        );
        push_assign(
            &mut m,
            fid,
            b,
            s,
            Rvalue::Subslice {
                place: Place::local(arr),
                start: Operand::Const(ConstValue::U64(0)),
                end: Operand::Const(ConstValue::U64(4)),
                mutable: true,
            },
        );
        push_assign(&mut m, fid, b, i0, Rvalue::Use(Operand::Const(ConstValue::U32(0))));
        m.functions[fid.index()].blocks[b.index()].push(Statement::Assign {
            place: Place::local(s).index(i0),
            rvalue: Rvalue::Use(Operand::copy_local(LocalId(0))),
            span: sp(),
        });
        push_assign(&mut m, fid, b, out, Rvalue::Use(Operand::Copy(Place::local(arr).index(i0))));
        set_ret(&mut m, fid, b, Operand::copy_local(out));

        let rev = build_reverse_grad(&mut m, fid, &AutodiffOptions::default()).expect("rev");
        verify_all(&mut m).expect("verify");
        let (ry, rdx) = as_pair(run_vm(&m, &rev.func_name, vec![Value::F64(3.0)]));
        assert_close("subslice_act_primal", as_f64(&ry), 3.0, 1e-12, 1e-12);
        assert_close("subslice_act_dx", as_f64(&rdx), 1.0, 1e-12, 1e-12);
    }

    // 2. Copied mutable ref backward activity propagation: r1 = &mut out; r2 = r1; *r2 = x; return out.
    {
        let mut m = Module::new("adv_ref_copy_act");
        let (fid, b) = new_fn(&mut m, "f", &[("x", Type::F64)], Type::F64);
        let out = local(&mut m, fid, "out", Type::F64);
        let rty = Type::Ref {
            mutable: true,
            inner: Box::new(Type::F64),
        };
        let r1 = local(&mut m, fid, "r1", rty.clone());
        let r2 = local(&mut m, fid, "r2", rty);
        push_assign(&mut m, fid, b, out, Rvalue::Use(Operand::Const(ConstValue::F64(0.0))));
        push_assign(
            &mut m,
            fid,
            b,
            r1,
            Rvalue::Borrow {
                mutable: true,
                place: Place::local(out),
            },
        );
        push_assign(&mut m, fid, b, r2, Rvalue::Use(Operand::Move(Place::local(r1))));
        m.functions[fid.index()].blocks[b.index()].push(Statement::Assign {
            place: Place::local(r2).deref(),
            rvalue: Rvalue::Use(Operand::copy_local(LocalId(0))),
            span: sp(),
        });
        set_ret(&mut m, fid, b, Operand::copy_local(out));

        let rev = build_reverse_grad(&mut m, fid, &AutodiffOptions::default()).expect("rev");
        verify_all(&mut m).expect("verify");
        let (ry, rdx) = as_pair(run_vm(&m, &rev.func_name, vec![Value::F64(4.0)]));
        assert_close("ref_copy_act_primal", as_f64(&ry), 4.0, 1e-12, 1e-12);
        assert_close("ref_copy_act_dx", as_f64(&rdx), 1.0, 1e-12, 1e-12);
    }

    // 3. TableGetMut must be rejected with E_AD_EFFECTFUL.
    {
        let mut m = Module::new("adv_table_get_mut");
        let etid = m.add_table_type("Row", Type::F64);
        let tid = TableId(0);
        m.tables.push(TableDef {
            id: tid,
            name: "Row".into(),
            elem_type: etid,
        });
        let (fid, b) = new_fn(
            &mut m,
            "bad_tgm",
            &[("tbl", Type::Table(etid)), ("h", Type::Handle(tid))],
            Type::F64,
        );
        let r = local(
            &mut m,
            fid,
            "r",
            Type::Ref {
                mutable: true,
                inner: Box::new(Type::F64),
            },
        );
        push_assign(
            &mut m,
            fid,
            b,
            r,
            Rvalue::TableGetMut {
                table: Place::local(LocalId(0)),
                handle: Operand::copy_local(LocalId(1)),
            },
        );
        set_ret(&mut m, fid, b, Operand::Copy(Place::local(r).deref()));
        let err = differentiate_function(&mut m, fid, &AutodiffOptions::default())
            .expect_err("TableGetMut must be rejected");
        assert_eq!(err.code, "E_AD_EFFECTFUL");
    }

    // 4. Non-active mutable ColumnsView parameter must be rejected with E_AD_ALIASED_VIEW.
    {
        let mut m = Module::new("adv_inactive_mut_cv");
        let etid = m.add_table_type("F64Row", Type::F64);
        let cv = Type::ColumnsView {
            mutable: true,
            elem_type: etid,
            fields: vec![0],
        };
        let (fid, b) = new_fn(&mut m, "f", &[("x", Type::F64), ("v", cv)], Type::F64);
        set_ret(&mut m, fid, b, Operand::copy_local(LocalId(0)));
        let opts = AutodiffOptions {
            active_params: Some(vec![0]),
            ..Default::default()
        };
        let err = differentiate_function(&mut m, fid, &opts)
            .expect_err("mutable ColumnsView must be rejected even when inactive");
        assert_eq!(err.code, "E_AD_ALIASED_VIEW");
    }
}
