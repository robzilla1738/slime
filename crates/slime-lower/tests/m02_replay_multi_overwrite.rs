//! Repeatedly replay a source that becomes invalid only after loop exit.
use slime_lower::{compile_to_mir, verify_mir};
use slime_mir::autodiff::{differentiate_module_fn, AutodiffOptions, MemoryBudget};
use slime_vm::{Value, Vm};

const SOURCE: &str = r#"
pub fn adjacent(x: f64, n: i32) -> f64 {
    let mut gain = x * x + 0.25f64
    let mut y = x
    let mut i = 0i32
    while i < n {
        y = y * gain + 0.125f64
        i += 1i32
    }
    i = 0i32
    while i < n {
        y = y * gain + 0.125f64
        i += 1i32
    }
    gain = x + 1.0f64
    y + gain
}

pub fn nested(x: f64, n: i32) -> f64 {
    let mut gain = x * x + 0.25f64
    let mut y = x
    let mut i = 0i32
    while i < 2i32 {
        let mut j = 0i32
        while j < n {
            y = y * gain + 0.125f64
            j += 1i32
        }
        i += 1i32
    }
    gain = x + 1.0f64
    y + gain
}
"#;

fn check(name: &str) {
    for budget in [1024, 1536] {
        let mut m = compile_to_mir("replay", SOURCE).expect("lower");
        let opts = AutodiffOptions {
            memory_budget: MemoryBudget::Bytes(budget),
            ..Default::default()
        };
        let report = differentiate_module_fn(&mut m, name, &opts).expect("bounded gradient");
        verify_mir(&mut m).expect("well-formed replay");
        assert_eq!(report.stats.checkpointed_loops, 2);
        assert!(report.stats.tape_is_stack_only);
        assert!((1..=budget).contains(&report.stats.estimated_tape_bytes));
        assert!(report.stats.window_iters < 65);
        eprintln!(
            "{name} budget={budget} peak={} window={} slots={}",
            report.stats.estimated_tape_bytes,
            report.stats.window_iters,
            report.stats.checkpoint_slots
        );
        for n in [0usize, 1, 2, 7, 33, 65] {
            for x in [-0.5_f64, -0.25, 0., 0.25, 0.5] {
                let gain = x * x + 0.25;
                let mut y = x;
                let mut values = Vec::new();
                for _ in 0..2 * n {
                    values.push(y);
                    y = y * gain + 0.125;
                }
                let mut dy = 1.;
                let mut dg = 0.;
                for old in values.into_iter().rev() {
                    dg += dy * old;
                    dy *= gain;
                }
                let mut vm = Vm::new(&m);
                let result = vm
                    .call_by_name(&report.func_name, vec![Value::F64(x), Value::I32(n as i32)])
                    .expect("replay");
                let primal = y + (x + 1.);
                let gradient = (1. + dy) + (dg * x + dg * x);
                assert_eq!(
                    result,
                    Value::Tuple(vec![Value::F64(primal), Value::F64(gradient)]),
                    "{name} x={x} n={n} budget={budget}"
                );
            }
        }
    }
}

#[test]
fn adjacent() {
    check("adjacent");
}

#[test]
fn nested() {
    check("nested");
}
