//! Compare straight-line and cyclic ownership transfer through two table calls.
use slime_mir::ownership::call_failure_drops;
use slime_mir::*;
use std::collections::BTreeSet;

#[derive(Clone, Copy, Debug)]
enum Path {
    Straight,
    Reordered,
    BackEdge,
}

fn case(path: Path, invalid: bool) {
    let mut m = Module::new("chain");
    let ty = Type::Table(m.add_table_type("Entries", Type::U32));
    let span = Span::new(2, 5, 9);
    let exit_span = Span::new(2, 35, 47);
    let mut pass = Function::new("pass", ty.clone(), span);
    let arg = pass.add_param("arg", ty.clone(), false, span);
    let bb = pass.add_block();
    pass.block_mut(bb).set_term(Terminator::Return {
        value: Operand::move_local(arg),
        span,
    });
    let pass = m.add_function(pass);
    let mut f = Function::new("wrapper", Type::U32, span);
    let input = f.add_param("input", ty.clone(), false, span);
    let kept = f.add_param("kept", ty.clone(), false, span);
    let repeat = f.add_param("repeat", Type::Bool, false, span);
    let stage = f.add_local("stage", ty.clone(), false, span);
    let output = f.add_local("output", ty, false, span);
    let len = f.add_local("len", Type::U32, false, exit_span);
    let [first, mut second, mut exit] = std::array::from_fn(|_| f.add_block());
    if matches!(path, Path::Reordered) {
        std::mem::swap(&mut second, &mut exit);
    }
    let middle = if matches!(path, Path::BackEdge) {
        let bb = f.add_block();
        f.block_mut(bb).set_term(Terminator::Branch {
            cond: Operand::copy_local(repeat),
            then_block: bb,
            else_block: second,
            span,
        });
        bb
    } else {
        second
    };
    for (bb, source, target, next) in [(first, input, stage, middle), (second, stage, output, exit)]
    {
        f.block_mut(bb).set_term(Terminator::Call {
            callee: Operand::FuncRef(pass),
            args: vec![Operand::move_local(source)],
            dst: Some(Place::local(target)),
            next,
            span,
        });
    }
    f.block_mut(exit).push(Statement::Assign {
        place: Place::local(len),
        rvalue: Rvalue::TableLen {
            table: Place::local(if invalid { stage } else { output }),
        },
        span: exit_span,
    });
    f.block_mut(exit).set_term(Terminator::Trap {
        code: TrapCode::DivideByZero,
        span: exit_span,
    });
    let id = m.add_function(f);
    if invalid {
        let errors = verify_all(&mut m).expect_err("trap still checks reads of a consumed table");
        assert_eq!(
            errors.iter().map(|e| (e.code, e.span)).collect::<Vec<_>>(),
            vec![("E_USE_AFTER_MOVE", exit_span)],
            "{path:?}"
        );
        return;
    }
    let (report, _) = verify_all(&mut m).expect("valid transfers");
    assert_eq!(report.drops_inserted, 2, "{path:?}");
    let f = &m.functions[id.index()];
    let drops = call_failure_drops(&m, f, &BTreeSet::from([first, second]));
    for bb in [first, second] {
        assert_eq!(drops.get(&bb), Some(&vec![kept]), "{path:?}");
    }
    let released: Vec<_> = f.blocks[exit.index()]
        .stmts
        .iter()
        .filter_map(|s| match s {
            Statement::Drop { place, span } => Some((place.local, *span)),
            _ => None,
        })
        .collect();
    assert_eq!(
        released,
        vec![(output, exit_span), (kept, exit_span)],
        "{path:?}"
    );
}

#[test]
fn trap_and_call_failure_cleanup_follow_move_order() {
    for path in [Path::Straight, Path::Reordered, Path::BackEdge] {
        case(path, false);
    }
}

#[test]
fn read_before_trap_is_always_checked() {
    for path in [Path::Straight, Path::Reordered, Path::BackEdge] {
        case(path, true);
    }
}
