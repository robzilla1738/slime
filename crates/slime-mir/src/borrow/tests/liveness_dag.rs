//! Appending a disconnected block must not change any reachable facts.
use super::*;

fn diamond(pattern: u32) -> Function {
    let span = Span::synthetic();
    let mut f = Function::new("diamond", Type::U32, span);
    let flag = f.add_param("flag", Type::Bool, false, span);
    let values: [LocalId; 128] =
        std::array::from_fn(|i| f.add_param(format!("a{i}"), Type::U32, false, span));
    let pair = f.add_param("pair", Type::Tuple(vec![Type::U32, Type::U32]), false, span);
    let dst = f.add_local("dst", Type::U32, true, span);
    let entry = f.add_block();
    let exit = f.add_block();
    let left = f.add_block();
    let right = f.add_block();
    f.block_mut(entry).set_term(Terminator::Branch {
        cond: Operand::copy_local(flag),
        then_block: right,
        else_block: left,
        span,
    });
    for (arm, b) in [left, right].into_iter().enumerate() {
        let read = if pattern & (1 << arm) == 0 {
            Place::local(values[(pattern as usize + arm) % values.len()])
        } else {
            Place::local(pair).field(arm as u32)
        };
        f.block_mut(b).push(Statement::Assign {
            place: Place::local(dst),
            rvalue: Rvalue::Use(Operand::Copy(read)),
            span,
        });
        f.block_mut(b).set_term(Terminator::Goto(exit));
    }
    f.block_mut(exit).set_term(Terminator::Return {
        value: Operand::copy_local(dst),
        span,
    });
    f
}

fn analyze(f: &Function) -> Liveness {
    let (order, cycles) = control_flow::order_and_cycles(f);
    compute_liveness(f, &order, &cycles)
}

fn compare(mut f: Function) {
    let dag = analyze(&f);
    let detached = f.add_block();
    f.block_mut(detached).set_term(Terminator::Goto(detached));
    let general = analyze(&f);
    assert_eq!(dag.extended, general.extended);
    assert_eq!(dag.indices, general.indices);
    assert_eq!(dag.single_def, general.single_def);
    for b in 0..detached.index() {
        assert!(dag.live_in[b] == general.live_in[b], "entry facts for {b}");
        let expected = &general.loan_ends[b];
        assert_eq!(dag.loan_ends[b].len(), expected.len());
        for (a, b) in dag.loan_ends[b].iter().zip(expected) {
            assert_eq!(
                (a.statement, a.local, &a.remaining),
                (b.statement, b.local, &b.remaining)
            );
        }
    }
}

#[test]
fn reordered_diamonds_keep_precise_fields_and_word_boundaries() {
    for pattern in 0..128 {
        let f = diamond(pattern);
        let facts = analyze(&f);
        assert!(facts.live_in[0].contains(&LocalId(0)));
        assert!(facts.live_in[1].contains(&LocalId(130)));
        assert!(!facts.live_in[0].contains(&LocalId(130)));
        compare(f);
    }
}

#[test]
fn extension_keeps_a_borrowed_temporary_alive_without_changing_predecessors() {
    let span = Span::synthetic();
    let mut f = Function::new("extended", Type::U32, span);
    let first = f.add_block();
    let second = f.add_block();
    let tmp = f.add_local("tmp", Type::U32, false, span);
    f.locals[tmp.index()].is_temporary = true;
    let r = f.add_local(
        "r",
        Type::Ref {
            mutable: false,
            inner: Box::new(Type::U32),
        },
        false,
        span,
    );
    f.block_mut(first).push(Statement::Assign {
        place: Place::local(tmp),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(42))),
        span,
    });
    f.block_mut(first).push(Statement::Assign {
        place: Place::local(r),
        rvalue: Rvalue::Borrow {
            place: Place::local(tmp),
            mutable: false,
        },
        span,
    });
    f.block_mut(first).set_term(Terminator::Goto(second));
    f.block_mut(second)
        .push(Statement::StorageDead { local: tmp, span });
    let copied = f.add_local("copy", Type::U32, false, span);
    f.block_mut(second).push(Statement::Assign {
        place: Place::local(copied),
        rvalue: Rvalue::Use(Operand::copy_local(tmp)),
        span,
    });
    f.block_mut(second).set_term(Terminator::Return {
        value: Operand::Copy(Place::local(r).deref()),
        span,
    });
    let facts = analyze(&f);
    assert!(facts.extended.contains(&(second.index(), 0)));
    assert!(facts.live_in[second.index()].contains(&r));
    assert!(!facts.live_in[second.index()].contains(&tmp));
    compare(f);
}
