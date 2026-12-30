//! Independent adversarial B01 review tests for specialization deduplication soundness.

use slime_cranelift::{JitOptions, LiveSession};
use slime_lower::compile_to_mir;
use slime_mir::verify_all;
use slime_vm::{Value, Vm};

fn check_i64(name: &str, src: &str, expected: i64) {
    let mut mir = compile_to_mir(name, src).unwrap_or_else(|e| panic!("{name} lower failed: {e:?}"));
    verify_all(&mut mir).unwrap_or_else(|e| panic!("{name} verify failed: {e:?}"));
    assert_eq!(Vm::new(&mir).call_by_name("run", vec![]), Ok(Value::I64(expected)), "{name} VM mismatch");
    let mut jit = LiveSession::new(mir, JitOptions::default()).expect("jit");
    assert_eq!(jit.call_by_name("run", vec![]).expect("jit run"), Value::I64(expected), "{name} JIT mismatch");
}

#[test]
fn specialization_does_not_merge_signed_unsigned_div_rem_cmp() {
    let src = r#"
fn lt_flag<T: Ord>(a: T, b: T) -> i64 { if a < b { 1i64 } else { 0i64 } }
pub fn run() -> i64 {
    let s1 = lt_flag(-1i32, 1i32)
    let u1 = lt_flag(4294967295u32, 1u32)
    let s2 = lt_flag(-10i64, 5i64)
    let u2 = lt_flag(18446744073709551615u64, 5u64)
    s1 * 1000i64 + u1 * 100i64 + s2 * 10i64 + u2
}
"#;
    check_i64("spec_signed_unsigned", src, 1010);
}

#[test]
fn specialization_does_not_merge_int_and_float_same_width() {
    let src = r#"
fn id_val<T>(x: T) -> T { x }
pub fn run() -> i64 {
    let a = id_val(42i32).to_i64()
    let b = id_val(3.0f32).to_i64()
    let c = id_val(100i64)
    let d = id_val(7.0f64).to_i64()
    a + b * 10i64 + c + d * 1000i64
}
"#;
    check_i64("spec_int_float", src, 7172);
}

#[test]
fn specialization_does_not_merge_narrow_slice_element_widths() {
    let src = r#"
fn len_of<T>(xs: [T]) -> i64 { xs.len().to_i64() }
fn read_u8(xs: [u8]) -> i64 { xs[0].to_i64() + xs[1].to_i64() * 10i64 }
fn read_u16(xs: [u16]) -> i64 { xs[0].to_i64() + xs[1].to_i64() * 100i64 }
fn read_u32(xs: [u32]) -> i64 { xs[0].to_i64() + xs[1].to_i64() * 1000i64 }
pub fn run() -> i64 {
    let a = [3u8, 4u8]
    let b = [5u16, 6u16]
    let c = [7u32, 8u32]
    read_u8(a) + read_u16(b) + read_u32(c) + len_of(a) + len_of(b) + len_of(c)
}
"#;
    check_i64("spec_narrow_slices", src, 43 + 605 + 8007 + 6);
}

#[test]
fn specialization_does_not_merge_distinct_struct_layouts_or_drop_types() {
    let src = r#"
@copy
struct PairAB { a: i32, b: i64 }
@copy
struct PairBA { a: i64, b: i32 }
fn pick_second<T>(x: T, y: T) -> T { y }
pub fn run() -> i64 {
    let p1 = pick_second(PairAB { a: 1i32, b: 2i64 }, PairAB { a: 11i32, b: 22i64 })
    let p2 = pick_second(PairBA { a: 3i64, b: 4i32 }, PairBA { a: 33i64, b: 44i32 })
    p1.a.to_i64() + p1.b + p2.a + p2.b.to_i64()
}
"#;
    check_i64("spec_struct_layouts", src, 110);
}

#[test]
fn specialization_does_not_merge_distinct_callbacks() {
    let src = r#"
fn apply_twice(x: i32, f: fn(i32) -> i32) -> i32 { f(f(x)) }
fn add3(x: i32) -> i32 { x + 3 }
fn mul2(x: i32) -> i32 { x * 2 }
pub fn run() -> i64 {
    (apply_twice(5, add3) + apply_twice(5, mul2)).to_i64()
}
"#;
    check_i64("spec_callbacks", src, 31);
}

