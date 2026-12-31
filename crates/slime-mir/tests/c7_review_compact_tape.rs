//! Tape estimates must reflect the actual generated scalar derivative even when
//! no counted-loop optimization runs.
use slime_mir::autodiff::{
    budget::storage_bytes, build_reverse_grad, AutodiffOptions, MemoryBudget,
};
use slime_mir::{
    verify_all, BinOp, Function, Module, Operand, Place, Rvalue, Span, Statement, Terminator, Type,
};

fn compare(width: Type) {
    let mut source = Module::new("scalar");
    let span = Span::synthetic();
    let mut f = Function::new("square", width.clone(), span);
    let x = f.add_param("x", width, true, span);
    let bb = f.add_block();
    for _ in 0..3 {
        f.block_mut(bb).push(Statement::Assign {
            place: Place::local(x),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::FMul,
                lhs: Operand::copy_local(x),
                rhs: Operand::copy_local(x),
            },
            span,
        });
    }
    f.block_mut(bb).set_term(Terminator::Return {
        value: Operand::copy_local(x),
        span,
    });
    let id = source.add_function(f);
    for memory_budget in [MemoryBudget::Bytes(4096), MemoryBudget::Unlimited] {
        let mut m = source.clone();
        let report = build_reverse_grad(
            &mut m,
            id,
            &AutodiffOptions {
                memory_budget,
                ..Default::default()
            },
        )
        .expect("square derivative");
        verify_all(&mut m).expect("verified derivative");
        let generated = &m.functions[report.func_id.index()];
        let bytes: usize = generated
            .locals
            .iter()
            .filter(|l| l.name.starts_with("__ad_sv_"))
            .map(|l| storage_bytes(&m, &l.ty))
            .sum();
        if memory_budget != MemoryBudget::Unlimited {
            assert!(bytes > 0, "bounded control retains real snapshots");
        }
        assert_eq!(
            report.stats.estimated_tape_bytes, bytes,
            "{memory_budget:?}"
        );
    }
}

#[test]
fn single_precision_tape_after_compaction() {
    compare(Type::F32);
}

#[test]
fn double_precision_tape_after_compaction() {
    compare(Type::F64);
}
