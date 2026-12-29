//! Exercise ownership across both the move snapshot and sparse liveness boundaries.
use slime_mir::*;

fn write_before_branch(view_id: usize, read_view: bool) -> Module {
    let span = Span::new(0, 0, 1);
    let mut f = Function::new("choose_read", Type::U32, span);
    let owner = f.add_param("owner", Type::U32, true, span);
    let condition = f.add_param("condition", Type::Bool, false, span);
    for i in f.locals.len()..view_id {
        f.add_local(format!("pad{i}"), Type::U32, false, span);
    }
    let view = f.add_local(
        "view",
        Type::Ref {
            mutable: false,
            inner: Box::new(Type::U32),
        },
        false,
        span,
    );
    assert_eq!(view.index(), view_id);
    let start = f.add_block();
    let branch = f.add_block();
    let taken = f.add_block();
    let other = f.add_block();
    f.block_mut(start).push(Statement::Assign {
        place: Place::local(view),
        rvalue: Rvalue::Borrow {
            mutable: false,
            place: Place::local(owner),
        },
        span,
    });
    f.block_mut(start).push(Statement::Assign {
        place: Place::local(owner),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(7))),
        span,
    });
    f.block_mut(start).set_term(Terminator::Goto(branch));
    f.block_mut(branch).set_term(Terminator::Branch {
        cond: Operand::copy_local(condition),
        then_block: taken,
        else_block: other,
        span,
    });
    f.block_mut(taken).set_term(Terminator::Return {
        value: if read_view {
            Operand::Copy(Place::local(view).deref())
        } else {
            Operand::copy_local(owner)
        },
        span,
    });
    f.block_mut(other).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::U32(0)),
        span,
    });
    let mut module = Module::new("sparse_cfg");
    module.add_function(f);
    module
}

#[test]
fn single_live_successor_preserves_the_loan_across_sparse_boundaries() {
    for view in [63, 64, 511, 512, 4095, 4096, 8192] {
        verify_all(&mut write_before_branch(view, false)).expect("both successors leave view dead");
        let errors = verify_all(&mut write_before_branch(view, true))
            .expect_err("one successor reads the overwritten view");
        assert_eq!(errors.len(), 1, "view {view}: {errors:?}");
        assert_eq!(errors[0].code, "E_ALIAS_CONFLICT", "view {view}");
    }
}
