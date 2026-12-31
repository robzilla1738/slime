//! A constant, nonzero extremum has no signed-zero tie. Equality still
//! belongs to the left operand. Both zeros and NaNs retain the full rule.
use slime_mir::autodiff::{build_reverse_grad, AutodiffOptions};
use slime_mir::{
    verify_all, BinOp, ConstValue, Function, Module, Operand, Place, Rvalue, Span, Statement,
    Terminator, Type,
};
use slime_vm::{Value, Vm};

#[test]
fn constant_extrema_preserve_ties_nan_and_cost() {
    for maximum in [false, true] {
        for active_left in [false, true] {
            for constant in [
                2.0,
                -1.0,
                0.0,
                -0.0,
                f64::INFINITY,
                f64::NEG_INFINITY,
                f64::NAN,
            ] {
                verify_extremum(maximum, active_left, constant);
            }
        }
    }
}

fn verify_extremum(maximum: bool, active_left: bool, c: f64) {
    let mut m = Module::new("extrema");
    let span = Span::synthetic();
    let mut f = Function::new("extremum", Type::F64, span);
    let x = f.add_param("x", Type::F64, false, span);
    let y = f.add_local("y", Type::F64, false, span);
    let block = f.add_block();
    let mut lhs = Operand::copy_local(x);
    let mut rhs = Operand::Const(ConstValue::F64(c));
    if !active_left {
        std::mem::swap(&mut lhs, &mut rhs);
    }
    f.block_mut(block).push(Statement::Assign {
        place: Place::local(y),
        rvalue: Rvalue::BinaryOp {
            op: if maximum { BinOp::FMax } else { BinOp::FMin },
            lhs,
            rhs,
        },
        span,
    });
    f.block_mut(block).set_term(Terminator::Return {
        value: Operand::copy_local(y),
        span,
    });
    let id = m.add_function(f);
    let grad =
        build_reverse_grad(&mut m, id, &AutodiffOptions::default()).expect("extremum derivative");
    verify_all(&mut m).expect("verified extremum");
    for x in [
        c,
        -1.5,
        0.5,
        -0.0,
        0.0,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::from_bits(0xfff0_0000_0000_1234),
    ] {
        let run = |name: &str| {
            let mut vm = Vm::new(&m);
            let v = vm.call_by_name(name, vec![Value::F64(x)]).expect("run");
            (v, vm.steps)
        };
        let (primal, p) = run("extremum");
        let (pair, r) = run(&grad.func_name);
        let Value::F64(primal) = primal else {
            panic!("scalar")
        };
        let Value::Tuple(pair) = pair else {
            panic!("pair")
        };
        let [Value::F64(y), Value::F64(d)] = pair.as_slice() else {
            panic!("two scalar values")
        };
        assert_eq!(y.to_bits(), primal.to_bits());
        let expected: f64 = if x.is_nan() && c.is_nan() {
            f64::NAN
        } else if x.to_bits() == c.to_bits() {
            if active_left {
                1.0
            } else {
                0.0
            }
        } else if y.to_bits() == x.to_bits() {
            1.0
        } else {
            0.0
        };
        assert_eq!(
            d.to_bits(),
            expected.to_bits(),
            "max={maximum}, left={active_left}, c={c:?}, x={x:?}"
        );
        if c != 0.0 && !c.is_nan() {
            assert!(
                r <= 3 * p,
                "max={maximum}, left={active_left}, c={c:?}, x={x:?} {p}->{r}"
            );
        }
    }
}
