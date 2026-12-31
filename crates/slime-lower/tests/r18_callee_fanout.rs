//! Exercise many call sites targeting one large body with distinct actuals.
use slime_lower::{compile_source, lower_to_mir, verify_mir};
use slime_vm::{Value, Vm};

#[test]
fn repeated_calls_keep_distinct_arguments_and_one_body() {
    const STEPS: i32 = 128;
    const CALLS: i32 = 128;
    let mut source = String::from("fn add_steps(x: i32) -> i32 {\n let mut y = x\n");
    for _ in 0..STEPS {
        source.push_str(" y = y + 1i32\n");
    }
    source.push_str(" y\n}\npub fn main() -> i32 {\n let mut total = 0i32\n");
    for n in 0..CALLS {
        source.push_str(&format!(" total = total + add_steps({n}i32)\n"));
    }
    source.push_str(" total\n}\n");

    let (hir, checked) = compile_source(&source).expect("check");
    let start = std::time::Instant::now();
    let mut mir = lower_to_mir("fanout", &hir, &checked).expect("lower");
    eprintln!(
        "lowering {CALLS} calls to a {STEPS}-step function took {:?}",
        start.elapsed()
    );
    verify_mir(&mut mir).expect("verify");
    assert_eq!(
        mir.functions
            .iter()
            .filter(|f| f.name == "add_steps")
            .count(),
        1
    );
    let expected = (0..CALLS).map(|x| x + STEPS).sum();
    assert_eq!(
        Vm::new(&mir).call_by_name("main", vec![]).expect("run"),
        Value::I32(expected)
    );
}
