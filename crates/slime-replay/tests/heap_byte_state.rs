//! Byte counters survive snapshot encoding and restoration.
use slime_mir::Module;
use slime_replay::snapshot::{
    decode_and_restore_vm, encode_snapshot_bin, snapshot_vm, SnapshotHeader,
};
use slime_vm::Vm;

#[test]
fn allocation_counter_round_trips_with_legacy_zero_default() {
    let module = Module::new("counter");
    let mut vm = Vm::new(&module);
    let mut base = 0;
    for count in [0, u64::MAX - 7] {
        vm.alloc_bytes = count;
        let header = SnapshotHeader::portable_default([3; 32], [4; 32], 1);
        let snap = snapshot_vm(&vm, header, false, 0, vec![]).expect("capture");
        let bytes = encode_snapshot_bin(&snap).expect("encode");
        if count == 0 {
            base = bytes.len();
            assert!(!bytes.windows(4).any(|w| w == b"HBY1"));
        } else {
            assert_eq!(bytes.len(), base + 12);
        }
        let (resumed, _, _, _) =
            decode_and_restore_vm(&module, &bytes, Some([3; 32])).expect("resume");
        assert_eq!(resumed.alloc_bytes, count);
    }
}
