//! A snapshot copies only live buffers. Reusing the slot cannot revive the old ID.
#[allow(dead_code)]
#[path = "support/t11_t12_parity.rs"]
mod support;
use slime_cranelift::{JitOptions, LiveSession};
use slime_vm::{Value, Vm};

const CLIENT: &str = r#"
struct Branch { name: String, weights: Vec<i32> }
fn branch(n: i32) -> Branch {
    let mut data: Vec<i32> = Vec.new()
    if n > 0 { data.push(n) }
    Branch { name: String.from("ref"), weights: data }
}
pub fn exercise() -> i32 {
    let before = buffer_copies()
    let mut rows = table.<Branch>.with_capacity(2u32)
    let old = rows.insert(branch(0))
    let stable = rows.insert(branch(31))
    if buffer_copies() != before { return 1 }
    let Some(first) = rows.get(old) else { return 2 }
    if buffer_copies() != before + 1u64 { return 3 }
    let Some(saved) = rows.get(stable) else { return 4 }
    let mut detached = saved
    detached.weights[0usize] = 19
    if buffer_copies() != before + 3u64 { return 5 }
    let Some(empty) = rows.swap_remove(old) else { return 6 }
    let new_id = rows.insert(branch(41))
    if rows.get(old).is_some() { return 7 }
    let Some(peer) = rows.remove(stable) else { return 8 }
    let Some(current) = rows.remove(new_id) else { return 9 }
    if buffer_copies() != before + 3u64 { return 10 }
    if first.name != empty.name || empty.weights.len() != 0usize { return 11 }
    peer.weights[0usize] + detached.weights[0usize] + current.weights[0usize]
}
"#;

#[test]
fn copy_counter_is_orthogonal_to_slot_reuse() {
    let mir = support::compile_mir_opts(
        "review_count_identity",
        CLIENT,
        slime_check::PointerWidth::W64,
        slime_check::Edition::V05,
        None,
        false,
    );
    let mut vm = Vm::new(&mir);
    let mut jit = LiveSession::new(mir.clone(), JitOptions::default()).expect("compile");
    for _ in 0..2 {
        assert_eq!(
            vm.call_by_name("exercise", vec![]).expect("VM"),
            Value::I32(91)
        );
        assert_eq!(
            jit.call_by_name("exercise", vec![]).expect("JIT"),
            Value::I32(91)
        );
        assert_eq!(vm.alloc_count, vm.free_count);
        assert_eq!(jit.alloc_count(), jit.free_count());
    }
}
