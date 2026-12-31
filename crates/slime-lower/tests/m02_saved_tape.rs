//! Cross-check the generated tape against its ABI sizes, including values
//! retained across a branch and scalar snapshots kept outside all loops.
use slime_lower::{compile_to_mir, verify_mir};
use slime_mir::autodiff::budget::{plan_loop_budget, storage_bytes};
use slime_mir::autodiff::{differentiate_module_fn, AutodiffOptions, MemoryBudget};
use slime_vm::{Value, Vm};

#[test]
fn acyclic_tape_plans_reject_one_byte_short() {
    let plan = |limit| {
        plan_loop_budget(
            MemoryBudget::Bytes(limit),
            12,
            0,
            false,
            "branch",
            Default::default(),
        )
    };
    assert_eq!(plan(12).expect("exact fit").peak_bytes, 12);
    assert_eq!(
        plan(11).expect_err("one byte short").code,
        "E_AD_BUDGET_EXCEEDED"
    );
}

#[test]
fn all_paths_include_scalar_tape_and_branch_history() {
    for loops in 0..=2 {
        let source = format!(
            r#"
pub fn branch(x: f64, n: i32) -> f64 {{
    let mut y = x
    if n > 0i32 {{
        y = y * y
    }} else {{
        y = y + x
    }}
    {}
    y = y * y
    y
}}
"#,
            (0..loops)
                .map(|i| format!(
                    "let mut i{i} = 0i32\nwhile i{i} < n {{ y = y + x\ni{i} += 1i32 }}\n"
                ))
                .collect::<String>()
        );
        let mut primal = compile_to_mir("branch", &source).expect("lower");
        verify_mir(&mut primal).expect("valid primal");
        let opts = |limit| AutodiffOptions {
            memory_budget: MemoryBudget::Bytes(limit),
            ..Default::default()
        };
        let mut module = primal.clone();
        let report = differentiate_module_fn(&mut module, "branch", &opts(512)).expect("fits");
        verify_mir(&mut module).expect("valid derivative");
        let locals = &module.functions[report.func_id.index()].locals;
        let tape = [
            "__ad_sv_",
            "__ad_tb_",
            "__ad_tl_",
            "__ad_pr_",
            "__ad_pred_",
            "__ad_cp_buf",
            "__ad_win_buf",
            "__ad_cur_fr",
            "__ad_exit_fr",
            "__ad_es_",
            "__ad_ret_sv",
        ];
        let actual: usize = locals
            .iter()
            .filter(|local| tape.iter().any(|prefix| local.name.starts_with(prefix)))
            .map(|local| storage_bytes(&module, &local.ty))
            .sum();
        assert_eq!(report.stats.checkpointed_loops, loops);
        assert_eq!(actual, report.stats.estimated_tape_bytes, "loops={loops}");
        assert!(actual > 0 && actual <= 512);

        let mut vm = Vm::new(&module);
        for n in [-1, 3] {
            let x = 0.5;
            let repeats = f64::from(n.max(0)) * loops as f64;
            let (y, dy) = if n > 0 {
                (x * x + repeats * x, 2.0 * x + repeats)
            } else {
                (2.0 * x, 2.0)
            };
            let result = vm
                .call_by_name(&report.func_name, vec![Value::F64(x), Value::I32(n)])
                .expect("evaluate branch");
            assert_eq!(
                result,
                Value::Tuple(vec![Value::F64(y * y), Value::F64(2.0 * y * dy)])
            );
        }
        let insufficient = if loops == 0 { actual - 1 } else { 1 };
        let err = differentiate_module_fn(&mut primal, "branch", &opts(insufficient))
            .expect_err("cannot store all required tape");
        assert_eq!(err.code, "E_AD_BUDGET_EXCEEDED");
    }
}
