//! Cross-check the allocation bound independently of reported peak usage.
use slime_mir::autodiff::{
    budget::plan_multi_loop_budget, differentiate_function, AutodiffOptions, DiffMode, MemoryBudget,
};
use slime_mir::ir::{BinOp, Function, Module, Operand, Place, Rvalue, Statement, Terminator};
use slime_mir::span::Span;
use slime_mir::types::Type;

#[test]
fn all_loop_entry_snapshots_and_two_scalar_frames_fit_actual_bytes() {
    let span = Span::synthetic();
    let loops = [(8, 16, 24), (104, 48, 8), (20, 60, 0), (16, 16, 32)];
    let min: usize = loops.iter().map(|&(f, s, e)| 3 * f + s + e).sum();
    for bytes in [min - 1, min, min + 1, min + 31, 4096, 65536, usize::MAX] {
        let planned = plan_multi_loop_budget(MemoryBudget::Bytes(bytes), &loops, "uneven", span);
        if bytes < min {
            assert_eq!(
                planned.expect_err("one byte short").code,
                "E_AD_BUDGET_EXCEEDED"
            );
            continue;
        }
        let plans = planned.expect("sufficient capacity");
        assert_eq!(plans.len(), loops.len());
        let mut actual = 0;
        for (&(frame, state, entry), plan) in loops.iter().zip(&plans) {
            let allocated = entry + (2 + plan.window_iters) * frame + plan.checkpoint_slots * state;
            assert_eq!(plan.peak_bytes, allocated);
            assert!(matches!(plan.budget, MemoryBudget::Bytes(limit) if allocated <= limit));
            actual += allocated;
        }
        assert!(actual <= bytes);
    }
    let invalid = [(4, 4, 0), (usize::MAX / 3, 4, 0)];
    let overflow =
        plan_multi_loop_budget(MemoryBudget::Bytes(usize::MAX), &invalid, "overflow", span);
    assert_eq!(overflow.expect_err("overflow").code, "E_AD_BUDGET_EXCEEDED");
}

#[test]
fn destructive_squares_charge_retained_doubles_before_accepting_a_budget() {
    let span = Span::synthetic();
    let mut f = Function::new("power", Type::F64, span);
    let x = f.add_param("x", Type::F64, true, span);
    let entry = f.add_block();
    for _ in 0..6 {
        f.block_mut(entry).push(Statement::Assign {
            place: Place::local(x),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::FMul,
                lhs: Operand::copy_local(x),
                rhs: Operand::copy_local(x),
            },
            span,
        });
    }
    f.block_mut(entry).set_term(Terminator::Return {
        value: Operand::copy_local(x),
        span,
    });
    let mut original = Module::new("p");
    let id = original.add_function(f);
    let mut measured = 0;
    for limit in [usize::MAX, 0, 1, 7, 8, 24, 48, 96] {
        let mut module = original.clone();
        let opts = AutodiffOptions {
            mode: DiffMode::ReverseGrad,
            memory_budget: MemoryBudget::Bytes(limit),
            ..Default::default()
        };
        let report = match differentiate_function(&mut module, id, &opts) {
            Err(e) => {
                assert!(
                    limit < measured && e.code == "E_AD_BUDGET_EXCEEDED",
                    "{e:?}"
                );
                continue;
            }
            Ok(report) => report,
        };
        let gradient = &module.functions[report.func_id.index()];
        let actual = gradient
            .locals
            .iter()
            .filter(|local| local.name.starts_with("__ad_sv_"))
            .map(|local| {
                assert_eq!(local.ty, Type::F64);
                std::mem::size_of::<f64>()
            })
            .sum::<usize>();
        if limit == usize::MAX {
            measured = actual;
            assert!(measured > 0, "the control must retain at least one double");
        }
        assert!(
            actual <= limit,
            "saved doubles require {actual}, allowed {limit}"
        );
        assert!(
            report.stats.estimated_tape_bytes >= actual
                && report.stats.estimated_tape_bytes <= limit
        );
    }
}
