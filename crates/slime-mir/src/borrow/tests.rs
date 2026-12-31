use super::*;
use super::control_flow;

mod liveness_dag;

#[test]
fn joins_propagate_new_loans_and_allocations_even_when_moves_are_stable() {
    let mut state = FlowState {
        indices: &[IndexFact::Dynamic; 4],
        single_def: &[false; 4],
        moves: MoveStates::entry(4, 4),
        borrows: Rc::new(BTreeMap::new()),
        targets: Rc::new(BTreeSet::new()),
        bounds: Rc::new(BTreeSet::new()),
        heap_allocs: Rc::new(BTreeSet::new()),
    };
    let mut incoming = state.clone();
    assert!(!state.join_from(&incoming));
    let borrower = LocalId(2);
    for owner in [LocalId(0), LocalId(1)] {
        Rc::make_mut(&mut incoming.targets).insert(owner);
        Rc::make_mut(&mut incoming.borrows).insert(borrower, vec![ActiveBorrow {
            borrower,
            borrower_path: Vec::new(),
            target: Place::local(owner),
            mutable: false,
            is_view: true,
            range: None,
            col_fields: None,
            span: Span::synthetic(),
        }]);
        assert!(state.join_from(&incoming));
        assert!(!state.join_from(&incoming));
    }
    assert_eq!(state.borrows_for(borrower).len(), 2);
    incoming.set_heap_alloc(LocalId(3));
    assert!(state.join_from(&incoming));
    assert!(state.heap_allocs.contains(&LocalId(3)));
    assert!(!state.join_from(&incoming));
}

#[test]
fn loop_propagates_a_late_owner_through_a_long_chain() {
    let span = Span::synthetic();
    let mut f = Function::new("shift", Type::U32, span);
    let first = f.add_param("first", Type::U32, true, span);
    let late = f.add_param("late", Type::U32, true, span);
    let repeat = f.add_param("repeat", Type::Bool, false, span);
    let entry = f.add_block();
    let body = f.add_block();
    let exit = f.add_block();
    let borrow = |local| Rvalue::Borrow { place: Place::local(local), mutable: false };
    let chain: [LocalId; 80] = std::array::from_fn(|i| {
        let ty = Type::Ref { mutable: false, inner: Box::new(Type::U32) };
        let local = f.add_local(format!("r{i}"), ty, true, span);
        f.block_mut(entry).push(Statement::Assign {
            place: Place::local(local), rvalue: borrow(first), span,
        });
        local
    });
    for pair in chain.windows(2) {
        f.block_mut(body).push(Statement::Assign {
            place: Place::local(pair[0]), rvalue: Rvalue::Use(Operand::copy_local(pair[1])), span,
        });
    }
    f.block_mut(entry).set_term(Terminator::Goto(body));
    f.block_mut(body).push(Statement::Assign {
        place: Place::local(chain[chain.len() - 1]), rvalue: borrow(late), span,
    });
    f.block_mut(body).set_term(Terminator::Branch {
        cond: Operand::copy_local(repeat), then_block: body, else_block: exit, span,
    });
    f.block_mut(exit).push(Statement::Assign {
        place: Place::local(late), rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(1))), span,
    });
    f.block_mut(exit).set_term(Terminator::Return {
        value: Operand::Copy(Place::local(chain[0]).deref()), span,
    });
    let (errors, _) = analyze_function(&Module::new("chain"), &f);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].code, "E_ALIAS_CONFLICT");
}

