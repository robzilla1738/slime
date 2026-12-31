//! Sorting a mutable tail must preserve the prefix, offset and equal-key order.
use slime_check::PointerWidth;
use slime_cranelift::{JitOptions, LiveSession};
use slime_lower::{compile_to_mir_for_target, verify_mir, BuildProfile};
use slime_vm::{Value, Vm};

#[test]
fn sort_by_captured_key_respects_split_offset_and_stable_ties() {
    let src = r#"
fn reorder(mut tail: [i32], pivot: i32) {
    tail.sort_by_key(|x| if x < pivot { pivot - x } else { x - pivot })
}
pub fn sample() -> i32 {
    let mut data = [9i32, 7i32, 4i32, 6i32, 3i32]
    match data.split_at_mut(1usize) {
        Some((_, mut right)) => { reorder(mut right, 5i32) }
        None => { return 0i32 }
    }
    data[0] * 10000 + data[1] * 1000 + data[2] * 100 + data[3] * 10 + data[4]
}
"#;
    for width in [PointerWidth::W32, PointerWidth::W64] {
        let mut module = compile_to_mir_for_target("split_sort", src, BuildProfile::Release, width)
            .expect("compile key sort");
        verify_mir(&mut module).expect("verify key sort");
        let mut vm = Vm::new(&module);
        let mut jit = LiveSession::new(module.clone(), JitOptions::default()).expect("JIT");
        let expected = Value::I32(94_673);
        assert_eq!(vm.call_by_name("sample", vec![]).expect("VM"), expected);
        assert_eq!(jit.call_by_name("sample", vec![]).expect("JIT"), expected);
    }
}
