//! Verify checked operations and their source locations through dynamic replay.
use slime_lower::{compile_to_mir, verify_mir};
use slime_mir::{
    autodiff::{differentiate_module_fn, AutodiffOptions, MemoryBudget},
    BlockId, Terminator,
};
use slime_vm::{Value, Vm, VmError};

const SOURCE: &str = r#"
pub fn series(x: f64, n: i32, start: i32) -> f64 {
    let mut first = start
    let mut y = x
    let mut i = 0i32
    while i < n {
        first += 1i32
        if first > 0i32 {
            y = y * x
        } else {
            y = y + x
        }
        i += 1i32
    }
    y
}
"#;

#[test]
fn dynamic_series_preserves_branch_results_and_overflow_site() {
    let mut m = compile_to_mir("jumps", SOURCE).expect("lower");
    let opts = AutodiffOptions {
        memory_budget: MemoryBudget::Bytes(512),
        ..Default::default()
    };
    let report = differentiate_module_fn(&mut m, "series", &opts).expect("reverse");
    verify_mir(&mut m).expect("verified MIR");
    assert_eq!(report.stats.checkpointed_loops, 1);
    assert!((1..=512).contains(&report.stats.estimated_tape_bytes));
    let f = &m.functions[report.func_id.index()];
    assert_eq!(f.entry_block, BlockId(0));
    let mut cost = 0;
    for n in [0, 1, 4, 5, 9, 33, 65] {
        for x in [-0.5f64, 0., 0.5, 1.] {
            let mut y = x;
            let mut dx = 1.;
            for i in 1..=n {
                if i > 4 {
                    dx = dx * x + y;
                    y *= x;
                } else {
                    dx += 1.;
                    y += x;
                }
            }
            let mut vm = Vm::new(&m);
            let got = vm
                .call_by_name(
                    &report.func_name,
                    vec![Value::F64(x), Value::I32(n), Value::I32(-4)],
                )
                .expect("reverse result");
            assert_eq!(got, Value::Tuple(vec![Value::F64(y), Value::F64(dx)]));
            if n == 65 && x == 0.5 {
                cost = vm.steps;
            }
        }
    }
    let trap = |name: &str| {
        let args = vec![Value::F64(0.5), Value::I32(2), Value::I32(i32::MAX - 1)];
        let VmError::Trap { code, span, .. } = Vm::new(&m)
            .call_by_name(name, args)
            .expect_err("overflow on second trip")
        else {
            panic!("expected a checked trap")
        };
        (code, span)
    };
    let primal_trap = trap("series");
    assert_eq!(primal_trap.0, slime_mir::TrapCode::IntegerOverflow);
    assert!(!primal_trap.1.is_synthetic());
    assert_eq!(primal_trap, trap(&report.func_name));
    assert!(cost > 0 && cost < 5634 && f.blocks.len() < 81);
    eprintln!(
        "blocks={} steps={cost} bytes={}",
        f.blocks.len(),
        report.stats.estimated_tape_bytes
    );
    assert!(!f.blocks.iter().any(|b| b.id != f.entry_block
        && b.stmts.is_empty()
        && matches!(b.terminator,Terminator::Goto(dst) if dst!=b.id)));
}
