//! Wave 2B M04 tests for `slime-cluster`:
//! - OS CSPRNG entropy (`os_random_bytes`, `generate_session_key`, `try_fresh_session_challenge`)
//! - Multi-GPU / multi-node placement & `shard_mir_compute_graph` data-parallel sharding
//! - Authenticated `SLMCLST2` `AssignMlBatch` / `MlBatchResult` wire execution across workers.

use std::collections::BTreeSet;
use std::net::TcpListener;
use std::thread;

use slime_cluster::{
    auth::{generate_session_key, os_random_bytes, try_fresh_session_challenge},
    mir_bridge::{place_mir_compute_graph, shard_mir_compute_graph, ClusterTopology},
    sha256::sha256_hex,
    worker::{
        decode_ml_batch_request, decode_ml_batch_result, encode_ml_batch_request,
        encode_ml_batch_result, run_ml_batch_on_live_workers, serve_worker_stream_with_ml,
    },
    ClusterNode, DeviceKind, NodeId,
};
use slime_mir::graph::{
    BufferDecl, BufferHandle, BufferId, BufferLayoutKind, BufferLifetime, BufferShape,
    ComputeGraph, EdgeAccess, GraphNode, GraphOp, NodeId as MirNodeId, NumericPolicy,
    OrderingPolicy, PurityContract, StepId, TrapPolicy,
};
use slime_mir::{FuncId, Span, Type};

fn four_gpu_two_node_topology() -> ClusterTopology {
    ClusterTopology {
        nodes: vec![
            ClusterNode {
                id: NodeId(0),
                host: "node-0".to_owned(),
                devices: vec![DeviceKind::Cpu, DeviceKind::Gpu(0), DeviceKind::Gpu(1)],
                mem_bytes: 1024 * 1024 * 1024,
                link_bw_bps: 100_000_000_000,
            },
            ClusterNode {
                id: NodeId(1),
                host: "node-1".to_owned(),
                devices: vec![DeviceKind::Cpu, DeviceKind::Gpu(0), DeviceKind::Gpu(1)],
                mem_bytes: 1024 * 1024 * 1024,
                link_bw_bps: 100_000_000_000,
            },
        ],
    }
}

fn buf(name: &str, count: u64, lifetime: BufferLifetime) -> BufferDecl {
    BufferDecl {
        id: BufferId(0),
        name: name.to_owned(),
        elem_ty: Type::F32,
        shape: BufferShape::Dense1D(count),
        layout: BufferLayoutKind::Packed,
        lifetime,
        byte_capacity: None,
        span: Span::synthetic(),
    }
}

fn map_node(id: u32, name: &str, input: BufferHandle, output: BufferHandle) -> GraphNode {
    GraphNode {
        id: MirNodeId(id),
        name: name.to_owned(),
        step: StepId(0),
        op: GraphOp::Map {
            kernel: FuncId(id),
            input,
            uniforms: vec![],
        },
        inputs: vec![EdgeAccess::read(input, Span::synthetic())],
        outputs: vec![EdgeAccess::write(output, Span::synthetic())],
        after: vec![],
        shape: BufferShape::Dense1D(1024),
        layout: BufferLayoutKind::Packed,
        numeric: NumericPolicy::default(),
        ordering: OrderingPolicy::Elementwise,
        traps: TrapPolicy::default(),
        purity: PurityContract::Pure,
        lifetime: BufferLifetime::Transient,
        span: Span::synthetic(),
    }
}

#[test]
fn csprng_challenges_and_keys_are_unique_and_non_zero() {
    let mut seen_challenges = BTreeSet::new();
    for _ in 0..64 {
        // Identical rank and salt must yield completely independent CSPRNG challenges.
        let c = try_fresh_session_challenge(0, 42).expect("csprng challenge");
        assert_ne!(c, [0u8; 16]);
        assert!(seen_challenges.insert(c), "duplicate CSPRNG challenge generated");
    }
    let k1 = generate_session_key().expect("key 1").0;
    let k2 = generate_session_key().expect("key 2").0;
    assert_ne!(k1, k2);
    assert_ne!(k1, [0u8; 32]);
    let r1 = os_random_bytes::<32>().expect("rand 1");
    let r2 = os_random_bytes::<32>().expect("rand 2");
    assert_ne!(r1, r2);
}

