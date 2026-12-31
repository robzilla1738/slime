//! Exercise a shared suffix after a mutable scalar branch with runtime VJP seeds.
use slime_mir::autodiff::{build_reverse_grad, build_reverse_vjp, AutodiffOptions, MemoryBudget};
use slime_mir::{
    verify_all, BinOp, ConstValue, Function, Module, Operand, Place, Rvalue, Span, Statement,
    Terminator, Type,
};
use slime_vm::{Value, Vm};

fn pair(value: Value) -> (u32, u32) {
    let Value::Tuple(fields) = value else {
        panic!("pair")
    };
    let [Value::F32(y), Value::F32(d)] = fields.as_slice() else {
        panic!("f32 pair")
    };
    (y.to_bits(), d.to_bits())
}

#[test]
fn branch_overwrites_input_before_shared_square() {
    let s = Span::synthetic();
    let mut m = Module::new("control");
    let mut f = Function::new("sample", Type::F32, s);
    let x = f.add_param("x", Type::F32, true, s);
    let cond = f.add_local("negative", Type::Bool, true, s);
    let [entry, negative, positive, join] = std::array::from_fn(|_| f.add_block());
    let copy = Operand::copy_local;
    let bin = |local, op, rhs| Statement::Assign {
        place: Place::local(local),
        rvalue: Rvalue::BinaryOp {
            op,
            lhs: copy(x),
            rhs,
        },
        span: s,
    };
    let lit = |v| Operand::Const(ConstValue::F32(v));
    f.block_mut(entry).push(bin(cond, BinOp::Lt, lit(0.)));
    f.block_mut(entry).set_term(Terminator::Branch {
        cond: copy(cond),
        then_block: negative,
        else_block: positive,
        span: s,
    });
    for (b, op) in [(negative, BinOp::FMul), (positive, BinOp::FAdd)] {
        f.block_mut(b).push(bin(x, op, lit(2.)));
        f.block_mut(b).set_term(Terminator::Goto(join));
    }
    f.block_mut(join).push(bin(x, BinOp::FMul, copy(x)));
    f.block_mut(join).set_term(Terminator::Return {
        value: copy(x),
        span: s,
    });
    let id = m.add_function(f);
    let grad = build_reverse_grad(&mut m, id, &AutodiffOptions::default()).expect("gradient");
    let vjp = build_reverse_vjp(&mut m, id, &AutodiffOptions::default()).expect("VJP");
    let oracle = AutodiffOptions {
        memory_budget: MemoryBudget::Bytes(4096),
        generated_name: Some("oracle".into()),
        ..Default::default()
    };
    build_reverse_vjp(&mut m, id, &oracle).expect("bounded VJP");
    verify_all(&mut m).expect("valid MIR");
    for x in [
        -3.25,
        -0.,
        0.,
        1.25,
        f32::INFINITY,
        f32::from_bits(0x7f800011),
    ] {
        let run = |name: &str, seed: Option<f32>| {
            let mut vm = Vm::new(&m);
            let mut args = vec![Value::F32(x)];
            args.extend(seed.map(Value::F32));
            let result = vm.call_by_name(name, args).expect("run");
            (result, vm.steps)
        };
        let (y, p) = run("sample", None);
        let Value::F32(y) = y else { panic!("f32") };
        let (g, r) = run(&grad.func_name, None);
        let grad_bits = pair(g);
        assert_eq!(grad_bits.0, y.to_bits());
        eprintln!("branch {x}: {p}->{r}");
        assert!(r <= 3 * p);
        for seed in [-3.75, -0., 0., 1., 2.5] {
            let actual = pair(run(&vjp.func_name, Some(seed)).0);
            assert_eq!(actual, pair(run("oracle", Some(seed)).0), "{x} {seed}");
            if seed == 1. {
                assert_eq!(actual, grad_bits);
            }
            if x.is_finite() {
                let expected = if x < 0. { 8. * x } else { 2. * (x + 2.) };
                assert_eq!(f32::from_bits(actual.1), expected * seed);
            }
        }
    }
}

#[test]
fn dead_checked_cast_traps_only_when_selected() {
    use slime_mir::{CastKind, TrapCode};
    use slime_vm::VmError;
    let s = Span::synthetic();
    let mut m = Module::new("guard");
    let mut f = Function::new("guarded", Type::F32, s);
    let x = f.add_param("x", Type::F32, false, s);
    let neg = f.add_local("negative", Type::Bool, false, s);
    let unused = f.add_local("dead", Type::U32, false, s);
    let [entry, check, ret] = std::array::from_fn(|_| f.add_block());
    f.block_mut(entry).push(Statement::Assign {
        place: Place::local(neg),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::Lt,
            lhs: Operand::copy_local(x),
            rhs: Operand::Const(ConstValue::F32(0.)),
        },
        span: s,
    });
    f.block_mut(entry).set_term(Terminator::Branch {
        cond: Operand::copy_local(neg),
        then_block: ret,
        else_block: check,
        span: s,
    });
    f.block_mut(check).push(Statement::Assign {
        place: Place::local(unused),
        rvalue: Rvalue::Cast {
            kind: CastKind::F32ToU32Checked,
            operand: Operand::copy_local(x),
        },
        span: s,
    });
    f.block_mut(check).set_term(Terminator::Goto(ret));
    f.block_mut(ret).set_term(Terminator::Return {
        value: Operand::copy_local(x),
        span: s,
    });
    let id = m.add_function(f);
    let vjp = build_reverse_vjp(&mut m, id, &AutodiffOptions::default()).expect("VJP");
    verify_all(&mut m).expect("valid MIR");
    for x in [-2., -0., 0., 4_294_967_040.] {
        let value = Vm::new(&m)
            .call_by_name(&vjp.func_name, vec![Value::F32(x), Value::F32(2.75)])
            .expect("bypassed or in range");
        assert_eq!(pair(value), (x.to_bits(), 2.75_f32.to_bits()));
    }
    for x in [4_294_967_296., f32::INFINITY, f32::NAN] {
        let error = Vm::new(&m)
            .call_by_name(&vjp.func_name, vec![Value::F32(x), Value::F32(0.)])
            .expect_err("zero seed must not erase a trap");
        assert!(
            matches!(
                error,
                VmError::Trap {
                    code: TrapCode::IntegerOverflow,
                    ..
                }
            ),
            "{error:?}"
        );
    }
}
