//! A block ID is not a topological rank. Track projected uses and temporary
//! ownership through both a descending DAG and its cyclic counterpart.
use slime_mir::*;

fn borrow_type(inner: Type) -> Type {
    Type::Ref {
        mutable: false,
        inner: Box::new(inner),
    }
}

fn store(place: Place, value: Rvalue, span: Span) -> Statement {
    Statement::Assign {
        place,
        rvalue: value,
        span,
    }
}

#[test]
fn indexed_borrow_redefinition_and_loop_exit() {
    let span = Span::new(11, 0, 1);
    let write = Span::new(11, 45, 52);
    for cyclic in [false, true] {
        for (first, second, conflict) in [(0, 0, true), (0, 1, false), (1, 0, true), (1, 1, false)]
        {
            let mut module = Module::new("indexed");
            let mut f = Function::new("read", Type::U32, span);
            let array = f.add_param("array", Type::Array(Box::new(Type::U32), 2), true, span);
            let again = f.add_param("again", Type::Bool, false, span);
            let zero = f.add_local("zero", Type::U32, false, span);
            let one = f.add_local("one", Type::U32, false, span);
            let view = f.add_local("view", borrow_type(Type::U32), true, span);
            let element = |i: usize| Place::local(array).index([zero, one][i]);
            let bind = |i| {
                store(
                    Place::local(view),
                    Rvalue::Borrow {
                        mutable: false,
                        place: element(i),
                    },
                    span,
                )
            };
            let [entry, exit, header, update] = std::array::from_fn(|_| f.add_block());
            for (index, value) in [(zero, 0), (one, 1)] {
                f.block_mut(entry).push(store(
                    Place::local(index),
                    Rvalue::Use(Operand::Const(ConstValue::U32(value))),
                    span,
                ));
            }
            f.block_mut(entry).push(bind(first));
            f.block_mut(entry).set_term(Terminator::Goto(update));
            f.block_mut(update).push(bind(second));
            f.block_mut(update).push(store(
                element(0),
                Rvalue::Use(Operand::Const(ConstValue::U32(12))),
                write,
            ));
            f.block_mut(update).set_term(Terminator::Goto(header));
            f.block_mut(header).set_term(if cyclic {
                Terminator::Branch {
                    cond: Operand::copy_local(again),
                    then_block: header,
                    else_block: exit,
                    span,
                }
            } else {
                Terminator::Goto(exit)
            });
            f.block_mut(exit).set_term(Terminator::Return {
                value: Operand::Copy(Place::local(view).deref()),
                span,
            });
            module.add_function(f);
            let result = verify_all(&mut module);
            if conflict {
                let errors = result.expect_err("later dereference keeps the second borrow alive");
                assert_eq!(
                    errors.iter().map(|d| (d.code, d.span)).collect::<Vec<_>>(),
                    vec![("E_ALIAS_CONFLICT", write)],
                    "{errors:?}"
                );
            } else {
                result.expect("the earlier borrow has been killed");
            }
        }
    }
}

#[test]
fn moved_temporary_drops_at_its_last_dependent() {
    let span = Span::new(4, 0, 2);
    let dead = Span::new(4, 31, 37);
    let end = Span::new(4, 41, 50);
    for live in [false, true] {
        for descending in [false, true] {
            let mut m = Module::new("lifetime");
            let table = Type::Table(m.add_table_type("Rows", Type::U32));
            let mut f = Function::new("consume", Type::U32, span);
            let arg = f.add_param("input", table.clone(), false, span);
            let temp = f.add_local("tmp", table.clone(), true, span);
            f.locals[temp.index()].is_temporary = true;
            let r = f.add_local("r", borrow_type(table.clone()), false, span);
            let alias = f.add_local("alias", borrow_type(table), false, span);
            let len = f.add_local("len", Type::U32, false, span);
            let [entry, mut release, mut exit] = std::array::from_fn(|_| f.add_block());
            if descending {
                std::mem::swap(&mut release, &mut exit);
            }
            let start = f.block_mut(entry);
            start.push(Statement::StorageLive { local: temp, span });
            start.push(store(
                Place::local(temp),
                Rvalue::Use(Operand::move_local(arg)),
                span,
            ));
            start.push(store(
                Place::local(r),
                Rvalue::Borrow {
                    mutable: false,
                    place: Place::local(temp),
                },
                span,
            ));
            start.push(store(
                Place::local(alias),
                Rvalue::Use(Operand::copy_local(r)),
                span,
            ));
            start.set_term(Terminator::Goto(release));
            f.block_mut(release).push(Statement::StorageDead {
                local: temp,
                span: dead,
            });
            f.block_mut(release).set_term(Terminator::Goto(exit));
            let value = if live {
                Rvalue::TableLen {
                    table: Place::local(alias).deref(),
                }
            } else {
                Rvalue::Use(Operand::Const(ConstValue::U32(1)))
            };
            f.block_mut(exit).push(store(Place::local(len), value, end));
            f.block_mut(exit).set_term(Terminator::Return {
                value: Operand::copy_local(len),
                span: end,
            });
            let id = m.add_function(f);
            let (report, _) = verify_all(&mut m).expect("read through copied view");
            assert_eq!(report.drops_inserted, 1);
            let drops: Vec<_> = m.functions[id.index()]
                .blocks
                .iter()
                .flat_map(|b| {
                    b.stmts.iter().filter_map(move |s| match s {
                        Statement::Drop { place, .. } => Some((b.id, place.local)),
                        _ => None,
                    })
                })
                .collect();
            assert_eq!(drops, vec![(if live { exit } else { release }, temp)]);
        }
    }
}

#[test]
fn only_a_back_edge_keeps_the_header_read_live() {
    let span = Span::new(8, 0, 6);
    let write = Span::new(8, 20, 24);
    for repeat in [false, true] {
        let mut m = Module::new("loop");
        let mut f = Function::new("update", Type::U32, span);
        let owner = f.add_param("owner", Type::U32, true, span);
        let condition = f.add_param("condition", Type::Bool, false, span);
        let view = f.add_local("view", borrow_type(Type::U32), false, span);
        let last = f.add_local("last", Type::U32, true, span);
        let [entry, exit, update, read] = std::array::from_fn(|_| f.add_block());
        f.block_mut(entry).push(store(
            Place::local(view),
            Rvalue::Borrow {
                mutable: false,
                place: Place::local(owner),
            },
            span,
        ));
        f.block_mut(entry).set_term(Terminator::Goto(read));
        f.block_mut(read).push(store(
            Place::local(last),
            Rvalue::Use(Operand::Copy(Place::local(view).deref())),
            span,
        ));
        f.block_mut(read).set_term(Terminator::Branch {
            cond: Operand::copy_local(condition),
            then_block: update,
            else_block: exit,
            span,
        });
        f.block_mut(update).push(store(
            Place::local(owner),
            Rvalue::Use(Operand::Const(ConstValue::U32(0))),
            write,
        ));
        f.block_mut(update)
            .set_term(Terminator::Goto(if repeat { read } else { exit }));
        f.block_mut(exit).set_term(Terminator::Return {
            value: Operand::copy_local(last),
            span,
        });
        m.add_function(f);
        let result = verify_all(&mut m);
        if repeat {
            let errors = result.expect_err("the next trip reads the view again");
            assert_eq!(
                errors.iter().map(|d| (d.code, d.span)).collect::<Vec<_>>(),
                vec![("E_ALIAS_CONFLICT", write)]
            );
        } else {
            result.expect("only the scalar copy is live");
        }
    }
}
