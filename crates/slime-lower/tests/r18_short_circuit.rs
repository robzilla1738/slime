//! Verify grouping and that short-circuited operands never execute.
use slime_lower::{compile_source_with_edition, lower_to_mir, verify_mir};
use slime_syntax::Edition;
use slime_vm::{Value, Vm};

#[test]
fn mixed_boolean_paths_skip_unreachable_divisions() {
    let source = r#"
pub fn classify(n: i32) -> bool {
    (n == 0 || (n > 0 && 16 / n >= 2)) && (n != 1 || 10 / n > 5)
}
"#;
    let (hir, check) = compile_source_with_edition(source, Edition::V05).expect("check");
    let mut module = lower_to_mir("mixed", &hir, &check).expect("lower");
    verify_mir(&mut module).expect("verify");
    let mut vm = Vm::new(&module);
    for (n, expected) in [(-1, false), (0, true), (1, true), (8, true), (9, false)] {
        let result = vm
            .call_by_name("classify", vec![Value::I32(n)])
            .expect("call");
        assert_eq!(result, Value::Bool(expected), "n={n}");
    }
}
