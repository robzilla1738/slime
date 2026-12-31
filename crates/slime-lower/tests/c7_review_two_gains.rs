//! Each loop replays a different value held in the same local.
use slime_lower::{compile_to_mir, verify_mir};
use slime_mir::autodiff::{build_reverse_vjp, AutodiffOptions, MemoryBudget};
use slime_vm::{Value, Vm};

#[test]
fn different_gain_per_loop_replayed_after_last_overwrite() {
    let mut m = compile_to_mir(
        "series",
        r#"
pub fn series(x: f32, a: i32, b: i32) -> f32 {
    let mut gain = x + x
    let mut y = 1.0f32
    let mut i = 0i32
    while i < a {
        y = y * gain
        i += 1i32
    }
    gain = x
    i = 0i32
    while i < b {
        y = y * gain
        i += 1i32
    }
    gain = 0.25f32
    y + gain
}
"#,
    )
    .expect("series");
    let id = m.func_by_name("series").expect("source").id;
    let opts = AutodiffOptions {
        memory_budget: MemoryBudget::Bytes(768),
        ..Default::default()
    };
    let vjp = build_reverse_vjp(&mut m, id, &opts).expect("bounded reverse derivative");
    verify_mir(&mut m).expect("verified pullback");
    assert!((1..=768).contains(&vjp.stats.estimated_tape_bytes));
    assert_eq!(vjp.stats.checkpointed_loops, 2);
    let seed = 0.75_f32;
    for (a, b) in [(0, 0), (0, 3), (2, 0), (2, 4), (37, 13), (10, 41)] {
        let x = -0.5_f32;
        let got = Vm::new(&m)
            .call_by_name(
                &vjp.func_name,
                vec![
                    Value::F32(x),
                    Value::I32(a),
                    Value::I32(b),
                    Value::F32(seed),
                ],
            )
            .expect("pullback");
        let y = (x + x).powi(a) * x.powi(b);
        let dx = if a + b == 0 {
            0.0
        } else {
            seed * (a + b) as f32 * y / x
        };
        assert_eq!(
            got,
            Value::Tuple(vec![Value::F32(y + 0.25), Value::F32(dx)]),
            "a={a}, b={b}"
        );
    }
}
