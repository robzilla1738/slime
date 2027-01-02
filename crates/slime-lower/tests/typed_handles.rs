//! Exchange across distinct entry points, including rejected ownership transfers.
use slime_cranelift::{JitOptions, LiveSession};
use slime_lower::{compile_source, compile_to_mir};
use slime_mir::{verify_all, Module};
use slime_replay::snapshot::{
    decode_and_restore_vm, encode_snapshot_bin, snapshot_vm, SnapshotHeader,
};
use slime_vm::{Value, Vm};

fn source() -> Module {
    let mut module = compile_to_mir(
        "slot_test",
        r#"
pub fn start() -> u64 {
    let mut cell: Option<u8> = .Some(93u8)
    let key = Box.publish(mut cell)
    if key == 0u64 {
        let .Some(saved) = cell else { return 91u64 }
        if saved != 93u8 { return 92u64 }
    }
    key
}
pub fn wrong(key: u64) -> bool {
    let mut slot: Option<u32> = .None
    Box.lease(key, mut slot)
}
pub fn lease(key: u64) -> bool {
    let mut slot: Option<u8> = .None
    if !Box.lease(key, mut slot) { return false }
    let .Some(v) = slot else { return false }
    v == 93u8
}
pub fn restore(key: u64) -> bool {
    let mut slot: Option<u8> = .Some(88u8)
    Box.restore(key, mut slot)
}
pub fn finish(key: u64) -> i32 {
    let mut slot: Option<u8> = .None
    if !Box.retire(key, mut slot) { return -1i32 }
    let .Some(v) = slot else { return -2i32 }
    v.to_i32()
}"#,
    )
    .expect("lower typed exchange");
    verify_all(&mut module).expect("verify");
    module
}

#[test]
fn failed_allocations_leave_source_intact_and_do_not_issue_keys() {
    let module = source();
    let mut vm = Vm::new(&module);
    vm.set_max_memory_bytes(1);
    assert_eq!(vm.call_by_name("start", vec![]), Ok(Value::U64(0)));
    vm.set_max_memory_bytes(4096);
    assert_eq!(vm.call_by_name("start", vec![]), Ok(Value::U64(1)));
    let mut jit = LiveSession::new(module, JitOptions::default()).expect("create handle session");
    jit.set_alloc_fail_on(1);
    assert_eq!(
        jit.call_by_name("start", vec![])
            .expect("observe publication failure"),
        Value::U64(0)
    );
    jit.set_alloc_fail_on(0);
    assert_eq!(
        jit.call_by_name("start", vec![])
            .expect("publish after refusal"),
        Value::U64(1)
    );
    let key = vec![Value::U64(1)];
    for (name, expected) in [
        ("wrong", false),
        ("lease", true),
        ("lease", false),
        ("restore", true),
        ("restore", false),
    ] {
        assert_eq!(
            jit.call_by_name(name, key.clone())
                .expect("invoke handle operation"),
            Value::Bool(expected)
        );
    }
    assert_eq!(
        jit.call_by_name("finish", key)
            .expect("retire restored payload"),
        Value::I32(88)
    );
}

#[test]
fn snapshots_keep_leases_values_and_retired_identity() {
    let module = source();
    let mut vm = Vm::new(&module);
    let key = vm
        .call_by_name("start", vec![])
        .expect("publish first payload");
    assert_eq!(key, Value::U64(1));
    assert_eq!(
        vm.call_by_name("wrong", vec![key.clone()]),
        Ok(Value::Bool(false))
    );
    assert_eq!(
        vm.call_by_name("lease", vec![key.clone()]),
        Ok(Value::Bool(true))
    );
    let second = vm
        .call_by_name("start", vec![])
        .expect("publish second payload");
    let header = SnapshotHeader::portable_default([3; 32], [4; 32], 1);
    let mut snap = snapshot_vm(&vm, header, false, 0, vec![]).expect("capture outstanding lease");
    let bytes = encode_snapshot_bin(&snap).expect("encode handle registry");
    let (mut vm, _, _, _) =
        decode_and_restore_vm(&module, &bytes, Some([3; 32])).expect("resume handle registry");
    assert_eq!(
        vm.call_by_name("finish", vec![key.clone()]),
        Ok(Value::I32(-1))
    );
    assert_eq!(
        vm.call_by_name("restore", vec![key.clone()]),
        Ok(Value::Bool(true))
    );
    assert_eq!(vm.call_by_name("finish", vec![key]), Ok(Value::I32(88)));
    assert_eq!(vm.call_by_name("finish", vec![second]), Ok(Value::I32(93)));
    assert_eq!(vm.call_by_name("start", vec![]), Ok(Value::U64(3)));
    snap.typed_handles.last_key = 1;
    assert!(snap.validate().is_err());
}

#[test]
fn rejects_borrowed_and_read_only_payloads() {
    for src in [
        "fn invalid(mut slot: Option<str>) -> u64 { Box.publish(mut slot) }",
        "fn invalid(slot: Option<u64>) -> u64 { Box.publish(mut slot) }",
        "fn invalid(mut slot: u64) -> u64 { Box.publish(mut slot) }",
    ] {
        assert!(compile_source(src).is_err(), "{src}");
    }
}
