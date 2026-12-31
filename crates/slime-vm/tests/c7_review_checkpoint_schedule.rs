//! Exact f32 adjoints across two overwritten, non-unit signed induction ranges.
use slime_mir::{
    autodiff::{build_reverse_vjp, AutodiffOptions, MemoryBudget},
    verify_all, BinOp, ConstValue, Function, Module, Operand, Place, Rvalue, Span, Statement,
    Terminator, TrapCode, Type,
};
use slime_vm::{Value, Vm, VmError};

fn squares(second_start: i32, second_end: Option<i32>) -> (Module, String, usize) {
    let span = Span::synthetic();
    let mut m = Module::new("squares");
    let mut f = Function::new("sample", Type::F32, span);
    let x = f.add_param("x", Type::F32, true, span);
    let int = |k| Operand::Const(ConstValue::I32(k));
    let limit = second_end
        .map(int)
        .unwrap_or_else(|| Operand::copy_local(f.add_param("n", Type::I32, false, span)));
    let i = f.add_local("i", Type::I32, true, span);
    let cond = f.add_local("cond", Type::Bool, true, span);
    let read = Operand::copy_local;
    let put = |id, rvalue| Statement::Assign {
        place: Place::local(id),
        rvalue,
        span,
    };
    let bin = |id, op, lhs, rhs| put(id, Rvalue::BinaryOp { op, lhs, rhs });
    let mut start = f.add_block();
    for (lo, hi) in [(-3, int(1)), (second_start, limit)] {
        let [head, body, end] = std::array::from_fn(|_| f.add_block());
        f.block_mut(start).push(put(i, Rvalue::Use(int(lo))));
        f.block_mut(start).set_term(Terminator::Goto(head));
        f.block_mut(head).push(bin(cond, BinOp::Lt, read(i), hi));
        f.block_mut(head).set_term(Terminator::Branch {
            cond: read(cond),
            then_block: body,
            else_block: end,
            span,
        });
        f.block_mut(body)
            .push(bin(x, BinOp::FMul, read(x), read(x)));
        f.block_mut(body)
            .push(bin(i, BinOp::CheckedAdd, read(i), int(2)));
        f.block_mut(body).set_term(Terminator::Goto(head));
        start = end;
    }
    f.block_mut(start).set_term(Terminator::Return {
        value: read(x),
        span,
    });
    let id = m.add_function(f);
    let opts = AutodiffOptions {
        memory_budget: MemoryBudget::Bytes(512),
        ..Default::default()
    };
    let vjp = build_reverse_vjp(&mut m, id, &opts).expect("bounded VJP");
    assert_eq!(vjp.stats.checkpointed_loops, 2);
    assert!(vjp.stats.tape_is_stack_only);
    assert!((1..=512).contains(&vjp.stats.estimated_tape_bytes));
    verify_all(&mut m).expect("valid MIR");
    let rev = &m.functions[vjp.func_id.index()];
    let arrays: Vec<_> = rev
        .locals
        .iter()
        .filter(|l| matches!(l.ty, Type::Array(..)))
        .collect();
    assert_eq!(arrays.len(), 4);
    for array in arrays {
        assert!(rev
            .blocks
            .iter()
            .flat_map(|b| &b.stmts)
            .any(|stmt| matches!(stmt,
            Statement::Assign { place, .. } if place.local == array.id)));
    }
    let blocks = rev.blocks.len();
    eprintln!(
        "end={second_end:?}, bytes={}, blocks={blocks}",
        vjp.stats.estimated_tape_bytes
    );
    (m, vjp.func_name, blocks)
}

#[test]
fn short_and_online_squares_preserve_each_scalar_version() {
    for stop in [-1, 1, 3, 65] {
        let (m, name, blocks) = squares(-1, Some(stop));
        if stop == 3 {
            assert_eq!(blocks, 1);
        }
        if stop == 65 {
            assert!(blocks > 1);
        }
        for input in [-1., -0.75, -0., 0., 0.125, 1.] {
            for seed in [-3.5, 0., 1., 2.25] {
                let mut history = Vec::new();
                let mut y = input;
                for _ in (-3..1).step_by(2).chain((-1..stop).step_by(2)) {
                    history.push(y);
                    y *= y;
                }
                let mut d = seed;
                for v in history.into_iter().rev() {
                    d = d * v + d * v;
                }
                let output = Vm::new(&m)
                    .call_by_name(&name, vec![Value::F32(input), Value::F32(seed)])
                    .expect("run");
                assert_eq!(
                    output,
                    Value::Tuple(vec![Value::F32(y), Value::F32(d)]),
                    "input={input} stop={stop} seed={seed}"
                );
            }
        }
    }
}

#[test]
fn overflowing_second_counter_cannot_be_removed() {
    let (m, name, blocks) = squares(i32::MAX - 1, Some(i32::MAX));
    assert!(blocks > 1);
    for (target, args) in [
        ("sample", vec![Value::F32(0.5)]),
        (&name[..], vec![Value::F32(0.5), Value::F32(1.)]),
    ] {
        assert!(matches!(
            Vm::new(&m).call_by_name(target, args),
            Err(VmError::Trap {
                code: TrapCode::IntegerOverflow,
                ..
            })
        ));
    }
}

#[test]
fn runtime_bound_selects_distinct_live_states() {
    let (m, name, blocks) = squares(-1, None);
    assert!(blocks > 1);
    for (stop, degree) in [(-1, 4), (1, 8), (3, 16)] {
        let output = Vm::new(&m)
            .call_by_name(
                &name,
                vec![Value::F32(-1.), Value::I32(stop), Value::F32(-0.5)],
            )
            .expect("runtime VJP");
        assert_eq!(
            output,
            Value::Tuple(vec![Value::F32(1.), Value::F32(degree as f32 * 0.5)])
        );
    }
}
