//! Compare a full scalar window and rolling fallback against the unbounded VJP.
use slime_lower::{compile_to_mir, verify_mir};
use slime_mir::autodiff::{build_reverse_vjp, AutodiffOptions, MemoryBudget};
use slime_mir::{AggregateKind, Rvalue, Statement};
use slime_vm::{Value, Vm};

#[test]
fn saved_f32_row_uses_the_value_before_a_later_write() {
    for (count, update, packed) in [(10, "", true), (10, "y += 0.25f32", false), (37, "", false)] {
        let src = format!(
            r#"
pub fn replay(x: f32) -> f32 {{
    let mut y = x
    let mut z = x + 0.75f32
    let mut i = 0u32
    while i < {count}u32 {{
        let square = y*y
        {update}
        let a = (square+z*z).sqrt()
        let b = 0.625f32 * a
        z = b*z
        y = b*y
        i += 1u32
    }}
    y-z
}}
"#
        );
        let limit = if update.is_empty() { 176 } else { 224 };
        let mut m = compile_to_mir("replay", &src).expect("lower");
        let id = m.func_by_name("replay").expect("primal").id;
        let base = build_reverse_vjp(&mut m, id, &AutodiffOptions::default()).expect("baseline");
        let trial = build_reverse_vjp(
            &mut m,
            id,
            &AutodiffOptions {
                generated_name: Some("bounded".into()),
                memory_budget: MemoryBudget::Bytes(limit),
                ..Default::default()
            },
        )
        .expect("bounded");
        assert!(trial.stats.tape_is_stack_only && trial.stats.estimated_tape_bytes <= limit);
        assert_eq!(trial.stats.window_iters == count, count == 10);
        let bounded = m.func_by_name(&trial.func_name).expect("bounded body");
        let indexed = bounded.blocks.iter().flat_map(|b| &b.stmts).any(|stmt| {
            let Statement::Assign {
                place,
                rvalue:
                    Rvalue::Aggregate {
                        kind: AggregateKind::Struct(_),
                        ..
                    },
                ..
            } = stmt
            else {
                return false;
            };
            !place.is_plain_local() && bounded.locals[place.local.index()].name == "__ad_win_buf"
        });
        assert_eq!(indexed, packed, "trips={count} update={update}");
        verify_mir(&mut m).expect("check both");
        for x in [
            -0.0f32,
            0.0,
            1.75,
            f32::from_bits(1),
            -1.5,
            f32::INFINITY,
            f32::from_bits(0xff80_0035),
        ] {
            for seed in [-1.75f32, 0.0, 0.5, -0.0, f32::INFINITY] {
                let run = |name: &str| {
                    let result = Vm::new(&m)
                        .call_by_name(name, vec![Value::F32(x), Value::F32(seed)])
                        .expect("execute");
                    let Value::Tuple(pair) = result else {
                        panic!("VJP pair")
                    };
                    let [Value::F32(y), Value::F32(dx)] = pair.as_slice() else {
                        panic!("two scalars")
                    };
                    (y.to_bits(), dx.to_bits())
                };
                assert_eq!(
                    run(&trial.func_name),
                    run(&base.func_name),
                    "trips={count} x={x} seed={seed}"
                );
            }
        }
    }
}
