//! Stable retention must preserve owners through both storage layouts.
#[allow(dead_code)]
#[path = "support/t11_t12_parity.rs"]
mod support;

#[test]
fn nested_rows_after_slot_reuse_and_layout_conversion() {
    let module = support::compile_mir_opts(
        "review_nested_retain",
        include_str!("review_nested_retain.slime"),
        slime_check::PointerWidth::W64,
        slime_check::Edition::V05,
        None,
        false,
    );
    let mut jit = slime_cranelift::LiveSession::new(module, Default::default()).expect("link");
    for _ in 0..3 {
        let result = jit.call_by_name("main", vec![]).expect("execute");
        assert_eq!(result, slime_vm::Value::I32(0));
        assert!(jit.alloc_count() >= 60);
        assert_eq!(jit.alloc_count(), jit.free_count());
    }
}