#[test]
fn specialization_shares_identical_layout_send_sync_and_preserves_distinct_transfer_and_specialize() {
    // Under L04's post-`carried_type_transfer` generic sharing (`generic_sharing.rs`),
    // identical-layout `Send+Sync` records (`TagA`, `TagB`) share one body, while
    // `@specialize` retains dedicated copies and distinct `Send`/`!Send` or `mut`/`read`
    // shapes never collapse.
    let src = r#"
@!trusted
@copy
struct TagA { v: i32 }
@copy
struct TagB { v: i32 }
@copy
struct RawTag { p: MutPtr<i32> }
fn read_and_tag<T>(x: i32) -> i32 { x + 10 }
@specialize
fn spec_tag<T>(x: i32) -> i32 { x + 10 }
fn take_any<T>(x: T) -> i32 { 1 }
fn use_raw(r: RawTag) -> i32 { take_any(r) }
fn bump(mut x: i32) -> i32 { x = x + 1; x }
pub fn run() -> i64 {
    let mut a = 5
    a = bump(mut a)
    let shared = read_and_tag.<TagA>(a) + read_and_tag.<TagB>(a)
    let pinned = spec_tag.<TagA>(a) + spec_tag.<TagB>(a)
    let kept = take_any(TagA { v: 1 }) + take_any(TagB { v: 2 })
    (shared + pinned + kept).to_i64()
}
"#;
    let mut mir = compile_to_mir("spec_phantom_nominal", src).expect("lower");
    verify_all(&mut mir).expect("verify");
    let count = mir.functions.iter().filter(|f| f.name.starts_with("__read_and_tag_mono_")).count();
    assert_eq!(count, 1, "identical-layout Send+Sync TagA/TagB share one body under L04, got {count}");
    let spec_count = mir.functions.iter().filter(|f| f.name.starts_with("__spec_tag_mono_")).count();
    assert_eq!(spec_count, 2, "@specialize must retain both TagA and TagB bodies, got {spec_count}");
    let take_count = mir.functions.iter().filter(|f| f.name.starts_with("__take_any_mono_")).count();
    assert_eq!(take_count, 2, "Send (TagA/TagB shared) vs !Send (RawTag) must remain separate, got {take_count}");
    assert!(
        mir.carried_type_transfer.iter().any(|f| f.value.name.contains("RawTag")),
        "carried_type_transfer must retain RawTag: {:?}",
        mir.carried_type_transfer
    );
    assert_eq!(Vm::new(&mir).call_by_name("run", vec![]), Ok(Value::I64(66)));
}

#[test]
fn specialization_preserves_trap_message_on_reachable_generic_assert() {
    let src = r#"
fn must_pos<T>(x: i32) -> i32 {
    assert x > 0, "GENERIC_POS_TRAP_4242"
    x
}
fn dead_caller() -> i32 {
    must_pos.<bool>(1)
}
pub fn run() -> i64 {
    must_pos.<i32>(-1).to_i64()
}
"#;
    let mut mir = compile_to_mir("spec_trap_msg", src).expect("lower");
    verify_all(&mut mir).expect("verify");
    assert!(
        mir.assertion_messages.values().any(|v| v == "GENERIC_POS_TRAP_4242"),
        "missing generic assertion message before shake: {:?}",
        mir.assertion_messages
    );
    let root = mir.func_by_name("run").expect("run").id;
    let (shaken, _) = slime_mir::shake::tree_shake(&mir, &[root]);
    assert!(
        shaken.assertion_messages.values().any(|v| v == "GENERIC_POS_TRAP_4242"),
        "tree_shake lost reachable generic assertion message: {:?}",
        shaken.assertion_messages
    );
    let err = Vm::new(&shaken).call_by_name("run", vec![]).expect_err("must trap");
    assert!(format!("{err:?}").contains("GENERIC_POS_TRAP_4242"), "VM trap lost message: {err:?}");
}
