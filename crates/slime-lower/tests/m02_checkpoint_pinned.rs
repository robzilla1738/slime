//! Compare a proven constant bound with the same dynamic counter and
//! with unsupported strides. A 256-byte limit leaves room for one initial
//! state, two scalar frames and a 12-frame replay window.
use slime_lower::{compile_to_mir, verify_mir};
use slime_mir::autodiff::{differentiate_module_fn, AutodiffOptions, MemoryBudget};
use slime_mir::TrapCode;
use slime_vm::{Value, Vm, VmError};

fn check(start: i32, limit: Option<i32>, step: i32, runtime: i32) -> (usize, usize, u64) {
    let end = limit.map_or_else(|| "n".to_string(), |n| format!("{n}i32"));
    let compare = if step > 0 { "<" } else { ">" };
    let update = if step > 0 { "+=" } else { "-=" };
    let delta = step.unsigned_abs();
    let source = format!(
        r#"
pub fn series(x: f64, n: i32) -> f64 {{
    let mut y = x
    let mut i = {start}i32
    while i {compare} {end} {{
        y = y * x + 0.125f64
        i {update} {delta}i32
    }}
    y
}}
"#
    );
    let mut m = compile_to_mir("series", &source).expect("lower");
    let opts = AutodiffOptions {
        memory_budget: MemoryBudget::Bytes(256),
        ..Default::default()
    };
    let report = differentiate_module_fn(&mut m, "series", &opts).expect("bounded replay");
    verify_mir(&mut m).expect("well-formed MIR");
    let stats = &report.stats;
    assert!(stats.tape_is_stack_only);
    assert!(stats.estimated_tape_bytes <= 256);
    let tape_bytes: usize = m.functions[report.func_id.index()]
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
        .map(|l| {
            slime_mir::layout::type_size_align(&m, &l.ty, slime_mir::LayoutRule::Abi)
                .expect("ABI")
                .0 as usize
        })
        .sum();
    assert_eq!(tape_bytes, stats.estimated_tape_bytes);
    let mut cost = 0;
    for x in [-1.0_f64, -0.5, 0., 0.5, 1.] {
        let args = vec![Value::F64(x), Value::I32(runtime)];
        let mut vm = Vm::new(&m);
        let result = vm.call_by_name(&report.func_name, args.clone());
        cost = vm.steps;
        let mut i = start;
        let mut y = x;
        let mut values = Vec::new();
        let actual = limit.unwrap_or(runtime);
        while if step > 0 { i < actual } else { i > actual } {
            values.push(y);
            y = y * x + 0.125;
            let Some(next) = i.checked_add(step) else {
                let trap = |error| match error {
                    VmError::Trap {
                        code: TrapCode::IntegerOverflow,
                        span,
                        ..
                    } => span,
                    other => panic!("{other:?}"),
                };
                assert_eq!(
                    trap(result.expect_err("gradient overflow")),
                    trap(
                        Vm::new(&m)
                            .call_by_name("series", args)
                            .expect_err("primal overflow")
                    )
                );
                return (stats.checkpoint_slots, stats.window_iters, cost);
            };
            i = next;
        }
        let mut seed = 1.;
        let mut dx = 0.;
        for old in values.into_iter().rev() {
            dx += seed * old;
            seed *= x;
        }
        assert_eq!(
            result.expect("valid trip count"),
            Value::Tuple(vec![Value::F64(y), Value::F64(dx + seed)])
        );
    }
    eprintln!("limit={limit:?} start={start} step={step} n={runtime} slots={} window={} bytes={} cost={cost}",stats.checkpoint_slots,stats.window_iters,stats.estimated_tape_bytes);
    (stats.checkpoint_slots, stats.window_iters, cost)
}

#[test]
fn fixed_and_runtime() {
    for n in [0, 1, 2, 12, 13, 23, 24, 25, 73] {
        let fixed = check(0, Some(n), 1, 99);
        let dynamic = check(0, None, 1, n);
        assert_eq!((dynamic.0, dynamic.1), (3, 9));
        if (1..=24).contains(&n) {
            assert_eq!((fixed.0, fixed.1), (1, 12.min(n as usize)));
            assert!(fixed.2 < dynamic.2);
        } else {
            assert_eq!(fixed, dynamic);
        }
    }
}
#[test]
fn unproven_strides() {
    for (start, limit, step) in [(0, 12, 2), (12, 0, -2), (i32::MAX - 1, i32::MAX, 2)] {
        let (slots, window, _) = check(start, Some(limit), step, 6);
        assert_eq!((slots, window), (3, 9));
    }
}
