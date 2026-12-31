//! Completed straight iterations may use all fields directly. Partial
//! exits, skipped loops and conditional bodies must retain their own path.
use slime_lower::{compile_to_mir, verify_mir};
use slime_mir::autodiff::{differentiate_module_fn, AutodiffOptions, MemoryBudget};
use slime_mir::{Operand, Terminator};
use slime_vm::{Value, Vm};

const SOURCE: &str = r#"
pub fn series(x: f64, n: i32) -> f64 {
    if n < 0i32 { return x + x }
    let mut y = x
    let mut i = 0i32
    while i < n {
        y = y * x + 0.25f64
        i += 1i32
    }
    y
}

pub fn conditional(x: f64, n: i32) -> f64 {
    if n < 0i32 { return x + x }
    let mut y = x
    let mut i = 0i32
    while i < n {
        if i < 4i32 { y = y * x + 0.25f64 }
        i += 1i32
    }
    y
}
"#;

fn check(name: &str, conditional: bool) {
    let mut module = compile_to_mir("latch", SOURCE).expect("lower");
    let options = AutodiffOptions {
        memory_budget: MemoryBudget::Bytes(256),
        ..Default::default()
    };
    let report = differentiate_module_fn(&mut module, name, &options).expect("bounded reverse");
    verify_mir(&mut module).expect("valid replay");
    assert_eq!(report.stats.checkpointed_loops, 1);
    assert!((1..=256).contains(&report.stats.estimated_tape_bytes));
    let f = &module.functions[report.func_id.index()];
    for n in [-1, 0, 1, 3, 4, 5, 19, 65] {
        for x in [-0.5_f64, 0., 0.25, 0.5, 1.] {
            let mut y = if n < 0 { x + x } else { x };
            let mut history = Vec::new();
            for _ in 0..if conditional { n.min(4) } else { n } {
                history.push(y);
                y = y * x + 0.25;
            }
            // Accumulate in reverse order, including when a long run rounds.
            let mut seed = 1.;
            let mut dx = if n < 0 { 1. } else { 0. };
            for old in history.into_iter().rev() {
                dx += seed * old;
                seed *= x;
            }
            dx += seed;
            let mut vm = Vm::new(&module);
            let got = vm
                .call_by_name(&report.func_name, vec![Value::F64(x), Value::I32(n)])
                .expect("reverse");
            assert_eq!(
                got,
                Value::Tuple(vec![Value::F64(y), Value::F64(dx)]),
                "{name}({x},{n})"
            );
            if n == 65 && x == 0.5 {
                eprintln!(
                    "{name} {} steps, {} blocks, {} bytes",
                    vm.steps,
                    f.blocks.len(),
                    report.stats.estimated_tape_bytes
                );
            }
        }
    }
    let reads_flag = f.blocks.iter().any(|block| {
        matches!(&block.terminator,
        Terminator::Branch{cond:Operand::Copy(p),..} if f.locals[p.local.index()].name=="__ad_lf")
    });
    assert_eq!(reads_flag, conditional);
}

#[test]
fn complete_frames_have_no_conditional_reads() {
    check("series", false)
}
#[test]
fn conditional_replay_keeps_each_marker() {
    check("conditional", true)
}
