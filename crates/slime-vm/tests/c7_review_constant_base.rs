//! Constant bases exercise exponent derivatives, including inactive seeds.
use slime_mir::autodiff::{build_reverse_vjp, AutodiffOptions, MemoryBudget};
use slime_mir::{
    verify_all, BinOp, ConstValue, Function, Module, Operand, Place, Rvalue, Span, Statement,
    Terminator, Type,
};
use slime_vm::{Value, Vm};

#[test]
fn signed_zero_and_unordered_constant_bases_keep_exponent_guards() {
    for base in [
        -0.0,
        0.0,
        -1.0,
        1.0,
        2.0,
        f32::INFINITY,
        f32::from_bits(0x7fa0_1234),
    ] {
        let span = Span::synthetic();
        let mut f = Function::new("exp_only", Type::F32, span);
        let p = f.add_param("p", Type::F32, false, span);
        let result = f.add_local("z", Type::F32, false, span);
        let start = f.add_block();
        f.block_mut(start).push(Statement::Assign {
            place: Place::local(result),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::FPow,
                lhs: Operand::Const(ConstValue::F32(base)),
                rhs: Operand::copy_local(p),
            },
            span,
        });
        f.block_mut(start).set_term(Terminator::Return {
            value: Operand::copy_local(result),
            span,
        });
        let mut module = Module::new("exp_only");
        let id = module.add_function(f);
        let fast = build_reverse_vjp(&mut module, id, &AutodiffOptions::default()).expect("VJP");
        let bounded = build_reverse_vjp(
            &mut module,
            id,
            &AutodiffOptions {
                generated_name: Some("bounded".into()),
                memory_budget: MemoryBudget::Bytes(4096),
                ..Default::default()
            },
        )
        .expect("bounded VJP");
        verify_all(&mut module).expect("valid derivative");
        for power in [-1.0, -0.0, 0.5, 3.0, f32::NAN] {
            for seed in [0.0, -0.0, -2.0, 1.0] {
                let call = |name: &str| {
                    let Value::Tuple(values) = Vm::new(&module)
                        .call_by_name(name, vec![Value::F32(power), Value::F32(seed)])
                        .expect("evaluate VJP")
                    else {
                        panic!("expected tuple")
                    };
                    let [Value::F32(y), Value::F32(dp)] = values.as_slice() else {
                        panic!("expected pair")
                    };
                    (y.to_bits(), dp.to_bits())
                };
                let actual = call(&fast.func_name);
                assert_eq!(
                    actual,
                    call(&bounded.func_name),
                    "base={base} power={power} seed={seed}"
                );
                if base == 2.0 && power == 3.0 {
                    assert_eq!(f32::from_bits(actual.0), 8.0);
                    assert_eq!(f32::from_bits(actual.1), seed * 8.0 * 2.0_f32.ln());
                }
            }
        }
    }
}
