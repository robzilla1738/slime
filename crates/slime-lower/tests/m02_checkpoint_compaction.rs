//! Checkpoint insertion handles runtime trip counts in a single loop
//! and nested loops, including repeated compactions of a reset child.
use slime_lower::{compile_to_mir, verify_mir};
use slime_mir::autodiff::{differentiate_module_fn, AutodiffOptions, MemoryBudget};
use slime_vm::{Value, Vm};

const SOURCE: &str = r#"
pub fn series(x: f64, n: i32) -> f64 {
    let mut y = x
    let mut i = 0i32
    while i < n {
        y = y * x + 0.125f64
        i += 1i32
    }
    y
}

pub fn nested(x: f64, n: i32) -> f64 {
    let mut y = x
    let mut i = 0i32
    while i < 3i32 {
        let mut j = 0i32
        while j < n {
            y = y * x + 0.125f64
            j += 1i32
        }
        i += 1i32
    }
    y
}
"#;

fn check(
    name: &str,
    repeats: usize,
    limit: usize,
    slots: &[u32],
    old_steps: u64,
    old_blocks: usize,
) {
    let mut m = compile_to_mir("compaction", SOURCE).expect("lower");
    let opts = AutodiffOptions {
        memory_budget: MemoryBudget::Bytes(limit),
        ..Default::default()
    };
    let report = differentiate_module_fn(&mut m, name, &opts).expect("bounded gradient");
    verify_mir(&mut m).expect("bounded MIR");
    assert!(report.stats.tape_is_stack_only);
    assert!(report.stats.estimated_tape_bytes <= limit);
    let generated = &m.functions[report.func_id.index()];
    let capacities: Vec<_> = generated
        .locals
        .iter()
        .filter_map(|l| {
            if let slime_mir::types::Type::Array(_, slots) = l.ty {
                if l.name.starts_with("__ad_cp_buf") {
                    return Some(slots);
                }
            }
            None
        })
        .collect();
    assert_eq!(capacities, slots);
    assert_eq!(report.stats.checkpointed_loops, slots.len());
    let mut cost = None;
    for n in [0usize, 1, 2, 3, 4, 7, 8, 9, 15, 16, 17, 33] {
        for x in [-1.0f64, -0.5, 0.0, 1.0] {
            let mut y = x;
            let mut values = Vec::new();
            for _ in 0..n * repeats {
                values.push(y);
                y = y * x + 0.125;
            }
            let mut dx = 0.;
            let mut seed = 1.;
            for old in values.into_iter().rev() {
                dx += seed * old;
                seed *= x;
            }
            dx += seed;
            let mut vm = Vm::new(&m);
            let pair = vm
                .call_by_name(&report.func_name, vec![Value::F64(x), Value::I32(n as i32)])
                .expect("bounded reverse");
            assert_eq!(
                pair,
                Value::Tuple(vec![Value::F64(y), Value::F64(dx)]),
                "{name}, n={n}, x={x}, limit={limit}"
            );
            if n == 33 && x == 1.0 {
                cost = Some(vm.steps);
            }
        }
    }
    let steps = cost.expect("measured 33 trips");
    let blocks = generated.blocks.len();
    eprintln!("{name} budget={limit} capacities={capacities:?} steps={steps} blocks={blocks}");
    assert!(steps < old_steps && blocks < old_blocks);
}

// Whole calls and generated block counts against 81a5976d.
#[test]
fn pinned() {
    check("series", 1, 96, &[1], 7533, 54);
}

#[test]
fn odd_capacity() {
    check("series", 1, 256, &[3], 2466, 60);
}

#[test]
fn even_capacity() {
    check("series", 1, 320, &[4], 2390, 60);
}

#[test]
fn reset_nested_child() {
    check("nested", 3, 832, &[3, 2], 15525, 193);
}
