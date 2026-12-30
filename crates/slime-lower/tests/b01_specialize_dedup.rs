//! B01 failing-first tests for safe specialization deduplication.

use slime_cranelift::{JitOptions, LiveSession};
use slime_lower::compile_to_mir;
use slime_mir::verify_all;
use slime_vm::{Value, Vm};

#[test]
fn identical_phantom_specializations_share_one_mir_body() {
    let source = r#"
fn const_add<T>(x: i32) -> i32 { x + 42 }
pub fn run() -> i32 {
    const_add.<i32>(1) + const_add.<u64>(2) + const_add.<bool>(3)
}
"#;
    let mut mir = compile_to_mir("phantom_dedup", source).expect("lower");
    verify_all(&mut mir).expect("verify");
    let count = mir.functions.iter().filter(|f| f.name.starts_with("__const_add_mono_")).count();
    assert_eq!(count, 1, "identical phantom specializations should deduplicate to 1 body, got {count}");
    assert_eq!(Vm::new(&mir).call_by_name("run", vec![]), Ok(Value::I32(132)));
    let mut jit = LiveSession::new(mir, JitOptions::default()).expect("jit");
    assert_eq!(jit.call_by_name("run", vec![]).expect("run"), Value::I32(132));
}

#[test]
fn recursive_identical_phantom_specializations_share_one_mir_body() {
    let source = r#"
fn countdown<T>(n: i32) -> i32 {
    if n <= 0 { 0 } else { 1 + countdown.<T>(n - 1) }
}
pub fn run() -> i32 {
    countdown.<i32>(5) + countdown.<u64>(3)
}
"#;
    let mut mir = compile_to_mir("rec_phantom_dedup", source).expect("lower");
    verify_all(&mut mir).expect("verify");
    let count = mir.functions.iter().filter(|f| f.name.starts_with("__countdown_mono_")).count();
    assert_eq!(count, 1, "identical recursive phantom specializations should deduplicate to 1 body, got {count}");
    assert_eq!(Vm::new(&mir).call_by_name("run", vec![]), Ok(Value::I32(8)));
    let mut jit = LiveSession::new(mir, JitOptions::default()).expect("jit");
    assert_eq!(jit.call_by_name("run", vec![]).expect("run"), Value::I32(8));
}

#[test]
fn distinct_semantics_specializations_are_never_merged() {
    let source = r#"
fn min_val<T: Ord>(a: T, b: T) -> T { if a < b { a } else { b } }
pub fn run() -> i64 {
    let s = min_val(-5i32, 3i32).to_i64()
    let u = min_val(4000000000u32, 10u32).to_i64()
    let w = min_val(9i64, 4i64)
    s + u + w
}
"#;
    let mut mir = compile_to_mir("distinct_specs", source).expect("lower");
    verify_all(&mut mir).expect("verify");
    let count = mir.functions.iter().filter(|f| f.name.starts_with("__min_val_mono_")).count();
    assert_eq!(count, 3, "distinct signed/unsigned/width specializations must remain separate, got {count}");
    assert_eq!(Vm::new(&mir).call_by_name("run", vec![]), Ok(Value::I64(9)));
    let mut jit = LiveSession::new(mir, JitOptions::default()).expect("jit");
    assert_eq!(jit.call_by_name("run", vec![]).expect("run"), Value::I64(9));
}

#[test]
fn non_trivial_transfer_type_args_are_not_merged() {
    let source = r#"
@copy
struct Holder { tag: i32 }
fn tag_const<T>(x: i32) -> i32 { x + 7 }
pub fn run() -> i32 {
    tag_const.<Holder>(1) + tag_const.<u64>(2)
}
"#;
    let mut mir = compile_to_mir("transfer_guard", source).expect("lower");
    verify_all(&mut mir).expect("verify");
    let count = mir.functions.iter().filter(|f| f.name.starts_with("__tag_const_mono_")).count();
    assert_eq!(count, 2, "nominal type arg must not merge with scalar transfer-safe spec, got {count}");
    assert_eq!(Vm::new(&mir).call_by_name("run", vec![]), Ok(Value::I32(17)));
}
