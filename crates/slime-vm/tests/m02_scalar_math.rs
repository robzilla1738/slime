//! Scalar derivatives must match the general emitter bit for bit, including
//! canonical NaN arithmetic and the sign of adjoints accumulated into zero.
use slime_mir::autodiff::{build_reverse_grad, AutodiffOptions, MemoryBudget};
use slime_mir::{
    verify_all, Function, Module, Operand, Place, Rvalue, Span, Statement, Terminator, Type, UnOp,
};
use slime_vm::{Value, Vm};

#[test]
fn scalar_math_preserves_edge_bits_and_step_ceiling() {
    for op in [
        UnOp::FSin,
        UnOp::FCos,
        UnOp::FTan,
        UnOp::FExp,
        UnOp::FLog,
        UnOp::FLog2,
        UnOp::FSqrt,
    ] {
        check(op, Type::F32);
        check(op, Type::F64);
    }
}

fn check(op: UnOp, ty: Type) {
    let mut m = Module::new("math");
    let span = Span::synthetic();
    let mut f = Function::new("primal", ty.clone(), span);
    let x = f.add_param("x", ty.clone(), false, span);
    let y = f.add_local("y", ty.clone(), false, span);
    let block = f.add_block();
    f.block_mut(block).push(Statement::Assign {
        place: Place::local(y),
        rvalue: Rvalue::UnaryOp {
            op,
            operand: Operand::copy_local(x),
        },
        span,
    });
    f.block_mut(block).set_term(Terminator::Return {
        value: Operand::copy_local(y),
        span,
    });
    let id = m.add_function(f);
    let grad = build_reverse_grad(&mut m, id, &AutodiffOptions::default()).expect("gradient");
    let reference = build_reverse_grad(
        &mut m,
        id,
        &AutodiffOptions {
            generated_name: Some("reference".into()),
            memory_budget: MemoryBudget::Bytes(2048),
            ..Default::default()
        },
    )
    .expect("bounded gradient");
    verify_all(&mut m).expect("verify both implementations");
    let mut inputs = vec![-0.0, 0.0, -0.5, 0.625, f64::INFINITY, f64::NEG_INFINITY]
        .into_iter()
        .map(|x| {
            if ty == Type::F64 {
                Value::F64(x)
            } else {
                Value::F32(x as f32)
            }
        })
        .collect::<Vec<_>>();
    inputs.push(if ty == Type::F64 {
        Value::F64(f64::from_bits(0xfff0_0000_0000_0123))
    } else {
        Value::F32(f32::from_bits(0xff80_0123))
    });
    for input in inputs {
        let run = |name: &str| {
            let mut vm = Vm::new(&m);
            let value = vm.call_by_name(name, vec![input.clone()]).expect("execute");
            (value, vm.steps)
        };
        let (primal, p) = run("primal");
        let (actual, r) = run(&grad.func_name);
        let (expected, _) = run(&reference.func_name);
        let Value::Tuple(actual) = actual else {
            panic!("gradient tuple")
        };
        let Value::Tuple(expected) = expected else {
            panic!("reference tuple")
        };
        assert_eq!(bits(&actual[0]), bits(&primal), "{op:?} primal {input:?}");
        assert_eq!(
            bits(&actual[1]),
            bits(&expected[1]),
            "{op:?} adjoint {input:?}"
        );
        assert!(r <= 3 * p, "{op:?} {ty:?} reverse={r} primal={p}");
    }
}

fn bits(value: &Value) -> u64 {
    match value {
        Value::F32(x) => u64::from(x.to_bits()),
        Value::F64(x) => x.to_bits(),
        _ => panic!("floating point scalar"),
    }
}
