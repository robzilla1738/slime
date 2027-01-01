//! Blind adversarial review tests for `crates/slime-cluster` (Order M04, reviewer helium-birch).
//! Written strictly before reading `crates/slime-cluster/tests/m04_cluster.rs`.

#![allow(clippy::unwrap_used)]

use slime_cluster::{
    all_gather_f64, all_reduce_exact_sum_i128, all_reduce_rank_ordered_f64, broadcast_f64,
    f64_to_fixed, reduce_scatter_f64, CheckpointSnapshot, ClusterGraph, ClusterNode, DeviceKind,
    EffectId, EffectLedger, EffectOutcome, Frame, FrameType, LinkAccounting, NodeId, StageId,
    StageOp, StageSpec, TensorEdge, WireError, MAX_FRAME_BYTES,
};
use std::io::Cursor;

#[test]
fn birch_wire_protocol_rejects_malformed_and_fences_split_brain() {
    let valid = Frame {
        frame_type: FrameType::AssignShard,
        epoch: 5,
        rank: 1,
        seq: 42,
        payload: b"ok".to_vec(),
    };
    let enc = valid.encode().expect("encode valid frame");
    assert_eq!(Frame::decode(&enc).expect("decode valid"), valid);

    // Bad magic
    let mut bad_magic = enc.clone();
    bad_magic[0] = b'X';
    assert_eq!(Frame::decode(&bad_magic), Err(WireError::BadMagic));

    // Unknown frame_type
    let mut bad_ft = enc.clone();
    bad_ft[9] = 99;
    assert_eq!(Frame::decode(&bad_ft), Err(WireError::InvalidFrameType(99)));

    // Non-zero reserved byte
    let mut bad_res = enc.clone();
    bad_res[10] = 1;
    assert!(Frame::decode(&bad_res).is_err());

    // Oversized payload_len rejected BEFORE allocating (u32::MAX and MAX_FRAME_BYTES + 1)
    let mut huge_hdr = enc[..36].to_vec();
    huge_hdr[32..36].copy_from_slice(&u32::MAX.to_le_bytes());
    let mut cur = Cursor::new(huge_hdr);
    assert!(matches!(
        slime_cluster::read_frame(&mut cur),
        Err(WireError::FrameTooLarge(_))
    ));

    let mut over_hdr = enc[..36].to_vec();
    over_hdr[32..36].copy_from_slice(&((MAX_FRAME_BYTES + 1) as u32).to_le_bytes());
    over_hdr.extend_from_slice(&[0u8; 32]);
    assert!(matches!(
        Frame::decode(&over_hdr),
        Err(WireError::FrameTooLarge(_))
    ));

    // Truncated trailer
    assert_eq!(Frame::decode(&enc[..enc.len() - 1]), Err(WireError::Truncated));

    // 1-bit SHA-256 flip
    let mut flipped = enc.clone();
    *flipped.last_mut().unwrap() ^= 0x01;
    assert_eq!(Frame::decode(&flipped), Err(WireError::ChecksumMismatch));

    // Epoch fence, rank bounds, and duplicate sequence
    let mut acc = LinkAccounting::default();
    assert!(matches!(
        acc.fence_frame(&valid, 6, 4),
        Err(WireError::StaleEpoch { got: 5, min: 6 })
    ));
    assert!(matches!(
        acc.fence_frame(&valid, 5, 1),
        Err(WireError::RankOutOfBounds { rank: 1, world: 1 })
    ));
    acc.fence_frame(&valid, 5, 4).expect("first accepted");
    assert!(matches!(
        acc.fence_frame(&valid, 5, 4),
        Err(WireError::DuplicateSequence {
            epoch: 5,
            rank: 1,
            seq: 42
        })
    ));
}

#[test]
fn birch_cluster_graph_rejects_cycles_missing_edges_overflow_and_pins_cpu() {
    let nodes = vec![
        ClusterNode {
            id: NodeId(0),
            host: "n0".into(),
            devices: vec![DeviceKind::Cpu, DeviceKind::Gpu(0)],
            mem_bytes: 1024,
            link_bw_bps: 1000,
        },
        ClusterNode {
            id: NodeId(1),
            host: "n1".into(),
            devices: vec![DeviceKind::Cpu, DeviceKind::Gpu(0)],
            mem_bytes: 1024,
            link_bw_bps: 1000,
        },
    ];
    let st0 = StageSpec {
        id: StageId(0),
        name: "mm".into(),
        op: StageOp::MatMul,
        mem_required_bytes: 100,
        prefers_gpu: true,
        pinned_node: None,
        pinned_device: None,
    };
    let st1 = StageSpec {
        id: StageId(1),
        name: "cp".into(),
        op: StageOp::Checkpoint,
        mem_required_bytes: 100,
        prefers_gpu: true, // Checkpoint must STILL pin to CPU when unpinned!
        pinned_node: None,
        pinned_device: None,
    };

    // Valid control
    let g_ok = ClusterGraph {
        nodes: nodes.clone(),
        stages: vec![st0.clone(), st1.clone()],
        edges: vec![TensorEdge {
            src: StageId(0),
            dst: StageId(1),
            tensor_name: "w".into(),
            numel: 16,
            elem_bytes: 8,
        }],
    };
    let (pl, links) = g_ok.place_stages().expect("valid graph");
    assert_eq!(pl[0].device, DeviceKind::Gpu(0));
    assert_eq!(pl[1].device, DeviceKind::Cpu);
    assert_eq!(links.len(), 1);
    assert_eq!(links[0].bytes, 128);

    // Cycle rejected
    let g_cyc = ClusterGraph {
        nodes: nodes.clone(),
        stages: vec![st0.clone(), st1.clone()],
        edges: vec![
            TensorEdge { src: StageId(0), dst: StageId(1), tensor_name: "a".into(), numel: 1, elem_bytes: 4 },
            TensorEdge { src: StageId(1), dst: StageId(0), tensor_name: "b".into(), numel: 1, elem_bytes: 4 },
        ],
    };
    assert!(g_cyc.place_stages().is_err());

    // Missing stage edge rejected
    let g_miss = ClusterGraph {
        nodes: nodes.clone(),
        stages: vec![st0.clone()],
        edges: vec![TensorEdge {
            src: StageId(0),
            dst: StageId(99),
            tensor_name: "dangling".into(),
            numel: 1,
            elem_bytes: 4,
        }],
    };
    assert!(g_miss.place_stages().is_err());

    // Edge byte overflow rejected
    let g_ovf = ClusterGraph {
        nodes,
        stages: vec![st0, st1],
        edges: vec![TensorEdge {
            src: StageId(0),
            dst: StageId(1),
            tensor_name: "huge".into(),
            numel: u64::MAX,
            elem_bytes: 8,
        }],
    };
    assert!(g_ovf.place_stages().is_err());
}

