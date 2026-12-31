//! Check a computed f32 entry value and a post-loop write using exact binary powers.
use slime_lower::{compile_to_mir, verify_mir};
use slime_mir::autodiff::{build_reverse_vjp, AutodiffOptions, MemoryBudget};
use slime_mir::{layout::type_size_align, LayoutRule};
use slime_vm::{Value, Vm};

fn check(overwrite: bool) -> usize {
    let update = if overwrite { "gain = 0.25f32" } else { "" };
    let code = format!(
        r#"
pub fn power(x: f32, n: i32) -> f32 {{
    let mut gain = x + x
    let mut y = 1.0f32
    let mut i = 0i32
    while i < n {{
        y = y * gain
        i += 1i32
    }}
    {update}
    y + gain
}}
"#
    );
    let mut m = compile_to_mir("power", &code).expect("source");
    let id = m.func_by_name("power").expect("source").id;
    let opts = AutodiffOptions {
        memory_budget: MemoryBudget::Bytes(384),
        ..Default::default()
    };
    let vjp = build_reverse_vjp(&mut m, id, &opts).expect("bounded pullback");
    verify_mir(&mut m).expect("verified pullback");
    assert!((1..=384).contains(&vjp.stats.estimated_tape_bytes));
    assert!((1..64).contains(&vjp.stats.checkpoint_slots));
    for x in [-0.25_f32, 0.25] {
        for n in [0, 1, 3, 23, 65] {
            let seed = -1.5_f32;
            let got = Vm::new(&m)
                .call_by_name(
                    &vjp.func_name,
                    vec![Value::F32(x), Value::I32(n), Value::F32(seed)],
                )
                .expect("call");
            let gain = x + x;
            let y = gain.powi(n) + if overwrite { 0.25 } else { gain };
            // A zero-trip overwritten gain has no incoming cotangent.
            let mut dg = if overwrite { 0.0 } else { seed };
            let mut dy = seed;
            for i in (0..n).rev() {
                dg += dy * gain.powi(i);
                dy *= gain;
            }
            let dx = dg + dg;
            assert_eq!(
                got,
                Value::Tuple(vec![Value::F32(y), Value::F32(dx)]),
                "n={n} overwrite={overwrite}"
            );
        }
    }
    let frame = m.functions[vjp.func_id.index()]
        .locals
        .iter()
        .find(|local| local.name == "__ad_cur_fr")
        .expect("frame");
    type_size_align(&m, &frame.ty, LayoutRule::Abi)
        .expect("size")
        .0 as usize
}

#[test]
fn smaller_frame_only_for_unmodified_entry_scalar() {
    assert!(check(false) < check(true));
}
