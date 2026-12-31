//! Mixed f32 intrinsics and powers must share neither stale snapshots nor folded runtime guards.
use slime_mir::autodiff::{build_reverse_grad, build_reverse_vjp, AutodiffOptions, MemoryBudget};
use slime_mir::{
    verify_all, BinOp, ConstValue, Function, MirIntrinsic, Module, Operand, Place, Rvalue, Span,
    Statement, Terminator, Type,
};
use slime_vm::{Value, Vm};

fn pair(value: Value) -> (u32, u32) {
    let Value::Tuple(t) = value else {
        panic!("pair")
    };
    let [Value::F32(y), Value::F32(d)] = t.as_slice() else {
        panic!("f32 pair")
    };
    (y.to_bits(), d.to_bits())
}

#[test]
fn repeated_calls_overwrite_the_argument_before_a_constant_power() {
    for exponent in [
        0.,
        -0.,
        0.5,
        2.,
        -3.,
        f32::INFINITY,
        f32::from_bits(0x7f80_4321),
    ] {
        let mut m = Module::new("mixed");
        let span = Span::synthetic();
        let mut f = Function::new("sample", Type::F32, span);
        let x = f.add_param("x", Type::F32, true, span);
        let mut block = f.add_block();
        for (name, op) in [
            ("asin", MirIntrinsic::FAsinF32),
            ("acos", MirIntrinsic::FAcosF32),
        ] {
            let mut intrinsic = Function::new(name, Type::F32, span);
            intrinsic.add_param("input", Type::F32, false, span);
            intrinsic.intrinsic = Some(op);
            let entry = intrinsic.add_block();
            intrinsic
                .block_mut(entry)
                .set_term(Terminator::Unreachable { span });
            let next = f.add_block();
            f.block_mut(block).set_term(Terminator::Call {
                callee: Operand::FuncRef(m.add_function(intrinsic)),
                args: vec![Operand::copy_local(x)],
                dst: Some(Place::local(x)),
                next,
                span,
            });
            block = next;
        }
        f.block_mut(block).push(Statement::Assign {
            place: Place::local(x),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::FPow,
                lhs: Operand::copy_local(x),
                rhs: Operand::Const(ConstValue::F32(exponent)),
            },
            span,
        });
        f.block_mut(block).set_term(Terminator::Return {
            value: Operand::copy_local(x),
            span,
        });
        let id = m.add_function(f);
        let grad = build_reverse_grad(&mut m, id, &Default::default())
            .expect("grad")
            .func_name;
        let vjp = build_reverse_vjp(&mut m, id, &Default::default())
            .expect("vjp")
            .func_name;
        let oracle = AutodiffOptions {
            memory_budget: MemoryBudget::Bytes(4096),
            generated_name: Some("bounded".into()),
            ..Default::default()
        };
        build_reverse_vjp(&mut m, id, &oracle).expect("bounded");
        verify_all(&mut m).expect("valid");
        for x in [
            -1.,
            -0.5,
            -0.,
            0.,
            0.25,
            1_f32.sin(),
            1.,
            2.,
            f32::from_bits(0x7f80_0302),
        ] {
            let run = |name: &str, seed: Option<f32>| {
                let mut vm = Vm::new(&m);
                let mut input = vec![Value::F32(x)];
                input.extend(seed.map(Value::F32));
                let result = vm.call_by_name(name, input).expect("run");
                (result, vm.steps)
            };
            let (Value::F32(y), p) = run("sample", None) else {
                panic!("expected scalar")
            };
            let (g, g_steps) = run(&grad, None);
            let bits = pair(g);
            assert_eq!(bits.0, y.to_bits(), "primal x={x} e={exponent}");
            eprintln!("x={x} e={exponent}: {p} -> {g_steps}");
            for seed in [-3., -0., 0., 1., 0.25] {
                let actual = pair(run(&vjp, Some(seed)).0);
                let expected = pair(run("bounded", Some(seed)).0);
                assert_eq!(actual, expected, "x={x} e={exponent} seed={seed}");
                if seed == 1. {
                    assert_eq!(actual, bits, "x={x} e={exponent}");
                }
                if exponent == 2. && x == 0.25 {
                    let a = x.asin();
                    let derivative = -2. * y.sqrt() / ((1. - a * a).sqrt() * (1. - x * x).sqrt());
                    assert!((f32::from_bits(actual.1) - seed * derivative).abs() < 2e-6);
                }
            }
        }
    }
}
