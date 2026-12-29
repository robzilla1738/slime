//! Independent regression for edge-drop pruning on scalar-only functions.
use slime_mir::*;

#[test]
fn conditional_alloc_is_dropped_only_on_the_initialized_edge() {
    let span = Span::new(0, 0, 1);
    let mut module = Module::new("alloc_edge");
    let mut f = Function::new("choose", Type::Unit, span);
    let condition = f.add_param("condition", Type::Bool, false, span);
    let storage = f.add_local(
        "storage",
        Type::Ref {
            mutable: true,
            inner: Box::new(Type::U32),
        },
        false,
        span,
    );
    let start = f.add_block();
    let allocated = f.add_block();
    let joined = f.add_block();
    f.block_mut(start).set_term(Terminator::Branch {
        cond: Operand::copy_local(condition),
        then_block: allocated,
        else_block: joined,
        span,
    });
    f.block_mut(allocated).push(Statement::Assign {
        place: Place::local(storage),
        rvalue: Rvalue::Alloc {
            ty: Type::U32,
            count: Operand::Const(ConstValue::U32(2)),
        },
        span,
    });
    f.block_mut(allocated).set_term(Terminator::Goto(joined));
    f.block_mut(joined).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span,
    });
    assert!(f
        .locals
        .iter()
        .all(|local| !module.type_needs_drop(&local.ty)));
    let id = module.add_function(f);
    let (report, _) = verify_all(&mut module).expect("valid conditional allocation");
    assert_eq!(report.drops_inserted, 1);
    let block = &module.functions[id.index()].blocks[allocated.index()];
    assert!(
        matches!(block.stmts.last(),Some(Statement::Drop {place,..}) if *place==Place::local(storage))
    );
}
