//! Runtime cotangents must keep their singularity guards even when grad has a known seed.
use slime_mir::autodiff::{build_reverse_grad, build_reverse_vjp, AutodiffOptions, MemoryBudget};
use slime_mir::{
    verify_all, BinOp, ConstValue, Function, Module, Operand, Place, Rvalue, Span, Statement,
    Terminator, Type, UnOp,
};
use slime_vm::{Value, Vm};

fn bits(value: Value) -> (u64, u64) {
    let Value::Tuple(v) = value else {
        panic!("expected pair")
    };
    let [Value::F64(y), Value::F64(d)] = v.as_slice() else {
        panic!("expected scalar gradient")
    };
    (y.to_bits(), d.to_bits())
}

#[test]
fn overwritten_unit_product_and_runtime_seed_at_sqrt_zero() {
    let s = Span::synthetic();
    let mut m = Module::new("seed");
    let mut f = Function::new("sample", Type::F64, s);
    let x = f.add_param("x", Type::F64, true, s);
    let y = f.add_local("y", Type::F64, true, s);
    let b = f.add_block();
    let copy = Operand::copy_local;
    let mut assign = |local, rvalue| {
        f.block_mut(b).push(Statement::Assign {
            place: Place::local(local),
            rvalue,
            span: s,
        })
    };
    assign(
        x,
        Rvalue::BinaryOp {
            op: BinOp::FMul,
            lhs: copy(x),
            rhs: Operand::Const(ConstValue::F64(1.0)),
        },
    );
    assign(
        y,
        Rvalue::UnaryOp {
            op: UnOp::FSqrt,
            operand: copy(x),
        },
    );
    assign(
        x,
        Rvalue::UnaryOp {
            op: UnOp::FCos,
            operand: copy(x),
        },
    );
    assign(
        x,
        Rvalue::BinaryOp {
            op: BinOp::FSub,
            lhs: copy(y),
            rhs: copy(x),
        },
    );
    f.block_mut(b).set_term(Terminator::Return {
        value: copy(x),
        span: s,
    });
    let id = m.add_function(f);
    let budget = |name: &str| AutodiffOptions {
        generated_name: Some(name.to_owned()),
        memory_budget: MemoryBudget::Bytes(4096),
        ..Default::default()
    };
    let grad = build_reverse_grad(&mut m, id, &AutodiffOptions::default()).expect("grad");
    let vjp = build_reverse_vjp(&mut m, id, &AutodiffOptions::default()).expect("VJP");
    build_reverse_grad(&mut m, id, &budget("full_grad")).expect("oracle grad");
    build_reverse_vjp(&mut m, id, &budget("full_vjp")).expect("oracle VJP");
    verify_all(&mut m).expect("verified");
    let mut costs = (0, 0);
    for x in [
        -0.0,
        0.0,
        0.25,
        4.0,
        f64::INFINITY,
        f64::from_bits(0x7ff0000000001010),
    ] {
        let run = |name: &str, seed: Option<f64>| {
            let mut vm = Vm::new(&m);
            let mut args = vec![Value::F64(x)];
            args.extend(seed.map(Value::F64));
            let value = vm.call_by_name(name, args).expect("run");
            (value, vm.steps)
        };
        let (primal, p) = run("sample", None);
        let (actual, r) = run(&grad.func_name, None);
        let grad_bits = bits(actual);
        assert_eq!(grad_bits, bits(run("full_grad", None).0));
        let Value::F64(original) = primal else {
            panic!("primal")
        };
        assert_eq!(grad_bits.0, original.to_bits());
        if x > 0.0 && x.is_finite() {
            let expected = 0.5 / x.sqrt() + x.sin();
            assert!((f64::from_bits(grad_bits.1) - expected).abs() < 1e-14);
        }
        for seed in [0.0, -0.0, 1.0, -1.0, 3.75] {
            let pair = bits(run(&vjp.func_name, Some(seed)).0);
            assert_eq!(pair, bits(run("full_vjp", Some(seed)).0));
            if seed == 0.0 && x == 0.0 {
                assert_eq!(f64::from_bits(pair.1), 0.0);
            }
        }
        costs = (p, r);
    }
    let (p, r) = costs;
    eprintln!("mixed sqrt-cos cost {p}->{r}");
    assert!(r <= 3 * p, "primal {p} vs grad {r}");
}
