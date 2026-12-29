//! Independent R18 controls. Use the ordinary debug test stack.
use slime_lower::{compile_to_mir, verify_mir};
use slime_vm::{Value, Vm};

fn run_case(source: &str, expected: i32) {
    let mut module = compile_to_mir("conditions", source).expect("compile");
    verify_mir(&mut module).expect("verify");
    let mut vm = Vm::new(&module);
    let value = vm.call_by_name("probe", vec![]).expect("run");
    assert_eq!(value, Value::I32(expected));
}

#[test]
fn editor_highlight_and_late_keywords() {
    let editor = include_str!("../../../apps/slime_editor/highlight.slime");
    let probe = r#"
pub fn probe() -> i32 {
    if classify("stored") != KEYWORD { return 1 }
    if classify("stored_") != PLAIN { return 2 }
    if classify("match") != KEYWORD { return 3 }
    if classify("char") != TYPE { return 4 }
    if classify("false") != LITERAL { return 5 }
    0
}
"#;
    run_case(&format!("{editor}\n{probe}"), 0);
}

#[test]
fn source_order_and_short_circuit_on_both_operators() {
    let helper = r#"
fn mark(visits: AtomicU64, pos: u64, answer: bool) -> bool {
    assert visits.fetch_add(1u64) == pos
    answer
}
"#;
    for (op, stop_value) in [("||", true), ("&&", false)] {
        for stop in [0, 23, 47, 48] {
            let expr = (0..48)
                .map(|i| format!("mark(visits, {i}u64, {})", (stop == i) == stop_value))
                .collect::<Vec<_>>()
                .join(&format!(" {op} "));
            let expected = (stop < 48) == stop_value;
            let source = format!(
                "{helper}\npub fn probe() -> i32 {{\n    let visits = AtomicU64.new(0u64)\n    let answer = {expr}\n    if answer != {expected} {{ return -1 }}\n    visits.load().to_i32()\n}}"
            );
            run_case(&source, (stop + 1).min(48));
        }
    }
}

#[test]
fn mixed_operators_preserve_grouping_and_drop_unreachable_traps() {
    let source = r#"
fn reject(i: i32) -> bool { 1i32 / i == 1i32 }
pub fn probe() -> i32 {
    let zero = 0i32
    if false && reject(zero) || true && (false || true) && true || reject(zero) {
        if (false || true) && (false && reject(zero) || false) { return 1 }
        return 42
    }
    2
}
"#;
    run_case(source, 42);
}
