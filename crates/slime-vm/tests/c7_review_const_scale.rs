//! A literal scale should agree with runtime evaluation even for -0 and
//! the smallest negative subnormal, independent of any atan2 formula.
use slime_mir::{
    autodiff::{build_reverse_vjp, AutodiffOptions, MemoryBudget},
    verify_all, BinOp, ConstValue, Function, Module, Operand, Place, Rvalue, Span, Statement,
    Terminator, Type, UnOp,
};
use slime_vm::{Value, Vm};
#[test]
fn absolute_scale_preserves_f32_seeded_results() {
    for bits in [
        0x8000_0000,
        0x8000_0001,
        0x8080_0000,
        0xbf40_0000,
        0xff7f_ffff,
        0xff80_0000,
        0xff80_0042,
    ] {
        let mut m = Module::new("scale");
        let span = Span::synthetic();
        let mut f = Function::new("scale", Type::F32, span);
        let x = f.add_param("x", Type::F32, false, span);
        let magnitude = f.add_local("magnitude", Type::F32, false, span);
        let result = f.add_local("result", Type::F32, false, span);
        let block = f.add_block();
        f.block_mut(block).push(Statement::Assign {
            place: Place::local(magnitude),
            rvalue: Rvalue::UnaryOp {
                op: UnOp::FAbs,
                operand: Operand::Const(ConstValue::F32(f32::from_bits(bits))),
            },
            span,
        });
        f.block_mut(block).push(Statement::Assign {
            place: Place::local(result),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::FMul,
                lhs: Operand::copy_local(magnitude),
                rhs: Operand::copy_local(x),
            },
            span,
        });
        f.block_mut(block).set_term(Terminator::Return {
            value: Operand::copy_local(result),
            span,
        });
        let id = m.add_function(f);
        let vjp = build_reverse_vjp(&mut m, id, &Default::default()).expect("vjp");
        let oracle = build_reverse_vjp(
            &mut m,
            id,
            &AutodiffOptions {
                memory_budget: MemoryBudget::Bytes(2048),
                generated_name: Some("reference".into()),
                ..Default::default()
            },
        )
        .expect("bounded");
        verify_all(&mut m).expect("valid scale");
        for x in [-0.0, 1.0, -2.0] {
            for seed in [-0.0, 0.0, -1.5, 3.0] {
                let run = |name: &str| {
                    Vm::new(&m)
                        .call_by_name(name, vec![Value::F32(x), Value::F32(seed)])
                        .expect("execute")
                };
                let got = run(&vjp.func_name);
                let expected = run(&oracle.func_name);
                assert!(
                    got.bit_eq(&expected),
                    "{bits:#x} x={x} seed={seed}: {got:?} vs {expected:?}"
                );
            }
        }
    }
}
