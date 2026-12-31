//! Calls that overwrite a scalar still need the original value for its
//! derivative. Retain call order, signs at zero, infinities and NaN bits.
use slime_mir::{
    autodiff::{build_reverse_grad, build_reverse_vjp, AutodiffOptions, MemoryBudget},
    verify_all, Function, MirIntrinsic, Module, Operand, Place, Span, Terminator, Type,
};
use slime_vm::{Value, Vm};

#[test]
fn inverse_calls_preserve_values_on_overwrite() {
    for intrinsic in [MirIntrinsic::FAsinF64, MirIntrinsic::FAcosF64] {
        check(intrinsic)
    }
}

fn check(intrinsic: MirIntrinsic) {
    let mut m = Module::new("inverse");
    let span = Span::synthetic();
    let mut callee = Function::new("math", Type::F64, span);
    callee.add_param("x", Type::F64, false, span);
    callee.intrinsic = Some(intrinsic);
    let b = callee.add_block();
    callee
        .block_mut(b)
        .set_term(Terminator::Unreachable { span });
    let callee = m.add_function(callee);
    let mut f = Function::new("overwrite", Type::F64, span);
    let x = f.add_param("x", Type::F64, true, span);
    let entry = f.add_block();
    let exit = f.add_block();
    f.block_mut(entry).set_term(Terminator::Call {
        callee: Operand::FuncRef(callee),
        args: vec![Operand::copy_local(x)],
        dst: Some(Place::local(x)),
        next: exit,
        span,
    });
    f.block_mut(exit).set_term(Terminator::Return {
        value: Operand::copy_local(x),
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
    verify_all(&mut m).expect("valid intrinsic");
    for x in [
        0.0,
        -0.0,
        -1.0,
        1.0,
        -1.25,
        1.25,
        -0.5,
        0.375,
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
        assert_eq!(got, expected, "x={x}");
        assert!(cost < uncompressed, "x={x} {cost} vs {uncompressed}");
        for seed in [0.0, -0.0, 1.0, -0.75, f64::INFINITY, f64::NAN] {
            assert_eq!(
                run(&vjp.func_name, Some(seed)).0,
                run(&reference_vjp.func_name, Some(seed)).0,
                "x={x} seed={seed}"
            );
        }
    }
}
