//! A mutable address is read twice across a write, paired with a shared reference.
use slime_mir::{
    autodiff::{build_reverse_vjp, AutodiffOptions, MemoryBudget},
    verify_all, BinOp, ConstValue, Function, Module, Operand, Place, Rvalue, Span, Statement,
    Terminator, Type,
};
use slime_vm::{Value, Vm};

#[test]
fn mutable_reference_is_reread_between_two_assignments_per_iteration() {
    let span = Span::synthetic();
    let mut m = Module::new("two_writes");
    let mut f = Function::new("iter", Type::F32, span);
    let x = f.add_param("x", Type::F32, false, span);
    let acc = f.add_local("acc", Type::F32, true, span);
    let tmp = f.add_local("tmp", Type::F32, true, span);
    let i = f.add_local("i", Type::I32, true, span);
    let cond = f.add_local("cond", Type::Bool, true, span);
    let reference = |mutable| Type::Ref {
        mutable,
        inner: Box::new(Type::F32),
    };
    let cell = f.add_local("cell", reference(true), true, span);
    let input = f.add_local("input", reference(false), true, span);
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
        .push(put(cond, bin(BinOp::Lt, copy(i), int(3))));
    f.block_mut(head).set_term(Terminator::Branch {
        cond: copy(cond),
        then_block: body,
        else_block: end,
        span,
    });
    for (dst, src, mutable) in [(input, x, false), (cell, acc, true)] {
        f.block_mut(body).push(put(
            dst,
            Rvalue::Borrow {
                mutable,
                place: Place::local(src),
            },
        ));
    }
    let via = |id| Operand::Copy(Place::local(id).deref());
    for op in [BinOp::FMul, BinOp::FAdd] {
        f.block_mut(body)
            .push(put(tmp, bin(op, via(cell), via(input))));
        f.block_mut(body)
            .push(assign(Place::local(cell).deref(), Rvalue::Use(copy(tmp))));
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
        memory_budget: MemoryBudget::Bytes(768),
        ..Default::default()
    };
    let vjp = build_reverse_vjp(&mut m, id, &opt).expect("generate VJP");
    assert_eq!(vjp.stats.checkpointed_loops, 1);
    assert!((1..=768).contains(&vjp.stats.estimated_tape_bytes));
    verify_all(&mut m).expect("valid MIR");
    for x in [-2., -1., -0.5, 0., 0.25, 1., 1.5] {
        let mut y = x;
        let mut history = Vec::new();
        for _ in 0..3 {
            history.push(y);
            y = y * x + x;
        }
        let mut vm = Vm::new(&m);
        assert_eq!(
            vm.call_by_name("iter", vec![Value::F32(x)])
                .expect("primal"),
            Value::F32(y)
        );
        let primal = vm.steps;
        for seed in [-3., -0.5, -0., 0., 1., 1.5] {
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
                .call_by_name(&vjp.func_name, vec![Value::F32(x), Value::F32(seed)])
                .expect("VJP");
            assert_eq!(
                result,
                Value::Tuple(vec![Value::F32(y), Value::F32(dx)]),
                "x={x} seed={seed}"
            );
            if x == 1. && seed == 1. {
                eprintln!(
                    "{primal}→{} steps, {} blocks, {} bytes",
                    vm.steps,
                    m.functions[vjp.func_id.index()].blocks.len(),
                    vjp.stats.estimated_tape_bytes
                );
            }
        }
    }
}
