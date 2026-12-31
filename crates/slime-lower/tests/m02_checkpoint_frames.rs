//! A reverse snapshot may group reads only before any saved scalar is overwritten.
use slime_lower::{compile_to_mir, verify_mir};
use slime_mir::autodiff::{differentiate_module_fn, AutodiffOptions, MemoryBudget};
use slime_mir::{Rvalue, Statement};
use slime_vm::{Value, Vm};

const SOURCE: &str = r#"
pub fn stable(x: f64, n: i32) -> f64 {
    let mut y = x
    let mut i = 0i32
    while i < n {
        let product = y * x
        y = product * product + x
        i += 1i32
    }
    y
}

pub fn overwritten(x: f64, n: i32) -> f64 {
    let mut y = x
    let mut i = 0i32
    while i < n {
        y = y * x
        y = y * y + x
        i += 1i32
    }
    y
}
"#;

fn check(name: &str) {
    let mut m = compile_to_mir("frames", SOURCE).expect("lower");
    let options = AutodiffOptions {
        memory_budget: MemoryBudget::Bytes(512),
        ..Default::default()
    };
    let report = differentiate_module_fn(&mut m, name, &options).expect("bounded gradient");
    verify_mir(&mut m).expect("well-formed checkpoint replay");
    assert_eq!(report.stats.checkpointed_loops, 1);
    assert!((1..=512).contains(&report.stats.estimated_tape_bytes));
    for x in [-0.75_f64, -0.5, -0.0, 0.0, 0.25, 0.5] {
        for n in [0, 1, 2, 3, 9, 33, 57] {
            let mut y = x;
            let mut history = Vec::new();
            for _ in 0..n {
                let product = y * x;
                history.push((y, product));
                y = product * product + x;
            }
            let mut dx = 0.;
            let mut dy = 1.;
            for (old, product) in history.into_iter().rev() {
                dx += dy;
                let dp = dy * product + dy * product;
                dx += dp * old;
                dy = dp * x;
            }
            let mut vm = Vm::new(&m);
            let pair = vm
                .call_by_name(&report.func_name, vec![Value::F64(x), Value::I32(n)])
                .expect("evaluate");
            assert_eq!(
                pair,
                Value::Tuple(vec![Value::F64(y), Value::F64(dx + dy)]),
                "{name} {x} {n}"
            );
            if n == 57 && x == 0.5 {
                eprintln!(
                    "{name} {} steps, {} bytes",
                    vm.steps, report.stats.estimated_tape_bytes
                );
            }
        }
    }
    if name == "stable" {
        let f = &m.functions[report.func_id.index()];
        let snapshots=f.blocks.iter().flat_map(|bb| &bb.stmts).filter(|s|matches!(s, Statement::Assign { place, rvalue:Rvalue::Aggregate {..},..} if place.is_plain_local() && f.locals[place.local.index()].name=="__ad_cur_fr")).count();
        assert!(
            snapshots >= 2,
            "expected grouped saves in both initial and replay iterations"
        );
    }
}

#[test]
fn group_stable_frame_reads() {
    check("stable")
}

#[test]
fn save_old_value_before_assignment() {
    check("overwritten")
}
