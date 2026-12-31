//! Independent exit-state expectations for ownership propagation.
use slime_mir::{
    check_and_insert_drops, ElemTypeId, Function, Module, Operand, Span, Statement, Terminator,
    TrapCode, Type,
};

#[test]
fn terminal_paths_drop_only_remaining_owners_in_reverse_order() {
    let span = Span::synthetic();
    let table = Type::Table(ElemTypeId(0));
    let mut f = Function::new("choose", table.clone(), span);
    let [first, second, third] =
        ["first", "second", "third"].map(|name| f.add_param(name, table.clone(), false, span));
    let cond = f.add_param("cond", Type::Bool, false, span);
    let fail = f.add_block();
    let entry = f.add_block();
    let pass = f.add_block();
    f.entry_block = entry;
    f.block_mut(entry).set_term(Terminator::Branch {
        cond: Operand::copy_local(cond),
        then_block: pass,
        else_block: fail,
        span,
    });
    f.block_mut(pass).set_term(Terminator::Return {
        value: Operand::move_local(second),
        span,
    });
    f.block_mut(fail).set_term(Terminator::Trap {
        code: TrapCode::OutOfMemory,
        span,
    });
    let mut m = Module::new("cleanup");
    m.add_function(f);
    let report = check_and_insert_drops(&mut m).expect("owned arguments");
    assert_eq!(report.drops_inserted, 5);
    let drops = |b: slime_mir::BlockId| {
        m.functions[0].blocks[b.index()]
            .stmts
            .iter()
            .map(|s| match s {
                Statement::Drop { place, .. } => place.local,
                _ => panic!("unexpected instruction"),
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(drops(pass), [third, first]);
    assert_eq!(drops(fail), [third, second, first]);
}

#[test]
fn last_block_still_rejects_copying_an_owner() {
    let span = Span::synthetic();
    let table = Type::Table(ElemTypeId(0));
    let mut f = Function::new("invalid", table.clone(), span);
    let arg = f.add_param("arg", table, false, span);
    let entry = f.add_block();
    let exit = f.add_block();
    f.entry_block = entry;
    f.block_mut(entry).set_term(Terminator::Goto(exit));
    f.block_mut(exit).set_term(Terminator::Return {
        value: Operand::copy_local(arg),
        span,
    });
    let mut m = Module::new("errors");
    m.add_function(f);
    let errors = check_and_insert_drops(&mut m).expect_err("copy must fail");
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].code, "E_COPY_NON_COPY");
}
