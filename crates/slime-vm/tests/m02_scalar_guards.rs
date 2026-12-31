//! Guard folding must not equate NaNs or confuse zero seeds with runtime
//! values. Compare every result bit with the bounded, uncompressed path.
use slime_mir::{
    autodiff::{build_reverse_grad, build_reverse_vjp, AutodiffOptions, MemoryBudget},
    verify_all, BinOp, ConstValue, Function, Module, Operand, Place, Rvalue, Span, Statement,
    Terminator, Type, UnOp,
};
use slime_vm::{Value, Vm};

#[test]
fn powers_have_identical_edges_and_elide_known_exponent_guards() {
    for p in [
        0.0,
        -0.0,
        -1.0,
        1.0,
        1.3,
        2.0,
        3.0,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NAN,
    ] {
        check(Some(p));
    }
}

#[test]
fn signed_unary_contributions_match_the_reference() {
    check(None);
}

fn check(exponent: Option<f64>) {
    let mut m = Module::new("guards");
    let span = Span::synthetic();
    let mut f = Function::new("primal", Type::F64, span);
    let x = f.add_param("x", Type::F64, false, span);
    let result = f.add_local("result", Type::F64, false, span);
    let block = f.add_block();
    let lhs = Operand::copy_local(x);
    let rvalue = match exponent {
        Some(p) => Rvalue::BinaryOp {
            op: BinOp::FPow,
            lhs,
            rhs: Operand::Const(ConstValue::F64(p)),
        },
        None => Rvalue::UnaryOp {
            op: UnOp::FAbs,
            operand: lhs,
        },
    };
    f.block_mut(block).push(Statement::Assign {
        place: Place::local(result),
        rvalue,
        span,
    });
    f.block_mut(block).set_term(Terminator::Return {
        value: Operand::copy_local(result),
        span,
    });
    let id = m.add_function(f);
    let bounded = |name: &str| AutodiffOptions {
        memory_budget: MemoryBudget::Bytes(2048),
        generated_name: Some(name.into()),
        ..Default::default()
    };
    let grad = build_reverse_grad(&mut m, id, &Default::default()).expect("gradient");
    let reference =
        build_reverse_grad(&mut m, id, &bounded("reference")).expect("bounded gradient");
    let vjp = build_reverse_vjp(&mut m, id, &Default::default()).expect("VJP");
    let reference_vjp =
        build_reverse_vjp(&mut m, id, &bounded("reference_vjp")).expect("bounded VJP");
    verify_all(&mut m).expect("verified guards");
    for x in [
        0.0,
        -0.0,
        0.25,
        -2.0,
        1.6,
        f64::from_bits(1),
        f64::MAX,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::from_bits(0xfff0_0000_0000_4567),
    ] {
        let run = |name: &str, seed: Option<f64>| {
            let mut vm = Vm::new(&m);
            let mut args = vec![Value::F64(x)];
            args.extend(seed.map(Value::F64));
            let pair = vm.call_by_name(name, args).expect("run");
            let Value::Tuple(v) = pair else {
                panic!("expected tuple")
            };
            let [Value::F64(y), Value::F64(dx)] = v.as_slice() else {
                panic!("two scalars")
            };
            ((y.to_bits(), dx.to_bits()), vm.steps)
        };
        let (got, cost) = run(&grad.func_name, None);
        let (expected, uncompressed) = run(&reference.func_name, None);
        assert_eq!(got, expected, "x={x} exponent={exponent:?}");
        assert!(
            cost < uncompressed,
            "x={x} exponent={exponent:?} {cost} vs {uncompressed}"
        );
        if exponent == Some(0.0) {
            let mut vm = Vm::new(&m);
            vm.call_by_name("primal", vec![Value::F64(x)])
                .expect("primal");
            assert!(
                cost <= 3 * vm.steps,
                "known zero exponent {}→{cost}",
                vm.steps
            );
        }
        for seed in [0.0, -0.0, 1.0, -0.75, f64::INFINITY, f64::NAN] {
            assert_eq!(
                run(&vjp.func_name, Some(seed)).0,
                run(&reference_vjp.func_name, Some(seed)).0,
                "x={x} seed={seed} exponent={exponent:?}"
            );
        }
    }
}
