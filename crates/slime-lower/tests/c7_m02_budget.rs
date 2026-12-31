//! Independently total retained operands and the checkpoint buffers they coexist with.
use slime_lower::{compile_to_mir, verify_mir};
use slime_mir::autodiff::budget::{plan_multi_loop_budget, storage_bytes};
use slime_mir::autodiff::{differentiate_module_fn, AutodiffOptions, MemoryBudget};

#[test]
fn per_loop_budgets_cover_entry_snapshots() {
    let plans = plan_multi_loop_budget(
        MemoryBudget::Bytes(128),
        &[(16, 8, 8); 2],
        "sequential",
        Default::default(),
    )
    .expect("two 64-byte plans fit");
    let mut allocated = 0;
    for plan in plans {
        let MemoryBudget::Bytes(bytes) = plan.budget else {
            panic!("unlimited plan")
        };
        assert!(plan.peak_bytes <= bytes, "{plan:?}");
        allocated += bytes;
    }
    assert!(allocated <= 128);
}

#[test]
fn saved_nonlinear_values_between_loops_are_also_tape() {
    let source = format!(
        r#"
pub fn sequential(x: f64, n: i32) -> f64 {{
    let mut y = x
    let mut i = 0i32
    while i < n {{
        y = y + x
        i += 1i32
    }}
    {}
    let mut j = 0i32
    while j < n {{
        y = y * x
        j += 1i32
    }}
    y
}}
"#,
        "y = y * y + x\n".repeat(40)
    );
    let mut module = compile_to_mir("sequential", &source).expect("lower");
    verify_mir(&mut module).expect("valid primal");
    let limit = 512;
    let opts = AutodiffOptions {
        memory_budget: MemoryBudget::Bytes(limit),
        ..Default::default()
    };
    let report = match differentiate_module_fn(&mut module, "sequential", &opts) {
        Ok(report) => report,
        Err(err) => {
            assert_eq!(err.code, "E_AD_BUDGET_EXCEEDED");
            return;
        }
    };
    verify_mir(&mut module).expect("valid derivative");
    let locals = &module.functions[report.func_id.index()].locals;
    let bytes = |prefix: &str| {
        locals
            .iter()
            .filter(|local| local.name.starts_with(prefix))
            .map(|local| storage_bytes(&module, &local.ty))
            .sum::<usize>()
    };
    let saved = bytes("__ad_sv_");
    let frames = [
        "__ad_cp_buf_",
        "__ad_win_buf_",
        "__ad_cur_fr_",
        "__ad_exit_fr_",
        "__ad_es_",
    ]
    .into_iter()
    .map(bytes)
    .sum::<usize>();
    let estimated = report.stats.estimated_tape_bytes;
    assert!(
        frames + saved <= estimated && estimated <= limit,
        "frames={frames}, saved={saved}, estimated={estimated}, limit={limit}"
    );
}
