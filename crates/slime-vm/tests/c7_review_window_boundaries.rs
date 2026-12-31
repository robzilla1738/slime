//! Compare dynamic checkpoint compactions with exact, unbounded scalar reverse arithmetic.
use slime_mir::{
    autodiff::{build_reverse_vjp, AutodiffOptions, MemoryBudget},
    verify_all, BinOp, ConstValue, Function, Module, Operand, Place, Rvalue, Span, Statement,
    Terminator, Type,
};
use slime_vm::{Value, Vm};

#[test]
fn dynamic_trip_counts_cover_checkpoint_compaction() {
    for (budget, slots) in [(48, 1), (60, 2), (116, 3), (148, 4), (172, 5)] {
        let span = Span::synthetic();
        let mut m = Module::new("two_writes");
        let mut f = Function::new("iter", Type::F32, span);
        let x = f.add_param("x", Type::F32, false, span);
        let n = f.add_param("n", Type::I32, false, span);
        let acc = f.add_local("acc", Type::F32, true, span);
        let tmp = f.add_local("tmp", Type::F32, true, span);
        let i = f.add_local("i", Type::I32, true, span);
        let cond = f.add_local("cond", Type::Bool, true, span);
        let [start, head, body, end] = std::array::from_fn(|_| f.add_block());
        let copy = Operand::copy_local;
        let int = |k| Operand::Const(ConstValue::I32(k));
        let assign = |place, rvalue| Statement::Assign {
            place,
            rvalue,
            span,
        };
        let put = |local, value| assign(Place::local(local), value);
        let bin = |op, lhs, rhs| Rvalue::BinaryOp { op, lhs, rhs };
        f.block_mut(start).push(put(acc, Rvalue::Use(copy(x))));
        f.block_mut(start).push(put(i, Rvalue::Use(int(0))));
        f.block_mut(start).set_term(Terminator::Goto(head));
        f.block_mut(head)
            .push(put(cond, bin(BinOp::Lt, copy(i), copy(n))));
        f.block_mut(head).set_term(Terminator::Branch {
            cond: copy(cond),
            then_block: body,
            else_block: end,
            span,
        });
        for op in [BinOp::FMul, BinOp::FAdd] {
            f.block_mut(body)
                .push(put(tmp, bin(op, copy(acc), copy(x))));
            f.block_mut(body).push(put(acc, Rvalue::Use(copy(tmp))));
        }
        f.block_mut(body)
            .push(put(i, bin(BinOp::CheckedAdd, copy(i), int(1))));
        f.block_mut(body).set_term(Terminator::Goto(head));
        f.block_mut(end).set_term(Terminator::Return {
            value: copy(acc),
            span,
        });
        let id = m.add_function(f);
        let opt = AutodiffOptions {
            memory_budget: MemoryBudget::Bytes(budget),
            ..Default::default()
        };
        let vjp = build_reverse_vjp(&mut m, id, &opt).expect("checkpoint VJP");
        assert_eq!(vjp.stats.checkpoint_slots, slots);
        assert_eq!(vjp.stats.checkpointed_loops, 1);
        assert!((1..=budget).contains(&vjp.stats.estimated_tape_bytes));
        verify_all(&mut m).expect("valid MIR");
        for trips in [-1, 0, 1, 2, 4, 6, 8, 10, 16, 17, 31, 32, 33, 47, 64, 65] {
            let x = -0.97_f32;
            let mut y = x;
            let mut history = Vec::new();
            for _ in 0..trips {
                history.push(y);
                y = y * x + x;
            }
            let mut vm = Vm::new(&m);
            assert_eq!(
                vm.call_by_name("iter", vec![Value::F32(x), Value::I32(trips)])
                    .expect("primal"),
                Value::F32(y)
            );

            let seed = -1.3_f32;
            let mut dx = 0_f32;
            let mut dy = seed;
            for &old in history.iter().rev() {
                dx += dy;
                dx += old * dy;
                dy *= x;
            }
            dx += dy;
            let mut vm = Vm::new(&m);
            let result = vm
                .call_by_name(
                    &vjp.func_name,
                    vec![Value::F32(x), Value::I32(trips), Value::F32(seed)],
                )
                .expect("VJP");
            assert_eq!(
                result,
                Value::Tuple(vec![Value::F32(y), Value::F32(dx)]),
                "budget={budget} trips={trips}"
            );
        }
    }
}