#[test]
fn array_rebuilds_consume_an_index_and_reborrows_follow_the_selected_owner() {
    use crate::ir::AggregateKind;
    let span = Span::synthetic();
    let shared = |inner| Type::Ref { mutable: false, inner: Box::new(inner) };
    let mut f = Function::new("array", Type::U32, span);
    let owners = ["x", "y"].map(|name| f.add_param(name, Type::U32, true, span));
    let dynamic = f.add_param("i", Type::U32, false, span);
    let repeat = f.add_param("repeat", Type::Bool, false, span);
    let zero = f.add_local("zero", Type::U32, false, span);
    let one = f.add_local("one", Type::U32, false, span);
    let array = f.add_local("array", Type::Array(Box::new(shared(Type::U32)), 2), true, span);
    let selected = f.add_local("selected", shared(shared(Type::U32)), false, span);
    let entry = f.add_block();
    let body = f.add_block();
    let exit = f.add_block();
    for (local, n) in [(zero, 0), (one, 1)] {
        f.block_mut(entry).push(Statement::Assign {
            place: Place::local(local), rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(n))), span,
        });
    }
    let refs = owners.map(|owner| {
        let local = f.add_local(format!("r{}", owner.index()), shared(Type::U32), false, span);
        f.block_mut(entry).push(Statement::Assign {
            place: Place::local(local), rvalue: Rvalue::Borrow { mutable: false, place: Place::local(owner) }, span,
        });
        Operand::copy_local(local)
    });
    let rebuild = |operands| Statement::Assign {
        place: Place::local(array),
        rvalue: Rvalue::Aggregate { kind: AggregateKind::Array(shared(Type::U32)), operands },
        span,
    };
    let element = |index| Place::local(array).index(index);
    f.block_mut(entry).push(rebuild(refs.to_vec()));
    f.block_mut(entry).set_term(Terminator::Goto(body));
    f.block_mut(body).push(rebuild(vec![Operand::Copy(element(zero)), Operand::Copy(element(one))]));
    f.block_mut(body).set_term(Terminator::Branch {
        cond: Operand::copy_local(repeat), then_block: body, else_block: exit, span,
    });

    // Check a finite transfer first so an ever-growing path fails before the fixpoint pass.
    let module = Module::new("array");
    let (rpo, cycles) = control_flow::order_and_cycles(&f);
    let live = compute_liveness(&f, &rpo, &cycles);
    let mut state = FlowState::entry_for(&f, &live.indices, &live.single_def);
    for block in [entry, body, body] {
        transfer_block(&module, &f, block.index(), &mut state, &live, &mut Vec::new(), None);
        let loans = state.borrows_for(array);
        assert_eq!(loans.len(), 2);
        assert!(loans.iter().all(|loan| loan.borrower_path.len() == 1));
    }

    let verify = |mut f: Function, index, owner| {
        f.block_mut(exit).push(Statement::Assign {
            place: Place::local(selected), rvalue: Rvalue::Borrow { mutable: false, place: element(index) }, span,
        });
        f.block_mut(exit).push(Statement::Assign {
            place: Place::local(owner), rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(9))), span,
        });
        f.block_mut(exit).set_term(Terminator::Return {
            value: Operand::Copy(Place::local(selected).deref().deref()), span,
        });
        let mut m = Module::new("array");
        m.add_function(f);
        crate::verify_all(&mut m)
    };
    let rejects = |f, index, owner| {
        let errors = verify(f, index, owner).expect_err("the selected owner is still borrowed");
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert_eq!(errors[0].code, "E_ALIAS_CONFLICT");
    };
    verify(f.clone(), zero, owners[1]).expect("distinct constant element");
    rejects(f.clone(), zero, owners[0]);
    for owner in owners {
        rejects(f.clone(), dynamic, owner);
    }
    f.block_mut(exit).push(Statement::Swap { a: element(zero), b: element(one), span });
    verify(f.clone(), zero, owners[0]).expect("old owner moved to the other element");
    rejects(f.clone(), zero, owners[1]);
    rejects(f, one, owners[0]);
}

#[test]
fn reborrow_of_a_swapped_slice_field_keeps_its_backing_array_live() {
    let span = Span::synthetic();
    let slice = Type::Slice { mutable: false, elem: Box::new(Type::U32) };
    let mut f = Function::new("swap_views", Type::U32, span);
    let owners = ["x", "y"].map(|name| {
        f.add_param(name, Type::Array(Box::new(Type::U32), 2), true, span)
    });
    let index = f.add_param("index", Type::U32, false, span);
    let pair = f.add_local("pair", Type::Tuple(vec![slice.clone(), slice.clone()]), true, span);
    let item = f.add_local("item", Type::Ref { mutable: false, inner: Box::new(Type::U32) }, false, span);
    let entry = f.add_block();
    let views = owners.map(|owner| {
        let local = f.add_local(format!("v{}", owner.index()), slice.clone(), false, span);
        f.block_mut(entry).push(Statement::Assign {
            place: Place::local(local),
            rvalue: Rvalue::Subslice {
                place: Place::local(owner),
                start: Operand::Const(ConstValue::U64(0)),
                end: Operand::Const(ConstValue::U64(2)),
                mutable: false,
            },
            span,
        });
        Operand::copy_local(local)
    });
    f.block_mut(entry).push(Statement::Assign {
        place: Place::local(pair),
        rvalue: Rvalue::Aggregate { kind: crate::ir::AggregateKind::Tuple, operands: views.to_vec() },
        span,
    });
    let field = |i| Place::local(pair).field(i);
    f.block_mut(entry).push(Statement::Swap { a: field(0), b: field(1), span });
    f.block_mut(entry).push(Statement::Assign {
        place: Place::local(item),
        rvalue: Rvalue::Borrow { place: field(0).index(index), mutable: false },
        span,
    });
    f.block_mut(entry).set_term(Terminator::Return {
        value: Operand::Copy(Place::local(item).deref()), span,
    });
    let verify = |mut f: Function, owner| {
        f.block_mut(entry).push(Statement::Assign {
            place: Place::local(owner).index(index),
            rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(7))),
            span,
        });
        let mut module = Module::new("swap");
        module.add_function(f);
        crate::verify_all(&mut module)
    };
    verify(f.clone(), owners[0]).expect("the old owner is now under the unused field");
    let errors = verify(f, owners[1]).expect_err("the reborrow retains the new owner");
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].code, "E_ALIAS_CONFLICT");
}

#[test]
fn sparse_live_words_survive_overlapping_unions_and_removals() {
    let mut a = LocalBitSet::with_len(8193);
    let mut b = a.clone();
    for bit in [0, 63, 64, 4095, 4096, 8192] {
        assert!(a.insert(bit));
        assert!(!a.insert(bit));
    }
    b.insert(3);
    b.insert(64);
    b.insert(8192);
    a.remove(0);
    a.remove(4096);
    assert!(b.union_from(&a));
    assert!(!b.union_from(&a));
    for bit in 0..8193 {
        assert_eq!(b.contains(bit), matches!(bit, 3 | 63 | 64 | 4095 | 8192));
    }
    b.clear();
    assert!(!b.union_from(&LocalBitSet::with_len(8193)));
    assert!(b.union_from(&a));
    assert!(a == b);
}