#[test]
fn birch_snapshot_and_effect_ledger_fail_closed() {
    let snap = CheckpointSnapshot {
        step: 3,
        epoch: 2,
        weights: vec![1.0, -2.5],
        adam_m: vec![0.1, 0.2],
        adam_v: vec![0.01, 0.04],
        committed_effects: vec![EffectId {
            step: 2,
            kind: "commit".into(),
            key: "k1".into(),
        }],
    };
    let enc = snap.encode().expect("encode valid snap");
    assert_eq!(CheckpointSnapshot::decode(&enc).expect("decode valid"), snap);
    assert!(CheckpointSnapshot::decode(&enc[..20]).is_err());

    // Valid SHA-256 snapshot with huge elen (OOM bomb)
    let mut bomb = Vec::new();
    bomb.extend_from_slice(b"SLMSNP01");
    bomb.extend_from_slice(&0u64.to_le_bytes()); // step
    bomb.extend_from_slice(&1u64.to_le_bytes()); // epoch
    bomb.extend_from_slice(&0u32.to_le_bytes()); // plen
    bomb.extend_from_slice(&u32::MAX.to_le_bytes()); // elen
    let tag = slime_cluster::sha256_bytes(&bomb);
    bomb.extend_from_slice(&tag);
    assert!(CheckpointSnapshot::decode(&bomb).is_err());

    // Non-finite weight rejected on encode
    let mut bad = snap.clone();
    bad.weights[0] = f64::NAN;
    assert!(bad.encode().is_err());
    bad.weights[0] = f64::INFINITY;
    assert!(bad.encode().is_err());

    // Idempotent execute_once
    let mut ledger = EffectLedger::from_ids(snap.committed_effects);
    let mut hits = 0usize;
    let id = EffectId {
        step: 2,
        kind: "commit".into(),
        key: "k1".into(),
    };
    assert_eq!(ledger.execute_once(id.clone(), || hits += 1), EffectOutcome::AlreadyCommitted);
    assert_eq!(hits, 0);
    let id2 = EffectId {
        step: 3,
        kind: "commit".into(),
        key: "k2".into(),
    };
    assert_eq!(ledger.execute_once(id2.clone(), || hits += 1), EffectOutcome::Executed);
    assert_eq!(ledger.execute_once(id2, || hits += 1), EffectOutcome::AlreadyCommitted);
    assert_eq!(hits, 1);
}

#[test]
fn birch_collectives_reject_nonfinite_overflow_mismatch_and_empty() {
    assert!(f64_to_fixed(f64::NAN).is_err());
    assert!(f64_to_fixed(f64::INFINITY).is_err());
    assert!(f64_to_fixed(1.0e30).is_err());
    assert!(all_reduce_exact_sum_i128(&[]).is_err());
    assert!(all_reduce_exact_sum_i128(&[vec![i128::MAX], vec![1]]).is_err());
    assert!(all_reduce_exact_sum_i128(&[vec![1, 2], vec![3]]).is_err());

    // Empty inner slice in reduce_scatter_f64 MUST return Err instead of panicking in chunks_exact(0)!
    let rs_empty = reduce_scatter_f64(&[vec![], vec![]]);
    assert!(rs_empty.is_err(), "empty reduce_scatter must fail closed, not panic");

    // Overflowing finite sum in all_reduce_rank_ordered_f64 must NOT silently return NaN!
    let ovf_sum = all_reduce_rank_ordered_f64(&[vec![1.0e308], vec![1.0e308]]);
    assert!(
        ovf_sum.as_ref().is_err() || ovf_sum.unwrap()[0].is_finite(),
        "overflowing finite sum must not return Ok([NaN/Inf])"
    );

    assert!(all_gather_f64(&[vec![1.0], vec![1.0, 2.0]]).is_err());
    assert!(broadcast_f64(2, &[vec![1.0], vec![2.0]]).is_err());
}
