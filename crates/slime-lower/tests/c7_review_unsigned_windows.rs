//! Unsigned bounds must not truncate or enlarge the capped replay window.
use slime_lower::{compile_to_mir, verify_mir};
use slime_mir::autodiff::{build_reverse_vjp, AutodiffOptions, MemoryBudget};
use slime_vm::{Value, Vm};

fn plan(bound: Option<u32>, trips: &[u32]) -> (usize, usize) {
    let cond = bound.map_or_else(|| "n".to_string(), |n| format!("{n}u32"));
    let source = format!(
        r#"
pub fn power(x: f32, n: u32) -> f32 {{
    let mut y = x
    let mut i = 0u32
    while i < {cond} {{
        y = y * x
        i += 1u32
    }}
    y
}}
"#
    );
    let mut m = compile_to_mir("power", &source).expect("source");
    let id = m.func_by_name("power").expect("function").id;
    let opts = AutodiffOptions {
        memory_budget: MemoryBudget::Bytes(8192),
        ..Default::default()
    };
    let report = build_reverse_vjp(&mut m, id, &opts).expect("VJP");
    verify_mir(&mut m).expect("bounded replay");
    assert_eq!(report.stats.checkpointed_loops, 1);
    assert!((1..=8192).contains(&report.stats.estimated_tape_bytes));
    for &n in trips {
        let seed = -0.75_f32;
        let call = Vm::new(&m)
            .call_by_name(
                &report.func_name,
                vec![Value::F32(1.0), Value::U32(n), Value::F32(seed)],
            )
            .expect("replay");
        assert_eq!(
            call,
            Value::Tuple(vec![
                Value::F32(1.0),
                Value::F32(seed * (bound.unwrap_or(n) + 1) as f32)
            ])
        );
    }
    (report.stats.checkpoint_slots, report.stats.window_iters)
}

#[test]
fn cap_and_fallback_are_exact_at_the_unsigned_boundary() {
    let dynamic = plan(None, &[0, 1, 255, 256, 257, 511, 512, 513]);
    assert!(dynamic.0 > 1);
    assert_eq!(dynamic.1, 256);
    for n in [1, 255, 256, 257, 511, 512] {
        assert_eq!(plan(Some(n), &[0]), (1, n.min(256) as usize), "n={n}");
    }
    for n in [0, 513] {
        assert_eq!(plan(Some(n), &[0]), dynamic, "n={n}");
    }
    // Inspect the plan for an enormous count without running billions of trips.
    assert_eq!(plan(Some(u32::MAX), &[]), dynamic);
}
