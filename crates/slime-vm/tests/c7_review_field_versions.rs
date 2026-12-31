//! A tuple copy must retain its two independent primal values across swaps and writes.
use slime_mir::autodiff::{build_reverse_vjp, AutodiffOptions, MemoryBudget};
use slime_mir::{
    verify_all, AggregateKind, BinOp, ConstValue, Function, Module, Operand, Place, Rvalue, Span,
    Statement, Terminator, Type,
};
use slime_vm::{Value, Vm};

#[test]
fn tuple_snapshot_survives_swap_then_overwrite_for_every_seed() {
    let span = Span::synthetic();
    let mut f = Function::new("saved_pair", Type::F64, span);
    let x = f.add_param("x", Type::F64, false, span);
    let pair = Type::Tuple(vec![Type::F64, Type::F64]);
    let src = f.add_local("src", pair.clone(), true, span);
    let copy = f.add_local("copy", pair, false, span);
    let sum = f.add_local("sum", Type::F64, false, span);
    let y = f.add_local("y", Type::F64, false, span);
    let b = f.add_block();
    let assign = |place, rvalue| Statement::Assign {
        place,
        rvalue,
        span,
    };
    let field = |local, idx| Place::local(local).field(idx);
    let block = f.block_mut(b);
    block.push(assign(
        Place::local(src),
        Rvalue::Aggregate {
            kind: AggregateKind::Tuple,
            operands: vec![Operand::copy_local(x), Operand::Const(ConstValue::F64(2.0))],
        },
    ));
    block.push(assign(
        Place::local(copy),
        Rvalue::Use(Operand::copy_local(src)),
    ));
    block.push(Statement::Swap {
        a: field(src, 0),
        b: field(src, 1),
        span,
    });
    block.push(assign(
        field(src, 1),
        Rvalue::Use(Operand::Copy(field(copy, 1))),
    ));
    block.push(assign(
        Place::local(sum),
        Rvalue::BinaryOp {
            op: BinOp::FAdd,
            lhs: Operand::Copy(field(src, 0)),
            rhs: Operand::Copy(field(copy, 0)),
        },
    ));
    block.push(assign(
        Place::local(y),
        Rvalue::BinaryOp {
            op: BinOp::FMul,
            lhs: Operand::copy_local(sum),
            rhs: Operand::Copy(field(copy, 0)),
        },
    ));
    block.set_term(Terminator::Return {
        value: Operand::copy_local(y),
        span,
    });
    let mut m = Module::new("saved_pair");
    let id = m.add_function(f);
    let compact = build_reverse_vjp(&mut m, id, &AutodiffOptions::default()).expect("vjp");
    let bounded = build_reverse_vjp(
        &mut m,
        id,
        &AutodiffOptions {
            generated_name: Some("bounded".into()),
            memory_budget: MemoryBudget::Bytes(4096),
            ..Default::default()
        },
    )
    .expect("bounded vjp");
    verify_all(&mut m).expect("valid MIR");
    for x in [3.0, -2.0, -0.0, 0.5, f64::from_bits(0x7ff0_0000_0000_0005)] {
        for seed in [-3.0, 0.0, 0.5] {
            let call = |name: &str| {
                let Value::Tuple(out) = Vm::new(&m)
                    .call_by_name(name, vec![Value::F64(x), Value::F64(seed)])
                    .expect("call")
                else {
                    panic!("tuple")
                };
                let [Value::F64(y), Value::F64(dx)] = out.as_slice() else {
                    panic!("two scalars")
                };
                (*y, *dx)
            };
            let (y, dx) = call(&compact.func_name);
            let (by, bdx) = call(&bounded.func_name);
            assert_eq!((y.to_bits(), dx.to_bits()), (by.to_bits(), bdx.to_bits()));
            if x.is_finite() {
                assert_eq!(y, (x + 2.0) * x);
                assert_eq!(dx, seed * (2.0 * x + 2.0));
            }
        }
    }
}
