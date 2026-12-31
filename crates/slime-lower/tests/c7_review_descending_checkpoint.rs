//! Checkpoint indices count trips, independent of the source loop's counter.
use slime_lower::{compile_to_mir, verify_mir};
use slime_mir::autodiff::{build_reverse_vjp, AutodiffOptions, MemoryBudget};
use slime_vm::{Value, Vm};

#[test]
fn descending_nonunit_counter_crosses_odd_and_even_compactions() {
    let base = compile_to_mir(
        "descend",
        r#"
pub fn descend(x: f32, start: i32) -> f32 {
    let mut i = start
    let mut y = x
    while i > 2i32 {
        y = y * x - x
        i -= 3i32
    }
    y
}
"#,
    )
    .expect("lower");
    let id = base.func_by_name("descend").expect("source").id;
    let mut wanted = 1;
    for limit in (32..=768).step_by(8) {
        let mut m = base.clone();
        let opts = AutodiffOptions {
            memory_budget: MemoryBudget::Bytes(limit),
            ..Default::default()
        };
        let report = match build_reverse_vjp(&mut m, id, &opts) {
            Ok(vjp) => vjp,
            Err(e) => {
                assert_eq!(e.code, "E_AD_BUDGET_EXCEEDED");
                continue;
            }
        };
        if report.stats.checkpoint_slots != wanted {
            continue;
        }
        assert!((1..=limit).contains(&report.stats.estimated_tape_bytes));
        verify_mir(&mut m).expect("checked VJP");
        let slots = wanted as i32;
        for trip in [
            0,
            1,
            slots - 1,
            slots,
            slots + 1,
            2 * slots,
            2 * slots + 1,
            4 * slots,
            4 * slots + 1,
            8 * slots,
            8 * slots + 1,
            61,
        ] {
            let start = 3 * trip + 2;
            for (x, seed) in [(0.79_f32, 1.5_f32), (-0.93, -0.125)] {
                let mut y = x;
                let mut history = Vec::new();
                for _ in 0..trip {
                    history.push(y);
                    y = y * x - x;
                }
                let mut dx = 0.;
                let mut dy = seed;
                for old in history.into_iter().rev() {
                    dx -= dy;
                    dx += dy * old;
                    dy *= x;
                }
                dx += dy;
                let mut vm = Vm::new(&m);
                let actual = vm
                    .call_by_name(
                        &report.func_name,
                        vec![Value::F32(x), Value::I32(start), Value::F32(seed)],
                    )
                    .expect("VJP");
                assert_eq!(
                    actual,
                    Value::Tuple(vec![Value::F32(y), Value::F32(dx)]),
                    "slots={wanted} start={start}"
                );
            }
        }
        wanted += 1;
        if wanted == 6 {
            break;
        }
    }
    assert_eq!(wanted, 6, "exercise one through five slots");
}
