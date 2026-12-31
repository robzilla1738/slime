//! A post-loop branch must not overwrite a replayed f32 loop invariant.
use slime_lower::{compile_to_mir, verify_mir};
use slime_mir::autodiff::{build_reverse_vjp, AutodiffOptions, MemoryBudget};
use slime_vm::{Value, Vm};

#[test]
fn gain_changes_on_only_one_exit_path() {
    let mut m = compile_to_mir(
        "power",
        r#"
pub fn power(x: f32, n: i32, reset: i32) -> f32 {
    let mut gain = x
    let mut y = 1.0f32
    let mut i = 0i32
    while i < n {
        y = y * gain
        i += 1i32
    }
    if reset > 0i32 {
        gain = 0.25f32
    }
    y + gain
}
"#,
    )
    .expect("power source");
    let id = m.func_by_name("power").expect("source").id;
    let opts = AutodiffOptions {
        memory_budget: MemoryBudget::Bytes(384),
        ..Default::default()
    };
    let vjp = build_reverse_vjp(&mut m, id, &opts).expect("bounded power");
    assert!((1..=384).contains(&vjp.stats.estimated_tape_bytes));
    assert!((1..64).contains(&vjp.stats.checkpoint_slots));
    verify_mir(&mut m).expect("VJP");
    for reset in [0, 1] {
        for n in [0, 1, 3, 23, 65] {
            let x = -0.5_f32;
            let seed = 1.5_f32;
            let result = Vm::new(&m)
                .call_by_name(
                    &vjp.func_name,
                    vec![
                        Value::F32(x),
                        Value::I32(n),
                        Value::I32(reset),
                        Value::F32(seed),
                    ],
                )
                .expect("bounded power");
            let y = x.powi(n) + if reset == 1 { 0.25 } else { x };
            let dx = seed * (n as f32 * x.powi(n - 1) + (1 - reset) as f32);
            assert_eq!(
                result,
                Value::Tuple(vec![Value::F32(y), Value::F32(dx)]),
                "n={n} reset={reset}"
            );
        }
    }
}
