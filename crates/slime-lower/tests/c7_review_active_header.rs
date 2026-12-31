//! The final test of a while loop can contribute to its derivative.
use slime_mir::autodiff::{build_reverse_vjp, AutodiffOptions, MemoryBudget};
use slime_mir::*;
use slime_vm::{Value, Vm};

fn active_header() -> (Module, FuncId) {
    let mut m = Module::new("header");
    let s = Span::new(2, 3, 17);
    let mut f = Function::new("series", Type::F32, s);
    let x = f.add_param("x", Type::F32, false, s);
    let n = f.add_param("n", Type::I32, false, s);
    let run = f.add_param("run", Type::Bool, false, s);
    let y = f.add_local("y", Type::F32, true, s);
    let i = f.add_local("i", Type::I32, true, s);
    let more = f.add_local("more", Type::Bool, true, s);
    let [start, header, body, exit] = std::array::from_fn(|_| f.add_block());
    let assign = |l, r| Statement::Assign {
        place: Place::local(l),
        rvalue: r,
        span: s,
    };
    let binary = |op, l, r| Rvalue::BinaryOp {
        op,
        lhs: Operand::copy_local(l),
        rhs: r,
    };
    f.block_mut(start)
        .push(assign(y, Rvalue::Use(Operand::copy_local(x))));
    f.block_mut(start)
        .push(assign(i, Rvalue::Use(Operand::Const(ConstValue::I32(0)))));
    f.block_mut(start).set_term(Terminator::Branch {
        cond: Operand::copy_local(run),
        then_block: header,
        else_block: exit,
        span: s,
    });
    f.block_mut(header)
        .push(assign(y, binary(BinOp::FMul, y, Operand::copy_local(x))));
    f.block_mut(header)
        .push(assign(more, binary(BinOp::Lt, i, Operand::copy_local(n))));
    f.block_mut(header).set_term(Terminator::Branch {
        cond: Operand::copy_local(more),
        then_block: body,
        else_block: exit,
        span: s,
    });
    f.block_mut(body)
        .push(assign(y, binary(BinOp::FAdd, y, Operand::copy_local(x))));
    f.block_mut(body).push(assign(
        i,
        binary(BinOp::CheckedAdd, i, Operand::Const(ConstValue::I32(1))),
    ));
    f.block_mut(body).set_term(Terminator::Goto(header));
    f.block_mut(exit).set_term(Terminator::Return {
        value: Operand::copy_local(y),
        span: s,
    });
    let id = m.add_function(f);
    verify_all(&mut m).expect("primal");
    (m, id)
}

#[test]
fn header_derivative_counts_exit_test_but_never_bypass() {
    for limit in [96, 512] {
        let (mut m, id) = active_header();
        let opts = AutodiffOptions {
            memory_budget: MemoryBudget::Bytes(limit),
            ..Default::default()
        };
        let report = build_reverse_vjp(&mut m, id, &opts).expect("bounded VJP");
        verify_all(&mut m).expect("verified VJP");
        assert_eq!(report.stats.checkpointed_loops, 1);
        assert!((1..=limit).contains(&report.stats.estimated_tape_bytes));
        for run in [false, true] {
            for n in [0, 1, 2, 9, 37] {
                let x = 1.0f32;
                let seed = 0.75f32;
                let mut y = x;
                let mut dy = 1.0;
                if run {
                    for i in 0..=n {
                        dy = dy * x + y;
                        y *= x;
                        if i < n {
                            y += x;
                            dy += 1.0;
                        }
                    }
                }
                let got = Vm::new(&m)
                    .call_by_name(
                        &report.func_name,
                        vec![
                            Value::F32(x),
                            Value::I32(n),
                            Value::Bool(run),
                            Value::F32(seed),
                        ],
                    )
                    .expect("series VJP");
                assert_eq!(
                    got,
                    Value::Tuple(vec![Value::F32(y), Value::F32(seed * dy)]),
                    "n={n} run={run} limit={limit}"
                );
            }
        }
    }
}
