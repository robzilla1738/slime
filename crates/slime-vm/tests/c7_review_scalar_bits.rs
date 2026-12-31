//! Reusing an adjacent multiplication requires equal bits, including signed zero.
//! Use a bounded transform as the uncompressed oracle for overwritten adjoints.
use slime_mir::autodiff::{build_reverse_grad, AutodiffOptions, MemoryBudget};
use slime_mir::{
    verify_all, BinOp, ConstValue, Function, Module, Operand, Place, Rvalue, Span, Statement,
    Terminator, Type,
};
use slime_vm::{Value, Vm};

fn run(signed_zero: bool) -> (u64, u64) {
    let span = Span::synthetic();
    let mut f = Function::new("series", Type::F64, span);
    let x = f.add_param("x", Type::F64, true, span);
    let a = f.add_local("a", Type::F64, true, span);
    let b = f.add_local("b", Type::F64, true, span);
    let entry = f.add_block();
    let mut push = |dst, op, lhs, rhs| {
        f.block_mut(entry).push(Statement::Assign {
            place: Place::local(dst),
            rvalue: Rvalue::BinaryOp {
                op,
                lhs: Operand::copy_local(lhs),
                rhs,
            },
            span,
        })
    };
    let constant = |v| Operand::Const(ConstValue::F64(v));
    if signed_zero {
        push(a, BinOp::FMul, x, constant(-0.0));
        push(b, BinOp::FMul, x, constant(0.0));
        push(x, BinOp::FSub, a, Operand::copy_local(b));
    } else {
        for _ in 0..16 {
            push(a, BinOp::FMul, x, Operand::copy_local(x));
            push(x, BinOp::FAdd, a, constant(0.125));
        }
    }
    f.block_mut(entry).set_term(Terminator::Return {
        value: Operand::copy_local(x),
        span,
    });
    let mut m = Module::new("series");
    let id = m.add_function(f);
    let grad =
        build_reverse_grad(&mut m, id, &AutodiffOptions::default()).expect("scalar transform");
    let reference = build_reverse_grad(
        &mut m,
        id,
        &AutodiffOptions {
            memory_budget: MemoryBudget::Bytes(4096),
            generated_name: Some("reference".into()),
            ..Default::default()
        },
    )
    .expect("bounded oracle");
    verify_all(&mut m).expect("verified");
    let mut steps = (0, 0);
    for x in [0.625, -0.625, -0.0, 0.0, f64::MIN_POSITIVE] {
        let run = |name: &str| {
            let mut vm = Vm::new(&m);
            let value = vm.call_by_name(name, vec![Value::F64(x)]).expect("series");
            (value, vm.steps)
        };
        let (primal, p) = run("series");
        let (actual, r) = run(&grad.func_name);
        let (oracle, _) = run(&reference.func_name);
        let bits = |value: Value| {
            let Value::Tuple(v) = value else {
                panic!("tuple")
            };
            let [Value::F64(y), Value::F64(d)] = v.as_slice() else {
                panic!("two doubles")
            };
            (y.to_bits(), d.to_bits())
        };
        let Value::F64(y) = primal else {
            panic!("scalar")
        };
        let pair = bits(actual);
        assert_eq!(pair.0, y.to_bits());
        assert_eq!(pair, bits(oracle));
        steps = (p, r);
    }
    steps
}

#[test]
fn signed_zero_literals_survive_value_numbering() {
    run(true);
}

#[test]
fn squaring_and_shifting_retains_bitwise_gradients_under_cost_bound() {
    let (p, r) = run(false);
    eprintln!("shifted square {p}->{r}");
    assert!(r <= 3 * p, "shifted square primal={p} reverse={r}");
}
