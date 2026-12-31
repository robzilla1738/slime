//! The square root guard must work for dynamic f32 seeds in both directions.
use slime_mir::autodiff::{build_forward_jvp, build_reverse_vjp};
use slime_mir::{
    verify_all, Function, Module, Operand, Place, Rvalue, Span, Statement, Terminator, Type, UnOp,
};
use slime_vm::{Value, Vm};

#[test]
fn f32_root_distinguishes_zero_seeds_and_invalid_primals() {
    let span = Span::synthetic();
    let mut m = Module::new("seeded_root");
    let mut f = Function::new("root", Type::F32, span);
    let x = f.add_param("x", Type::F32, false, span);
    let y = f.add_local("y", Type::F32, false, span);
    let block = f.add_block();
    f.block_mut(block).push(Statement::Assign {
        place: Place::local(y),
        rvalue: Rvalue::UnaryOp {
            op: UnOp::FSqrt,
            operand: Operand::copy_local(x),
        },
        span,
    });
    f.block_mut(block).set_term(Terminator::Return {
        value: Operand::copy_local(y),
        span,
    });
    let id = m.add_function(f);
    let forward = build_forward_jvp(&mut m, id, &Default::default()).expect("forward");
    let reverse = build_reverse_vjp(&mut m, id, &Default::default()).expect("reverse");
    verify_all(&mut m).expect("valid MIR");
    let compare = |actual: f32, expected: f32| {
        if expected.is_nan() {
            assert!(actual.is_nan(), "expected NaN, got {actual}");
        } else {
            assert_eq!(
                actual.to_bits(),
                expected.to_bits(),
                "{actual} != {expected}"
            );
        }
    };
    for x in [
        -0.0,
        0.0,
        f32::from_bits(1),
        0.75,
        -3.0,
        f32::MAX,
        f32::INFINITY,
        f32::NEG_INFINITY,
        f32::from_bits(0xff80_0001),
    ] {
        for seed in [-0.0, 0.0, -3.5, 2.75, f32::INFINITY, f32::NAN] {
            let derivative = if seed == 0.0 {
                0.0
            } else {
                seed / (2.0 * x.sqrt())
            };
            for (name, expected) in [
                (&forward.func_name, derivative),
                (&reverse.func_name, 0.0 + derivative),
            ] {
                let result = Vm::new(&m)
                    .call_by_name(name, vec![Value::F32(x), Value::F32(seed)])
                    .expect("seeded root");
                let Value::Tuple(pair) = result else {
                    panic!("expected pair")
                };
                let [Value::F32(primal), Value::F32(delta)] = pair.as_slice() else {
                    panic!("expected scalars")
                };
                compare(*primal, x.sqrt());
                compare(*delta, expected);
            }
        }
    }
}
