//! A pure, straight-line scalar recurrence has no checkpoint replay overhead.
use slime_mir::autodiff::{build_reverse_grad, AutodiffOptions};
use slime_mir::{
    verify_all, BinOp, ConstValue, Function, Module, Operand, Place, Rvalue, Span, Statement,
    Terminator, Type,
};
use slime_vm::{Value, Vm};

fn recurrence(square: bool) {
    let mut module = Module::new("review_cost");
    let span = Span::synthetic();
    let mut f = Function::new("recurrence", Type::F64, span);
    let x = f.add_param("x", Type::F64, true, span);
    let block = f.add_block();
    for _ in 0..12 {
        f.block_mut(block).push(Statement::Assign {
            place: Place::local(x),
            rvalue: Rvalue::BinaryOp {
                op: if square { BinOp::FMul } else { BinOp::FAdd },
                lhs: Operand::copy_local(x),
                rhs: if square {
                    Operand::copy_local(x)
                } else {
                    Operand::Const(ConstValue::F64(1.0))
                },
            },
            span,
        });
    }
    f.block_mut(block).set_term(Terminator::Return {
        value: Operand::copy_local(x),
        span,
    });
    let id = module.add_function(f);
    let grad =
        build_reverse_grad(&mut module, id, &AutodiffOptions::default()).expect("differentiate");
    verify_all(&mut module).expect("verify primal and derivative");
    let input = 1.0001_f64;
    let run = |name: &str| {
        let mut vm = Vm::new(&module);
        let value = vm.call_by_name(name, vec![Value::F64(input)]).expect("run");
        (value, vm.steps)
    };
    let (primal, p) = run("recurrence");
    let (reverse, r) = run(&grad.func_name);
    let Value::Tuple(values) = reverse else {
        panic!("gradient")
    };
    let [Value::F64(y), Value::F64(d)] = values.as_slice() else {
        panic!("gradient pair")
    };
    let Value::F64(original) = primal else {
        panic!("scalar")
    };
    assert_eq!(y.to_bits(), original.to_bits());
    let expected = if square {
        4096.0 * input.powi(4095)
    } else {
        1.0
    };
    assert!((d - expected).abs() <= 1e-10 * expected);
    eprintln!("square={square} primal={p} reverse={r} steps");
    assert!(r <= 3 * p, "reverse costs {r} steps versus primal {p}");
}

#[test]
fn linear_recurrence() {
    recurrence(false);
}

#[test]
fn nonlinear_recurrence() {
    recurrence(true);
}
