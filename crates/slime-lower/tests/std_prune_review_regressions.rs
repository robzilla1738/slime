//! Independent end-to-end regressions for non-body expressions driving `std` pruning.

use slime_lower::{compile_source, lower_to_mir};
use slime_vm::{Value, Vm};

#[test]
fn non_body_param_defaults_and_refinements_retain_std_methods_and_helpers() {
    // 1. Parameter default calling `std.str::to_lowercase` while body loads `push_u64_dec`.
    let (hir1, chk1) = compile_source(
        r#"
pub fn greet(s: String = "A".to_lowercase()) -> usize { s.len() }
pub fn main() -> usize {
    let mut buf = String.new()
    buf.push_u64_dec(1u64)
    greet()
}
"#,
    )
    .expect("param default to_lowercase must compile");
    assert!(hir1
        .fns
        .values()
        .any(|f| f.from_std && f.name == "to_lowercase"));
    let mir1 = lower_to_mir("default_str", &hir1, &chk1).expect("lower default_str");
    assert_eq!(Vm::new(&mir1).call_by_name("main", vec![]), Ok(Value::U64(1)));

    // 2. Parameter refinement calling `std.str::to_lowercase`.
    let (hir2, chk2) = compile_source(
        r#"
pub fn check(s: str where s.to_lowercase().len() > 0usize) -> usize {
    let mut buf = String.new()
    buf.push_u64_dec(1u64)
    s.len()
}
pub fn main() -> usize { check("A") }
"#,
    )
    .expect("param refinement to_lowercase must compile");
    assert!(hir2
        .fns
        .values()
        .any(|f| f.from_std && f.name == "to_lowercase"));
    let mir2 = lower_to_mir("refine_str", &hir2, &chk2).expect("lower refine_str");
    assert_eq!(Vm::new(&mir2).call_by_name("main", vec![]), Ok(Value::U64(1)));

    // 3. Parameter default calling `Map.remove` while main loads `std.map` via `keys()`.
    let (hir3, chk3) = compile_source(
        r#"
pub fn make(n: usize = { let mut m: Map<u32, u32> = Map.new(); m.insert(1u32, 2u32); let _ = m.remove(1u32); m.len() }) -> usize { n }
pub fn main() -> usize {
    let m: Map<u32, u32> = Map.new()
    let _ = m.keys()
    make()
}
"#,
    )
    .expect("param default map.remove must compile");
    assert!(hir3.embedded_fn("map", "erase_index").is_some());
    let mir3 = lower_to_mir("default_map", &hir3, &chk3).expect("lower default_map");
    assert_eq!(Vm::new(&mir3).call_by_name("main", vec![]), Ok(Value::U64(0)));

    // 4. Parameter default calling `Vec.sort_by` while `std.collections` is explicitly imported.
    let (hir4, chk4) = compile_source(
        r#"
use std.collections.{RingQueue16}
pub fn make(n: u32 = { let mut v = [3u32, 1u32, 2u32]; v.sort_by(|a, b| a < b); v[0usize] }) -> u32 { n }
pub fn main() -> u32 {
    let _ = RingQueue16.new()
    make()
}
"#,
    )
    .expect("param default sort_by must compile");
    assert!(hir4.embedded_fn("collections", "sort_unstable").is_some());
    assert!(hir4.embedded_fn("collections", "stable_order").is_some());
    let mir4 = lower_to_mir("default_sort", &hir4, &chk4).expect("lower default_sort");
    assert_eq!(Vm::new(&mir4).call_by_name("main", vec![]), Ok(Value::U32(1)));
}
