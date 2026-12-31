//! Fixed nested and adjacent loops still own all checkpoint storage.
//! Their integer-only bookkeeping can be computed before execution.
use slime_lower::{compile_to_mir, verify_mir};
use slime_mir::autodiff::{differentiate_module_fn, AutodiffOptions, MemoryBudget};
use slime_vm::{Value, Vm};

const SOURCE: &str = r#"
pub fn nested(x: f64) -> f64 {
    let mut y = x
    let mut i = 0i32
    while i < 3i32 {
        let mut j = 0i32
        while j < 2i32 {
            y = y * x + 0.125f64
            j += 1i32
        }
        i += 1i32
    }
    y
}

pub fn adjacent(x: f64) -> f64 {
    let mut y = x
    let mut i = 0i32
    while i < 4i32 {
        y = y * x
        i += 1i32
    }
    while i < 7i32 {
        y = y * x
        i += 1i32
    }
    y
}
"#;

#[test]
fn nested() {
    check("nested");
}

#[test]
fn adjacent() {
    check("adjacent");
}

fn check(name: &str) {
    let mut m = compile_to_mir("schedule", SOURCE).expect("compile loops");
    let opts = |n| AutodiffOptions {
        memory_budget: MemoryBudget::Bytes(n),
        ..Default::default()
    };
    let mut tiny = m.clone();
    let error =
        differentiate_module_fn(&mut tiny, name, &opts(8)).expect_err("insufficient budget");
    assert_eq!(error.code, "E_AD_BUDGET_EXCEEDED");
    let report = differentiate_module_fn(&mut m, name, &opts(1536)).expect("bounded gradient");
    verify_mir(&mut m).expect("verified checkpointed function");
    assert_eq!(report.stats.checkpointed_loops, 2);
    assert!(report.stats.tape_is_stack_only);
    let generated = &m.functions[report.func_id.index()];
    let storage: usize = generated
        .locals
        .iter()
        .filter(|l| {
            [
                "__ad_cp_buf_",
                "__ad_win_buf_",
                "__ad_cur_fr_",
                "__ad_exit_fr_",
                "__ad_es_",
                "__ad_ret_sv",
                "__ad_sv_",
                "__ad_tb_",
                "__ad_tl_",
                "__ad_pr_",
                "__ad_pred_",
            ]
            .iter()
            .any(|n| l.name.starts_with(n))
        })
        .map(|l| {
            slime_mir::layout::type_size_align(&m, &l.ty, slime_mir::LayoutRule::Abi)
                .expect("ABI")
                .0 as usize
        })
        .sum();
    assert!(storage > 0 && storage <= 1536);
    assert_eq!(storage, report.stats.estimated_tape_bytes);
    for x in [0.5f64, 0.0, -0.0, 1.0, -1.0] {
        let run = |entry: &str| {
            let mut vm = Vm::new(&m);
            let value = vm
                .call_by_name(entry, vec![Value::F64(x)])
                .expect("evaluate");
            (value, vm.steps)
        };
        let (primal, p) = run(name);
        let (pair, r) = run(&report.func_name);
        let Value::Tuple(pair) = pair else {
            panic!("expected pair")
        };
        let [Value::F64(y), Value::F64(dx)] = pair.as_slice() else {
            panic!("expected two scalars")
        };
        let Value::F64(primal) = primal else {
            panic!("primal")
        };
        assert_eq!(y.to_bits(), primal.to_bits());
        let mut expected = x;
        let mut derivative = 1.0;
        let (iters, inc) = if name == "nested" {
            (6, 0.125)
        } else {
            (7, 0.0)
        };
        for _ in 0..iters {
            derivative = derivative * x + expected;
            expected = expected * x + inc;
        }
        assert_eq!(*y, expected);
        assert_eq!(*dx, derivative);
        if x == 0.5 {
            eprintln!("{name} {p}→{r} steps {storage}B");
        }
        assert!(r <= 3 * p, "{name} {p}→{r}");
    }
}
