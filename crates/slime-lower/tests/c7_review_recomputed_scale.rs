//! A saved root must represent the source read by that particular scale.
use slime_lower::{compile_to_mir, verify_mir};
use slime_mir::autodiff::{build_reverse_vjp, AutodiffOptions, MemoryBudget};
use slime_vm::{Value, Vm};

#[test]
fn unsigned_counted_f32_window_tracks_the_copied_product() {
    for (bound, product, update) in [
        (17, "0.375f32 * root", "root = 2.0f32"),
        (17, "root * 0.375f32", "scaled = 2.0f32"),
        (18, "root * 0.375f32", "scaled = scaled + 0.5f32"),
    ] {
        let src = format!(
            r#"
pub fn series(x: f32) -> f32 {{
    let mut y = x
    let mut i = 0u32
    while i < {bound}u32 {{
        let mut root = y.sqrt()
        let mut scaled = {product}
        let old = scaled
        {update}
        y = old.sin() + 1.0f32
        i += 1u32
    }}
    y
}}
"#
        );
        let mut m = compile_to_mir("series", &src).expect("lower");
        let id = m.func_by_name("series").expect("series").id;
        let reference = build_reverse_vjp(&mut m, id, &Default::default()).expect("ordinary");
        let trial = build_reverse_vjp(
            &mut m,
            id,
            &AutodiffOptions {
                generated_name: Some("bounded".into()),
                memory_budget: MemoryBudget::Bytes(128),
                ..Default::default()
            },
        )
        .expect("bounded");
        assert!(trial.stats.tape_is_stack_only && trial.stats.estimated_tape_bytes <= 128);
        assert_eq!(trial.stats.window_iters, bound);
        verify_mir(&mut m).expect("verify both");
        for x in [
            -0.0,
            0.0,
            f32::from_bits(1),
            0.25,
            -1.0,
            f32::INFINITY,
            f32::from_bits(0xff80_0001),
        ] {
            for seed in [0.0f32, -0.0, 0.375, -2.0, f32::INFINITY] {
                let run = |name: &str| {
                    let mut vm = Vm::new(&m);
                    let Value::Tuple(pair) = vm
                        .call_by_name(name, vec![Value::F32(x), Value::F32(seed)])
                        .expect("run")
                    else {
                        panic!("pair")
                    };
                    let [Value::F32(y), Value::F32(dx)] = pair.as_slice() else {
                        panic!("scalars")
                    };
                    (y.to_bits(), dx.to_bits())
                };
                assert_eq!(
                    run(&trial.func_name),
                    run(&reference.func_name),
                    "{product} {update}, x={x}, seed={seed}"
                );
            }
        }
    }
}
