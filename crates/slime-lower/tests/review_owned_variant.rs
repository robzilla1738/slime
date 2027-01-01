//! Recycled slot and two independent copies of a vector inside an enum.
#[allow(dead_code)]
#[path = "support/t11_t12_parity.rs"]
mod support;

#[test]
fn variant_snapshot_balances_in_vm() {
    let module = support::compile_mir_opts(
        "review_owned_variant",
        include_str!("review_owned_variant.slime"),
        slime_check::PointerWidth::W64,
        slime_check::Edition::V05,
        None,
        false,
    );
    let mut vm = slime_vm::Vm::new(&module);
    for _ in 0..3 {
        let result = vm.call_by_name("main", vec![]).expect("execute");
        assert_eq!(result, slime_vm::Value::I32(0));
        assert!(vm.alloc_count >= 10);
        assert_eq!(vm.alloc_count, vm.free_count);
    }
}
