//! Compare f32 extrema with a numeric selector and a non-unit VJP seed.
use slime_mir::autodiff::{build_reverse_grad, build_reverse_vjp, AutodiffOptions};
use slime_mir::{
    verify_all, BinOp, ConstValue, Function, Module, Operand, Place, Rvalue, Span, Statement,
    Terminator, Type,
};
use slime_vm::{Value, Vm};
#[test]
fn ordered_extrema_runtime_seed() {
    for c in [
        -1.5,
        1.5,
        f32::NEG_INFINITY,
        f32::INFINITY,
        f32::from_bits(1),
    ] {
        for op in [BinOp::FMin, BinOp::FMax] {
            for left in [true, false] {
                let s = Span::synthetic();
                let mut m = Module::new("extrema");
                let mut f = Function::new("sample", Type::F32, s);
                let x = f.add_param("x", Type::F32, true, s);
                let b = f.add_block();
                let v = Operand::copy_local(x);
                let literal = Operand::Const(ConstValue::F32(c));
                let (lhs, rhs) = if left { (v, literal) } else { (literal, v) };
                f.block_mut(b).push(Statement::Assign {
                    place: Place::local(x),
                    rvalue: Rvalue::BinaryOp { op, lhs, rhs },
                    span: s,
                });
                f.block_mut(b).set_term(Terminator::Return {
                    value: Operand::copy_local(x),
                    span: s,
                });
                let id = m.add_function(f);
                let grad =
                    build_reverse_grad(&mut m, id, &AutodiffOptions::default()).expect("grad");
                let vjp = build_reverse_vjp(&mut m, id, &AutodiffOptions::default()).expect("vjp");
                verify_all(&mut m).expect("valid MIR");
                for x in [
                    c,
                    -0.,
                    0.,
                    -3.,
                    3.,
                    f32::NEG_INFINITY,
                    f32::INFINITY,
                    f32::from_bits(0x7f800011),
                ] {
                    let run = |name: &str, seed: Option<f32>| {
                        let mut vm = Vm::new(&m);
                        let mut args = vec![Value::F32(x)];
                        args.extend(seed.map(Value::F32));
                        let result = vm.call_by_name(name, args).expect("VM");
                        (result, vm.steps)
                    };
                    let selected = if x == c {
                        left
                    } else if op == BinOp::FMin {
                        x < c
                    } else {
                        x > c
                    };
                    let expected = if selected { x } else { c };
                    let (p, primal_steps) = run("sample", None);
                    assert_eq!(p, Value::F32(expected));
                    for seed in [None, Some(-3.75), Some(0.), Some(-0.), Some(2.5)] {
                        let name = if seed.is_some() {
                            &vjp.func_name
                        } else {
                            &grad.func_name
                        };
                        let (actual, steps) = run(name, seed);
                        let Value::Tuple(fields) = actual else {
                            panic!("expected output pair")
                        };
                        let [Value::F32(y), Value::F32(dx)] = fields.as_slice() else {
                            panic!("expected f32")
                        };
                        assert_eq!(y.to_bits(), expected.to_bits());
                        assert_eq!(
                            *dx,
                            if selected { seed.unwrap_or(1.) } else { 0. },
                            "{x} {op:?} {c}, active left {left}, seed {seed:?}"
                        );
                        if seed.is_none() {
                            assert!(steps <= 3 * primal_steps, "{primal_steps}->{steps}");
                        }
                    }
                }
            }
        }
    }
}
