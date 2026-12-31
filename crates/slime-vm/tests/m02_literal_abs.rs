//! Check scaled atan2 with one fixed coordinate, including when scaling
//! encounters zero, infinities, subnormals or NaN payloads.
use slime_mir::{
    autodiff::{build_reverse_grad, build_reverse_vjp, AutodiffOptions, MemoryBudget},
    verify_all, BinOp, ConstValue, Function, Module, Operand, Place, Rvalue, Span, Statement,
    Terminator, Type,
};
use slime_vm::{Value, Vm};

#[test]
fn constant_axes_preserve_scaled_partials() {
    for ty in [Type::F32, Type::F64] {
        let tiny = if ty == Type::F32 {
            f32::from_bits(1) as f64
        } else {
            f64::from_bits(1)
        };
        for axis in [
            -0.,
            0.,
            -tiny,
            -0.8,
            0.8,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::from_bits(0xfff0_0000_0000_0123),
        ] {
            check(ty.clone(), axis, tiny);
        }
    }
}

fn check(ty: Type, axis: f64, tiny: f64) {
    let mut m = Module::new("fixed_axis");
    let span = Span::synthetic();
    let mut f = Function::new("angle", ty.clone(), span);
    let x = f.add_param("x", ty.clone(), false, span);
    let y = f.add_local("y", ty.clone(), false, span);
    let b = f.add_block();
    let literal = if ty == Type::F32 {
        ConstValue::F32(axis as f32)
    } else {
        ConstValue::F64(axis)
    };
    f.block_mut(b).push(Statement::Assign {
        place: Place::local(y),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::FAtan2,
            lhs: Operand::copy_local(x),
            rhs: Operand::Const(literal),
        },
        span,
    });
    f.block_mut(b).set_term(Terminator::Return {
        value: Operand::copy_local(y),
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
    let ref_vjp = build_reverse_vjp(&mut m, id, &bounded("reference_vjp")).expect("bounded VJP");
    verify_all(&mut m).expect("valid gradients");
    let value = |x: f64| {
        if ty == Type::F32 {
            Value::F32(x as f32)
        } else {
            Value::F64(x)
        }
    };
    let mut cost = 0;
    for x in [
        -0.,
        0.,
        tiny,
        -1.4,
        1.4,
        f64::MAX,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NAN,
    ] {
        let run = |name: &str, seed: Option<f64>| {
            let mut args = vec![value(x)];
            args.extend(seed.map(value));
            let mut vm = Vm::new(&m);
            let Value::Tuple(pair) = vm.call_by_name(name, args).expect("call") else {
                panic!("primal and adjoint")
            };
            let bits = pair
                .iter()
                .map(|v| match v {
                    Value::F32(f) => u64::from(f.to_bits()),
                    Value::F64(f) => f.to_bits(),
                    _ => panic!("expected float"),
                })
                .collect::<Vec<_>>();
            assert_eq!(bits.len(), 2);
            (bits, vm.steps)
        };
        let (actual, steps) = run(&grad.func_name, None);
        assert_eq!(
            actual,
            run(&reference.func_name, None).0,
            "{ty:?}({x},{axis})"
        );
        cost = cost.max(steps);
        for seed in [-0., 1.5, -1., f64::NAN] {
            assert_eq!(
                run(&vjp.func_name, Some(seed)).0,
                run(&ref_vjp.func_name, Some(seed)).0,
                "{ty:?}({x},{axis}) seed {seed}"
            );
        }
    }
    eprintln!("{ty:?} axis={axis:?} steps={cost}");
    if axis.is_finite() {
        assert!(cost < 14, "known axis still evaluates abs at runtime")
    }
}
