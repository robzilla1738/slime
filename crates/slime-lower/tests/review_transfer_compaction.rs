//! Alternating ordered and swap removal must leave exactly one owner per row.
#[allow(dead_code)]
#[path = "support/t11_t12_parity.rs"]
mod support;
use slime_cranelift::{JitOptions, LiveSession};
use slime_vm::{Value, Vm};

const SOURCE: &str = r#"
struct Parcel { tag: String, weights: Vec<i32> }
fn parcel(label: str, n: i32) -> Parcel {
    let mut weights: Vec<i32> = Vec.new()
    weights.push(n)
    Parcel { tag: String.from(label), weights: weights }
}
pub fn transfer() -> i32 {
    let mut items: Vec<Parcel> = Vec.new()
    items.push(parcel("a", 1))
    items.push(parcel("b", 2))
    items.push(parcel("c", 3))
    items.push(parcel("d", 4))
    let Some(mid) = items.remove(1usize) else { return 1 }
    let Some(front) = items.swap_remove(0usize) else { return 2 }
    if items.remove(10usize).is_some() { return 3 }
    let Some(back) = items.pop() else { return 4 }
    if items.len() != 1usize || items[0usize].tag != "d" { return 5 }
    if mid.tag != "b" || front.tag != "a" || back.tag != "c" { return 6 }
    let mut dict: Map<String, Parcel> = Map.new()
    let _ = dict.insert(String.from("second"), mid)
    let _ = dict.insert(String.from("first"), front)
    let _ = dict.insert(String.from("last"), back)
    let Some(a) = dict.swap_remove("first") else { return 7 }
    let Some(c) = dict.remove("last") else { return 8 }
    let Some(b) = dict.remove("second") else { return 9 }
    if dict.len() != 0usize || dict.remove("last").is_some() { return 10 }
    let mut rows = table.<Parcel>.new()
    let ia = rows.insert(a)
    let ib = rows.insert(b)
    let ic = rows.insert(c)
    rows.remove(ib)
    if rows.get(ib).is_some() { return 11 }
    let Some(left) = rows.get(ia) else { return 12 }
    let Some(right) = rows.get(ic) else { return 13 }
    if left.tag != "a" || right.tag != "c" { return 14 }
    100 * left.weights[0usize] + 10 * right.weights[0usize] + items[0usize].weights[0usize]
}
"#;

#[test]
fn transfer_and_compact() {
    let mir = support::compile_mir_opts(
        "transfer",
        SOURCE,
        slime_check::PointerWidth::W64,
        slime_check::Edition::V05,
        None,
        false,
    );
    let mut vm = Vm::new(&mir);
    let mut jit = LiveSession::new(mir.clone(), JitOptions::default()).expect("compile transfer");
    assert_eq!(
        vm.call_by_name("transfer", vec![]).expect("VM transfer"),
        Value::I32(134)
    );
    assert_eq!(
        jit.call_by_name("transfer", vec![]).expect("JIT transfer"),
        Value::I32(134)
    );
    eprintln!(
        "VM allocated={} freed={} dropped={} JIT allocated={} freed={} dropped={}",
        vm.alloc_count,
        vm.free_count,
        vm.drop_count,
        jit.alloc_count(),
        jit.free_count(),
        jit.drop_count()
    );
    assert_eq!(vm.free_count, vm.alloc_count);
    assert_eq!(jit.free_count(), jit.alloc_count());
}
