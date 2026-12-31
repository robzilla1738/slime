//! Distinguish separate snapshot storage from a value already produced by
//! primal arithmetic. These checks use the emitted operations, not names.
use slime_mir::autodiff::{build_reverse_grad, AutodiffOptions, MemoryBudget};
use slime_mir::{
    verify_all, BinOp, ConstValue, Function, Module, Operand, Place, Rvalue, Span, Statement,
    Terminator, Type,
};

#[test]
fn scalar_products_reuse_values_only_when_compacted() {
    let span = Span::synthetic();
    let mut f = Function::new("power", Type::F64, span);
    let x = f.add_param("x", Type::F64, false, span);
    let y = f.add_local("y", Type::F64, true, span);
    let block = f.add_block();
    for (a, b) in [(x, x), (y, y), (y, x)] {
        f.block_mut(block).push(Statement::Assign {
            place: Place::local(y),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::FMul,
                lhs: Operand::copy_local(a),
                rhs: Operand::copy_local(b),
            },
            span,
        });
    }
    f.block_mut(block).set_term(Terminator::Return {
        value: Operand::copy_local(y),
        span,
    });
    let mut m = Module::new("storage");
    let id = m.add_function(f);
    let fixed = build_reverse_grad(
        &mut m,
        id,
        &AutodiffOptions {
            generated_name: Some("fixed".into()),
            memory_budget: MemoryBudget::Bytes(16),
            ..Default::default()
        },
    )
    .expect("two scalar snapshots");
    let compact =
        build_reverse_grad(&mut m, id, &AutodiffOptions::default()).expect("compact derivative");
    verify_all(&mut m).expect("both derivatives verified");
    assert_eq!(fixed.stats.estimated_tape_bytes, 16);
    let fixed_body = &m.functions[fixed.func_id.index()];
    let mut zeroed = vec![false; fixed_body.locals.len()];
    let mut saved = Vec::new();
    for stmt in fixed_body.blocks.iter().flat_map(|bb| &bb.stmts) {
        if let Statement::Assign {
            place,
            rvalue: Rvalue::Use(value),
            ..
        } = stmt
        {
            let idx = place.local.index();
            match value {
                Operand::Const(ConstValue::F64(0.0)) => zeroed[idx] = true,
                Operand::Copy(source) if source.local == y && zeroed[idx] => {
                    saved.push(place.local)
                }
                _ => {}
            }
        }
    }
    saved.sort();
    saved.dedup();
    assert_eq!(saved.len(), 2);

    let body = &m.functions[compact.func_id.index()];
    assert_eq!(body.blocks.len(), 1);
    let mut definitions = vec![false; body.locals.len()];
    for stmt in &body.blocks[0].stmts {
        let Statement::Assign { place, rvalue, .. } = stmt else {
            panic!("unexpected store {stmt:?}")
        };
        let dst = place.local.index();
        assert!(place.is_plain_local() && dst >= body.param_count);
        assert!(!definitions[dst], "overwritten local {dst}");
        definitions[dst] = true;
        assert!(
            matches!(
                rvalue,
                Rvalue::BinaryOp {
                    op: BinOp::FMul | BinOp::FAdd,
                    ..
                } | Rvalue::Aggregate { .. }
            ),
            "separate store {rvalue:?}"
        );
    }
    assert_eq!(compact.stats.stored_values, fixed.stats.stored_values);
    assert_eq!(compact.stats.estimated_tape_bytes, 0);
}