#[test]
fn place_and_shard_mir_compute_graph_spread_across_multi_gpu_and_multi_node() {
    let topo = four_gpu_two_node_topology();

    // 4 independent pure root kernels must spread across all 4 GPUs on both nodes.
    let mut g = ComputeGraph::new("four_roots");
    for i in 0..4u32 {
        let bin = g.add_buffer(buf(&format!("in_{i}"), 256, BufferLifetime::Input));
        let bout = g.add_buffer(buf(&format!("out_{i}"), 256, BufferLifetime::Output));
        let hi = BufferHandle::new(bin, 0);
        let ho = BufferHandle::new(bout, 0);
        g.mark_input(hi);
        g.mark_output(ho);
        g.add_node(map_node(i, &format!("k_{i}"), hi, ho));
    }
    let placed = place_mir_compute_graph(&g, &topo).expect("place 4 roots");
    let distinct_gpus: BTreeSet<(NodeId, DeviceKind)> = placed
        .placements
        .iter()
        .map(|p| (p.node, p.device))
        .collect();
    assert_eq!(
        distinct_gpus.len(),
        4,
        "expected 4 distinct (node, gpu) placements, got {:?}",
        placed.placements
    );

    // Data-parallel sharding splits a single Map(1024 f32 = 4096 B) across all 4 GPUs + gather.
    let mut single = ComputeGraph::new("data_parallel");
    let bi = single.add_buffer(buf("xs", 1024, BufferLifetime::Input));
    let bo = single.add_buffer(buf("ys", 1024, BufferLifetime::Output));
    let hi = BufferHandle::new(bi, 0);
    let ho = BufferHandle::new(bo, 0);
    single.mark_input(hi);
    single.mark_output(ho);
    single.add_node(map_node(0, "big_map", hi, ho));
    let sharded = shard_mir_compute_graph(&single, &topo).expect("shard 1024 across 4 gpus");
    assert_eq!(sharded.placements.len(), 5, "4 shards + 1 gather expected");
    let shard_slots: BTreeSet<(NodeId, DeviceKind)> = sharded
        .placements
        .iter()
        .take(4)
        .map(|p| (p.node, p.device))
        .collect();
    assert_eq!(shard_slots.len(), 4, "shards must cover all 4 GPUs: {shard_slots:?}");
    assert!(sharded.inter_machine_bytes() > 0, "expected inter-machine transfer bytes");
    let transfer_sum: u64 = sharded.transfers.iter().map(|t| t.bytes).sum();
    let link_sum: u64 = sharded.links.iter().map(|l| l.bytes).sum();
    assert_eq!(transfer_sum, link_sum);
    assert_eq!(transfer_sum, 3 * 1024, "3 remote shards of 256 f32 (1024 B) send to gather");
}

#[test]
fn authenticated_ml_batch_roundtrips_over_slmclst2_workers_and_rejects_malformed() {
    let req = encode_ml_batch_request("ml_silu_scale", 3, &[2.0], &[1.0, 2.0, 3.0]).expect("enc req");
    let (k, s, u, x) = decode_ml_batch_request(&req).expect("dec req");
    assert_eq!((k.as_str(), s, u.as_slice(), x.as_slice()), ("ml_silu_scale", 3, &[2.0][..], &[1.0, 2.0, 3.0][..]));
    assert!(decode_ml_batch_request(&req[..req.len() - 1]).is_err());

    let resp = encode_ml_batch_result(&[2.0, 4.0], 6);
    assert_eq!(decode_ml_batch_result(&resp).expect("dec resp"), (vec![2.0, 4.0], 6));
    assert!(decode_ml_batch_result(&resp[..10]).is_err());

    let key = generate_session_key().expect("key");
    let key_hex = sha256_hex(&key.0);
    let master = slime_cluster::SessionKey::from_hex(&key_hex).expect("hex key");
    let mut addrs = Vec::new();
    let mut handles = Vec::new();
    for rank in 0..2u32 {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr").to_string();
        let mk = master.clone();
        handles.push(thread::spawn(move || {
            let (stream, _) = listener.accept().expect("accept");
            serve_worker_stream_with_ml(
                stream,
                rank,
                2,
                &mk,
                Some(|kernel: &str, _step: u64, uniforms: &[f32], samples: &[f32]| {
                    assert_eq!(kernel, "scale_x");
                    let sc = uniforms[0];
                    let out: Vec<f32> = samples.iter().map(|&v| v * sc).collect();
                    let sum: i128 = out.iter().map(|&v| slime_cluster::f64_to_fixed(f64::from(v)).expect("fixed")).sum();
                    Ok((out, sum))
                }),
            )
        }));
        addrs.push(addr);
    }
    let res = run_ml_batch_on_live_workers(&addrs, &key_hex, "scale_x", &[3.0], &[1.0, 2.0, 3.0, 4.0, 5.0])
        .expect("run ml batch");
    for h in handles {
        h.join().expect("join").expect("worker ok");
    }
    assert_eq!(res.outputs, vec![3.0, 6.0, 9.0, 12.0, 15.0]);
    assert!(res.bytes_tx > 0 && res.bytes_rx > 0);
    assert!(
        run_ml_batch_on_live_workers(&addrs, &key_hex, "scale_x", &[3.0], &[1.0]).is_err(),
        "batch smaller than worker count must fail closed"
    );
}
