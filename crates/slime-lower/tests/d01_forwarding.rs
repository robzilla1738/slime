//! A nested helper must reborrow a callback's captured mutable view.
use slime_lower::compile_to_mir;
use slime_mir::verify_all;
use slime_vm::{Value, Vm};

fn exercise(step: &str) {
    let program = r#"
fn pair(i: usize, j: usize, apply: fn(usize, usize, bool) -> bool) {
    if apply(i, j, false) { let _ = apply(i, j, true) }
}
fn pass(n: usize, op: fn(usize, usize, bool) -> bool) {
    for i in 1usize..n { STEP }
}
pub fn run() -> i32 {
    let mut data = [3, 2, 1]
    let mut calls = 0
    pass(3usize, |i, j, exchange| {
        calls += 1
        if exchange { data.swap(i, j); false } else { data[i] < data[j] }
    })
    calls * 1000 + data[0usize] * 100 + data[1usize] * 10 + data[2usize]
}
"#
    .replace("STEP", step);
    let mut module = compile_to_mir("callbacks", &program).expect("lower");
    verify_all(&mut module).expect("verify");
    let mut vm = Vm::new(&module);
    assert_eq!(vm.call_by_name("run", vec![]), Ok(Value::I32(4213)));
}

#[test]
fn call_a_mutable_comparator_directly() {
    exercise("if op(i, i - 1usize, false) { let _ = op(i, i - 1usize, true) }");
}

#[test]
fn forward_a_mutable_comparator_repeatedly() {
    exercise("pair(i, i - 1usize, op)");
}
