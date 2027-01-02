//! Every replaced allocation is released, without dropping the owner.
#[allow(dead_code)]
#[path = "support/t11_t12_parity.rs"]
mod support;
use slime_cranelift::{JitOptions, LiveSession};
use slime_vm::{Value, Vm};

#[test]
fn each_replacement_frees_one_block() {
    let src = r#"
pub fn measure() -> i32 {
    let mut items: Vec<u64> = Vec.with_capacity(0usize)
    items.push(42u64)
    items.reserve(101usize)
    items.reserve(4096usize)
    (items[0usize] - 42u64).to_i32()
}
"#;
    let mir = support::compile_mir_opts(
        "empty",
        src,
        slime_check::PointerWidth::W64,
        slime_check::Edition::V05,
        None,
        false,
    );
    let mut vm = Vm::new(&mir);
    let mut jit =
        LiveSession::new(mir.clone(), JitOptions::default()).expect("compile measurement");
    assert_eq!(
        vm.call_by_name("measure", vec![]).expect("VM counters"),
        Value::I32(0)
    );
    assert_eq!(
        jit.call_by_name("measure", vec![]).expect("JIT counters"),
        Value::I32(0)
    );
    assert_eq!(
        [
            (vm.alloc_count, vm.free_count, vm.drop_count),
            (jit.alloc_count(), jit.free_count(), jit.drop_count())
        ],
        [(3, 3, 1); 2]
    );
}
