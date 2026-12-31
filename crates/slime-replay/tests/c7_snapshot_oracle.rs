//! Independent SNP1 fixtures for the durable receipt oracle.

use slime_replay::sim::world::replicated_store::{ReplicatedStoreNode, NUM_KEYS};
use slime_replay::sim::world::{fnv1a_u32, StoreOracle, World, WorldConfig};

// Requests 1 and 2 form the durable prefix, then 5..=8 and 12..=13.
fn snapshot(range_count: u32, reply_count: u32) -> Vec<u8> {
    let mut bytes = b"SNP1".to_vec();
    bytes.extend(8u64.to_le_bytes());
    bytes.extend(1u64.to_le_bytes());
    bytes.extend([0; NUM_KEYS * 8]);
    bytes.extend(2u64.to_le_bytes());
    bytes.extend(range_count.to_le_bytes());
    for bound in [5u64, 8, 12, 13] {
        bytes.extend(bound.to_le_bytes());
    }
    bytes.extend(reply_count.to_le_bytes());
    bytes.extend(fnv1a_u32(&bytes).to_le_bytes());
    bytes
}

fn receipt_accepted(bytes: &[u8], request: u64) -> bool {
    let node = ReplicatedStoreNode::new(0, 1, None, 8);
    let mut world =
        World::new(WorldConfig::new(1, 901), vec![Box::new(node)]).expect("single-node world");
    world.disks[0]
        .write_atomic("snap.bin", bytes)
        .expect("durable snapshot");
    let mut reply = vec![0]; // WriteOk
    for field in [request, 8, 1, 42] {
        reply.extend(field.to_le_bytes());
    }
    let mut oracle = StoreOracle::new(1, false);
    oracle.note_write_issued(request, 0);
    oracle.on_ack(0, request, &reply, &world);
    if let Some((invariant, _)) = oracle.violation {
        assert_eq!(invariant, "commit_requires_majority");
        assert_eq!(oracle.total_write_acks, 0);
        return false;
    }
    assert_eq!(oracle.total_write_acks, 1);
    true
}

#[test]
fn durable_snapshot_credits_only_the_prefix_and_recorded_intervals() {
    let bytes = snapshot(2, 0);
    for id in 1..=14 {
        let expected = matches!(id, 1..=2 | 5..=8 | 12..=13);
        assert_eq!(receipt_accepted(&bytes, id), expected, "request {id}");
    }
}

#[test]
fn even_a_prefix_receipt_requires_a_complete_checksummed_snapshot() {
    let mut damaged = snapshot(2, 0);
    damaged[20] ^= 1;
    assert!(!receipt_accepted(&damaged, 1));
    assert!(!receipt_accepted(&snapshot(3, 0), 1));
    assert!(!receipt_accepted(&snapshot(2, 1), 1));
}
