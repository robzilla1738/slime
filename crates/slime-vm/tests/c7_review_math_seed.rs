//! Check unit multiplication followed by a square root with explicit reverse seeds.
use slime_mir::autodiff::{build_reverse_grad, build_reverse_vjp, AutodiffOptions, MemoryBudget};
use slime_mir::{
    verify_all, BinOp, ConstValue, Function, Module, Operand, Place, Rvalue, Span, Statement,
    Terminator, Type, UnOp,
};
use slime_vm::{Value, Vm};

// A literal unit multiplier may disappear inside arithmetic, but the seed
// controlling the derivative at sqrt(0) may still be supplied at runtime.
#[test]
fn scalar_unit_product_retains_dynamic_seed_and_singular_root_behavior() {
    let span = Span::synthetic();
    let mut f = Function::new("root", Type::F64, span);
    let x = f.add_param("x", Type::F64, true, span);
    let tmp = f.add_local("tmp", Type::F64, true, span);
    let b = f.add_block();
    f.block_mut(b).push(Statement::Assign {
        place: Place::local(tmp),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::FMul,
            lhs: Operand::Const(ConstValue::F64(1.0)),
            rhs: Operand::copy_local(x),
        },
        span,
    });
    f.block_mut(b).push(Statement::Assign {
        place: Place::local(x),
        rvalue: Rvalue::UnaryOp {
            op: UnOp::FSqrt,
            operand: Operand::copy_local(tmp),
        },
        span,
    });
    f.block_mut(b).set_term(Terminator::Return {
        value: Operand::copy_local(x),
        span,
    });
    let mut m = Module::new("root");
    let id = m.add_function(f);
    let grad = build_reverse_grad(&mut m, id, &AutodiffOptions::default()).expect("grad");
    let vjp = build_reverse_vjp(&mut m, id, &AutodiffOptions::default()).expect("vjp");
    let reference = build_reverse_vjp(
        &mut m,
        id,
        &AutodiffOptions {
            memory_budget: MemoryBudget::Bytes(4096),
            generated_name: Some("reference".into()),
            ..Default::default()
        },
    )
    .expect("bounded VJP");
    verify_all(&mut m).expect("valid derivatives");
    let run = |name: &str, args| {
        let Value::Tuple(fields) = Vm::new(&m).call_by_name(name, args).expect("call") else {
            panic!("expected tuple")
        };
        let [Value::F64(y), Value::F64(dx)] = fields.as_slice() else {
            panic!("expected two scalars")
        };
        (y.to_bits(), dx.to_bits())
    };
    for x in [
        0.0,
        -0.0,
        4.0,
        f64::from_bits(1),
        f64::INFINITY,
        f64::from_bits(0xfff0_0000_0000_0007),
    ] {
        for seed in [-0.0, 0.0, 1.0, -2.0] {
            let args = vec![Value::F64(x), Value::F64(seed)];
            let actual = run(&vjp.func_name, args.clone());
            assert_eq!(actual, run(&reference.func_name, args));
            if seed == 1.0 {
                assert_eq!(actual, run(&grad.func_name, vec![Value::F64(x)]));
            }
            if x == 4.0 && seed == -2.0 {
                assert_eq!(actual, (2.0f64.to_bits(), (-0.5f64).to_bits()));
            }
        }
    }
}
