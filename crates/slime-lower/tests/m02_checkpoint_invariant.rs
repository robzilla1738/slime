//! An entry value stays available during replay only if no write can reach it.
use slime_lower::{compile_to_mir, verify_mir};
use slime_mir::autodiff::{differentiate_module_fn, AutodiffOptions, MemoryBudget};
use slime_mir::layout::type_size_align;
use slime_mir::LayoutRule;
use slime_vm::{Value, Vm};

fn check(overwrite: bool) {
    let tail = if overwrite {
        "gain = x + 1.0f64\n y + gain"
    } else {
        "y"
    };
    let source = format!(
        r#"
pub fn series(x: f64, n: i32) -> f64 {{
    let mut gain = x * x + 0.25f64
    let mut y = x
    let mut i = 0i32
    while i < n {{
        y = y * gain + 0.125f64
        i += 1i32
    }}
    {tail}
}}
"#
    );
    let mut m = compile_to_mir("series", &source).expect("lower");
    let opts = AutodiffOptions {
        memory_budget: MemoryBudget::Bytes(512),
        ..Default::default()
    };
    let report = differentiate_module_fn(&mut m, "series", &opts).expect("bounded gradient");
    verify_mir(&mut m).expect("well-formed MIR");
    assert_eq!(report.stats.checkpointed_loops, 1);
    let generated = &m.functions[report.func_id.index()];
    let bytes = |ty| type_size_align(&m, ty, LayoutRule::Abi).expect("ABI").0 as usize;
    let frame = generated
        .locals
        .iter()
        .find(|l| l.name == "__ad_cur_fr")
        .expect("iteration frame");
    let storage: usize = generated
        .locals
        .iter()
        .filter(|l| {
            [
                "__ad_sv_",
                "__ad_pr_",
                "__ad_cp_buf",
                "__ad_win_buf",
                "__ad_exit_fr",
                "__ad_cur_fr",
                "__ad_ret_sv",
            ]
            .iter()
            .any(|name| l.name.starts_with(name))
        })
        .map(|l| bytes(&l.ty))
        .sum();
    assert_eq!(report.stats.estimated_tape_bytes, storage);
    assert!(storage <= 512);
    for n in [0usize, 1, 2, 7, 11, 33, 73] {
        for x in [-0.5_f64, -0.25, 0., 0.25, 0.5] {
            let gain = x * x + 0.25;
            let mut y = x;
            let mut values = Vec::new();
            for _ in 0..n {
                values.push(y);
                y = y * gain + 0.125;
            }
            let mut dy = 1.;
            let mut dg = 0.;
            for old in values.into_iter().rev() {
                dg += dy * old;
                dy *= gain;
            }
            let (output, extra) = if overwrite {
                (y + (x + 1.), 1.)
            } else {
                (y, 0.)
            };
            let expected = (extra + dy) + (dg * x + dg * x);
            let mut vm = Vm::new(&m);
            let result = vm
                .call_by_name(&report.func_name, vec![Value::F64(x), Value::I32(n as i32)])
                .expect("replay");
            assert_eq!(
                result,
                Value::Tuple(vec![Value::F64(output), Value::F64(expected)]),
                "x={x} n={n}"
            );
            if n == 73 && x == 0.5 {
                eprintln!(
                    "overwrite={overwrite} frame={} window={} peak={storage} steps={}",
                    bytes(&frame.ty),
                    report.stats.window_iters,
                    vm.steps
                );
            }
        }
    }
    if !overwrite {
        // A scalar computed once at entry should consume no repeated frame field.
        assert_eq!(bytes(&frame.ty), 16);
        assert!(report.stats.window_iters > 12);
    } else {
        assert_eq!(bytes(&frame.ty), 24);
        // Three 24-byte frames, 32 bytes of state (including gain), 8 bytes for the return value.
        let bounded = |limit| {
            let mut m = compile_to_mir("series", &source).expect("lower");
            let opts = AutodiffOptions {
                memory_budget: MemoryBudget::Bytes(limit),
                ..Default::default()
            };
            differentiate_module_fn(&mut m, "series", &opts)
        };
        assert_eq!(
            bounded(111).expect_err("short by one byte").code,
            "E_AD_BUDGET_EXCEEDED"
        );
        assert_eq!(
            bounded(112)
                .expect("exact budget")
                .stats
                .estimated_tape_bytes,
            112
        );
    }
}

#[test]
fn entry_only() {
    check(false);
}

#[test]
fn overwritten_after_exit() {
    check(true);
}
