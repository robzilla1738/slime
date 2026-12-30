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
fn non_trivial_transfer_type_args_share_only_when_transfer_and_layout_match() {
    // Under L04's post-`carried_type_transfer` generic sharing (`generic_sharing.rs`),
    // identical-layout `Send+Sync` unused-phantom args (`Holder` and `u64`) safely share
    // one body, while distinct `Send` vs `!Send` payloads (`SafeU64 { p: u64 }` vs
    // `RawPtrWrap { p: MutPtr<i32> }` — identical 8-byte MIR layout!), `!Send+Sync`
    // (`ViewWrap`), and `@specialize` bodies must remain separate and preserve
    // `carried_type_transfer`.
    let source = r#"
@!trusted
@copy
struct Holder { tag: i32 }
@copy
struct SafeU64 { p: u64 }
@copy
struct RawPtrWrap { p: MutPtr<i32> }
view struct ViewWrap { s: str }
fn tag_const<T>(x: i32) -> i32 { x + 7 }
fn keep_tag<T>(x: T) -> i32 { 1 }
fn use_raw(r: RawPtrWrap) -> i32 { keep_tag(r) }
fn use_safe(s: SafeU64) -> i32 { keep_tag(s) }
fn use_view(v: ViewWrap) -> i32 { keep_tag(v) }
@specialize
fn pinned<T>(x: i32) -> i32 { x + 3 }
pub fn run() -> i32 {
    tag_const.<Holder>(1) + tag_const.<u64>(2) + pinned.<Holder>(1) + pinned.<u64>(2)
        + use_safe(SafeU64 { p: 5u64 })
}
"#;
    let mut mir = compile_to_mir("transfer_guard", source).expect("lower");
    verify_all(&mut mir).expect("verify");
    let phantom_count = mir.functions.iter().filter(|f| f.name.starts_with("__tag_const_mono_")).count();
    assert_eq!(
        phantom_count, 1,
        "identical-layout Send+Sync phantom args share one body under L04, got {phantom_count}"
    );
    let pinned_count = mir.functions.iter().filter(|f| f.name.starts_with("__pinned_mono_")).count();
    assert_eq!(
        pinned_count, 2,
        "@specialize must keep dedicated copies even for identical bodies, got {pinned_count}"
    );
    let keep_count = mir.functions.iter().filter(|f| f.name.starts_with("__keep_tag_mono_")).count();
    assert_eq!(
        keep_count, 3,
        "Send+Sync (SafeU64), !Send+Sync (ViewWrap), and !Send+!Sync (RawPtrWrap) must never collapse, got {keep_count}"
    );
    assert!(
        mir.carried_type_transfer.iter().any(|f| f.value.name.contains("RawPtrWrap")),
        "carried_type_transfer must retain RawPtrWrap: {:?}",
        mir.carried_type_transfer
    );
    assert_eq!(Vm::new(&mir).call_by_name("run", vec![]), Ok(Value::I32(27)));
}
