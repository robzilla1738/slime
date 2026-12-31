//! A variable-trip inner loop followed by a disjoint loop must replay its own state.
use slime_lower::{compile_to_mir, verify_mir};
use slime_mir::autodiff::{differentiate_module_fn, AutodiffOptions, MemoryBudget};
use slime_vm::{Value, Vm};

#[test]
fn triangular_and_sequential_loops_have_the_exact_cubic_derivative() {
    let source = r#"
pub fn triangular(x: f64, n: i32) -> f64 {
    let mut y = 0.0f64
    let mut i = 0i32
    while i < n {
        let mut j = 0i32
        while j < i {
            if j < 2 {
                y = y + x * x
            } else {
                y = y - x * x * 0.5f64
            }
            j += 1i32
        }
        i += 1i32
    }
    let mut z = 0.0f64
    let mut k = 0i32
    while k < n {
        z = z + x * y
        k += 1i32
    }
    z
}
"#;
    let mut primal = compile_to_mir("triangular", source).expect("lower");
    verify_mir(&mut primal).expect("verify primal");
    for limit in [1024, 4096] {
        let mut module = primal.clone();
        let opts = AutodiffOptions {
            memory_budget: MemoryBudget::Bytes(limit),
            ..Default::default()
        };
        let report = differentiate_module_fn(&mut module, "triangular", &opts).expect("gradient");
        assert_eq!(report.stats.checkpointed_loops, 3);
        assert!(report.stats.tape_is_stack_only && report.stats.estimated_tape_bytes <= limit);
        verify_mir(&mut module).expect("verify derivative");
        let mut vm = Vm::new(&module);
        for n in [0_i32, 1, 2, 5, 12, 29] {
            let positive = (n - 1).max(0) + (n - 2).max(0);
            let remaining = n * (n - 1) / 2 - positive;
            let weight = f64::from(n) * (f64::from(positive) - 0.5 * f64::from(remaining));
            for x in [-0.25_f64, 0.5] {
                let value = vm
                    .call_by_name(&report.func_name, vec![Value::F64(x), Value::I32(n)])
                    .expect("evaluate");
                let Value::Tuple(values) = value else {
                    panic!("expected pair")
                };
                let [Value::F64(y), Value::F64(dy)] = values.as_slice() else {
                    panic!("expected f64 pair")
                };
                assert_eq!(*y, weight * x * x * x, "n={n}, limit={limit}");
                assert_eq!(*dy, 3.0 * weight * x * x, "n={n}, limit={limit}");
            }
        }
    }
}
