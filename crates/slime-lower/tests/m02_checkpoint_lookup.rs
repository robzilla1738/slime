//! Checkpoint compaction must retain every state needed by the next reverse window.
use slime_lower::{compile_to_mir, verify_mir};
use slime_mir::autodiff::{differentiate_module_fn, AutodiffOptions, MemoryBudget};
use slime_vm::{Value, Vm};

const SOURCE: &str = r#"
pub fn series(x: f64, n: i32) -> f64 {
    let mut y = x
    let mut i = 0i32
    while i < n {
        y = y * x + 0.125f64
        i += 1i32
    }
    y
}
"#;

// Compare actual generated block counts and VM steps against 12c78fcb.
fn check(slots: usize, old_blocks: usize, old_steps: u64) {
    let base = compile_to_mir("series", SOURCE).expect("lower");
    let (mut m, report) = (64..=2048)
        .step_by(16)
        .find_map(|limit| {
            let mut m = base.clone();
            let opts = AutodiffOptions {
                memory_budget: MemoryBudget::Bytes(limit),
                ..Default::default()
            };
            let report = match differentiate_module_fn(&mut m, "series", &opts) {
                Ok(report) => report,
                Err(e) => {
                    assert_eq!(e.code, "E_AD_BUDGET_EXCEEDED");
                    return None;
                }
            };
            assert_eq!(report.stats.checkpointed_loops, 1);
            assert!(report.stats.estimated_tape_bytes <= limit);
            (report.stats.checkpoint_slots == slots).then_some((m, report))
        })
        .expect("reachable capacity");
    verify_mir(&mut m).expect("bounded MIR");
    let w = report.stats.window_iters;
    let f = &m.functions[report.func_id.index()];
    assert!(w > 0);
    let mut cost = None;
    for n in [
        0,
        1,
        slots - 1,
        slots,
        slots + 1,
        w - 1,
        w,
        w + 1,
        2 * slots + 1,
        4 * slots + 1,
        73,
    ] {
        for x in [-1.0f64, -0.5, 0.0, 0.5, 1.0] {
            let mut y = x;
            let mut history = Vec::new();
            for _ in 0..n {
                history.push(y);
                y = y * x + 0.125;
            }
            let mut seed = 1.0;
            let mut dx = 0.;
            for item in history.into_iter().rev() {
                dx += seed * item;
                seed *= x;
            }
            let mut vm = Vm::new(&m);
            let result = vm
                .call_by_name(&report.func_name, vec![Value::F64(x), Value::I32(n as i32)])
                .expect("replay");
            assert_eq!(
                result,
                Value::Tuple(vec![Value::F64(y), Value::F64(dx + seed)]),
                "slots={slots}, n={n}, x={x}"
            );
            if n == 73 && x == 0.5 {
                cost = Some(vm.steps);
            }
        }
    }
    let steps = cost.expect("measured 73 trips");
    eprintln!(
        "slots={slots} window={w} blocks={} steps={steps}",
        f.blocks.len()
    );
    assert!(steps < old_steps && f.blocks.len() < old_blocks);
}

#[test]
fn pinned_only() {
    check(1, 60, 63763)
}

#[test]
fn odd_capacity() {
    check(3, 66, 8781)
}

#[test]
fn even_capacity() {
    check(4, 66, 7921)
}
