//! Mutable arguments and specialization identity in generic calls.
use slime_cranelift::{JitOptions, LiveSession};
use slime_lower::compile_to_mir;
use slime_mir::verify_all;
use slime_vm::{Value, Vm};

#[test]
fn borrowed_generic_storage_survives_calls_and_uses_one_body_per_signature() {
    let source = r#"
fn earlier<T: Ord>(items: [T]) -> bool { items[0] < items[1] }
fn replace<T: Ord>(mut items: [T], value: T) -> bool {
    items[0] = value
    earlier(items)
}
pub fn exercise() -> i64 {
    let mut items = [1i64, 2i64]
    let mut other = [10u32, 20u32]
    if replace(mut items, 3i64) { return -1i64 }
    if !replace(mut items, -4i64) { return -2i64 }
    if !replace(mut other, 12u32) { return -3i64 }
    items[0] + other[0].to_i64()
}
"#;
    let mut mir = compile_to_mir("generic_slices", source).expect("lower");
    verify_all(&mut mir).expect("verify");
    for prefix in ["__earlier_mono_", "__replace_mono_"] {
        let count = mir.functions.iter().filter(|f| f.name.starts_with(prefix)).count();
        assert_eq!(count, 2, "{prefix} should have one i64 and one u32 body");
    }
    assert_eq!(Vm::new(&mir).call_by_name("exercise", vec![]), Ok(Value::I64(8)));
    let mut jit = LiveSession::new(mir, JitOptions::default()).expect("jit");
    assert_eq!(jit.call_by_name("exercise", vec![]).expect("run"), Value::I64(8));
}
