//! Check both paths through an internal join in runtime-bounded replay.
use slime_lower::{compile_to_mir, verify_mir};
use slime_mir::autodiff::{build_reverse_vjp, AutodiffOptions, MemoryBudget};
use slime_vm::{Value, Vm};
#[test]
fn join_inside_replayed_loop() {
    let mut m = compile_to_mir(
        "piece",
        r#"
pub fn piece(x: f32, n: i32, split: i32) -> f32 {
    let mut y = x
    let mut i = 0i32
    while i < n {
        if i < split {
            y = y * x
        } else {
            y = y + x
        }
        i += 1i32
    }
    y
}
"#,
    )
    .expect("source");
    let id = m.func_by_name("piece").expect("piece").id;
    let opts = AutodiffOptions {
        memory_budget: MemoryBudget::Bytes(512),
        ..Default::default()
    };
    let report = build_reverse_vjp(&mut m, id, &opts).expect("bounded reverse");
    verify_mir(&mut m).expect("verify generated edges");
    let f = &m.functions[report.func_id.index()];
    assert_eq!(report.stats.checkpointed_loops, 1);
    assert!((1..=512).contains(&report.stats.estimated_tape_bytes));
    let mut pending = vec![f.entry_block];
    let mut seen = vec![false; f.blocks.len()];
    while let Some(id) = pending.pop() {
        if !std::mem::replace(&mut seen[id.index()], true) {
            let block = &f.blocks[id.index()];
            assert_eq!(block.id, id);
            pending.extend(block.terminator.successors());
        }
    }
    assert!(seen.into_iter().all(|v| v));
    let x = -0.5_f32;
    let seed = 0.75_f32;
    for n in [0, 1, 7, 33, 67] {
        for split in [-1, 0, 1, n / 2, n, n + 1] {
            let mut y = x;
            let mut dy = 1.0;
            for i in 0..n {
                if i < split {
                    dy = dy * x + y;
                    y *= x;
                } else {
                    dy += 1.0;
                    y += x;
                }
            }
            let got = Vm::new(&m)
                .call_by_name(
                    &report.func_name,
                    vec![
                        Value::F32(x),
                        Value::I32(n),
                        Value::I32(split),
                        Value::F32(seed),
                    ],
                )
                .expect("call");
            assert_eq!(
                got,
                Value::Tuple(vec![Value::F32(y), Value::F32(seed * dy)]),
                "n={n} split={split}"
            );
        }
    }
}
