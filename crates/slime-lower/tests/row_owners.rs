//! VM rows retain separate storage and release rejected payloads.
#[allow(dead_code)]
#[path = "support/t11_t12_parity.rs"]
mod support;

fn check(source: &str) {
    let mir = support::compile_mir_opts(
        "row_owners",
        source,
        slime_check::PointerWidth::W64,
        slime_check::Edition::V05,
        None,
        false,
    );
    let mut vm = slime_vm::Vm::new(&mir);
    assert_eq!(
        vm.call_by_name("main", vec![]).expect("run owned row case"),
        slime_vm::Value::I32(0)
    );
    assert!(vm.alloc_count > 0);
    assert_eq!(vm.free_count, vm.alloc_count);
}

#[test]
fn independent_snapshot() {
    check(include_str!("row_snapshot.slime"));
    check(include_str!("recursive_snapshot.slime"));
}

#[test]
fn full_table() {
    check(include_str!("row_rejected.slime"));
}

#[test]
fn replace_and_stale() {
    check(include_str!("row_set.slime"));
}
