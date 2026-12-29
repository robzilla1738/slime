//! Ownership may schedule bodies in any order. Its effects follow source order.
use slime_mir::*;

fn batch(invalid: bool) -> Module {
    let mut m = Module::new("batch");
    let element = m.add_table_type("Numbers", Type::U32);
    for i in 0..257 {
        let span = Span::new(7, i * 10, i * 10 + 5);
        let mut f = Function::new(format!("body_{i}"), Type::U32, span);
        let src = f.add_param("source", Type::Table(element), false, span);
        let dst = f.add_local("moved", Type::Table(element), false, span);
        let len = f.add_local("len", Type::U32, false, span);
        let mut b = f.add_block();
        f.block_mut(b).push(Statement::Assign {
            place: Place::local(dst),
            rvalue: Rvalue::Use(Operand::move_local(src)),
            span,
        });
        for _ in 0..1 + i % 11 {
            let next = f.add_block();
            f.block_mut(b).set_term(Terminator::Goto(next));
            b = next;
        }
        f.block_mut(b).push(Statement::Assign {
            place: Place::local(len),
            rvalue: Rvalue::TableLen {
                table: Place::local(if invalid && i % 3 == 0 { src } else { dst }),
            },
            span,
        });
        f.block_mut(b).set_term(Terminator::Return {
            value: Operand::copy_local(len),
            span,
        });
        m.add_function(f);
    }
    m
}

#[test]
fn report_all_invalid_bodies_in_order() {
    let errors =
        verify_all(&mut batch(true)).expect_err("every third function reads a moved table");
    let actual: Vec<_> = errors.iter().map(|d| (d.code, d.span.start)).collect();
    let expected: Vec<_> = (0..257)
        .step_by(3)
        .map(|i| ("E_USE_AFTER_MOVE", i * 10))
        .collect();
    assert_eq!(actual, expected);
}

#[test]
fn retain_exactly_one_drop_even_on_partial_recheck() {
    let mut m = batch(false);
    let mut reused = Vec::new();
    for (i, body) in m.functions.iter_mut().enumerate() {
        if i % 4 == 0 {
            let block = body.blocks.last_mut().expect("return block");
            block.push(Statement::Drop {
                place: Place::local(LocalId(1)),
                span: body.span,
            });
            reused.push(FuncId(i as u32));
        }
    }
    let (report, _) = verify_all_reusing(&mut m, &reused).expect("valid table owners");
    assert_eq!(report.drops_inserted, m.functions.len() - reused.len());
    for body in m.functions {
        let drops: Vec<_> = body
            .blocks
            .iter()
            .flat_map(|b| &b.stmts)
            .filter_map(|s| match s {
                Statement::Drop { place, .. } => Some(place.local),
                _ => None,
            })
            .collect();
        assert_eq!(drops, [LocalId(1)]);
    }
}
