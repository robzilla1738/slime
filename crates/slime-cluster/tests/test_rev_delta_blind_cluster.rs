//! Blind independent adversarial tests for `wave2b-cli-cluster` M04 (`slime-cluster`).

use std::collections::BTreeSet;
use std::net::TcpListener;
use std::thread;

use slime_cluster::auth::{generate_session_key, os_random_bytes, try_fresh_session_challenge};
use slime_cluster::collectives::f64_to_fixed;
use slime_cluster::sha256::{sha256_f32_le, sha256_hex};
use slime_cluster::worker::{
    decode_ml_batch_request, decode_ml_batch_result, encode_ml_batch_request,
    encode_ml_batch_result, run_ml_batch_on_live_workers, serve_worker_stream_with_ml,
};
use slime_cluster::{
    shard_mir_compute_graph, ClusterNode, ClusterTopology, DeviceKind, NodeId,
};
use slime_mir::graph::{
    BufferDecl, BufferHandle, BufferLayoutKind, BufferLifetime, BufferShape, ComputeGraph,
    EdgeAccess, GraphNode, GraphOp, NumericPolicy, OrderingPolicy, PurityContract, StepId,
    TrapPolicy,
};
use slime_mir::{FuncId, Span as MirSpan, Type};

fn make_map_graph(n: u64) -> ComputeGraph {
    let span = MirSpan::synthetic();
    let mut g = ComputeGraph::new("blind_map");
    let b_in = g.add_buffer(BufferDecl {
        id: slime_mir::graph::BufferId(0),
        name: "in_buf".to_owned(),
        elem_ty: Type::F32,
        shape: BufferShape::Dense1D(n),
        layout: BufferLayoutKind::Packed,
        lifetime: BufferLifetime::Input,
        byte_capacity: None,
        span,
    });
    let b_out = g.add_buffer(BufferDecl {
        id: slime_mir::graph::BufferId(0),
        name: "out_buf".to_owned(),
        elem_ty: Type::F32,
        shape: BufferShape::Dense1D(n),
        layout: BufferLayoutKind::Packed,
        lifetime: BufferLifetime::Output,
        byte_capacity: None,
        span,
    });
    let h_in = BufferHandle::new(b_in, 0);
    let h_out = BufferHandle::new(b_out, 0);
    g.mark_input(h_in);
    g.mark_output(h_out);
    g.add_node(GraphNode {
        id: slime_mir::graph::NodeId(0),
        name: "map_op".to_owned(),
        step: StepId(0),
        op: GraphOp::Map {
            kernel: FuncId(0),
            input: h_in,
            uniforms: vec![],
        },
        inputs: vec![EdgeAccess::read(h_in, span)],
        outputs: vec![EdgeAccess::write(h_out, span)],
        after: vec![],
        shape: BufferShape::Dense1D(n),
        layout: BufferLayoutKind::Packed,
        numeric: NumericPolicy::default(),
        ordering: OrderingPolicy::Elementwise,
        traps: TrapPolicy::default(),
        purity: PurityContract::Pure,
        lifetime: BufferLifetime::Output,
        span,
    });
    g
}

#[test]
fn blind_m04_csprng_uniqueness_and_nonzero() {
    let mut seen_bytes = BTreeSet::new();
    let mut seen_keys = BTreeSet::new();
    let mut seen_nonces = BTreeSet::new();
    for _ in 0..64 {
        let r = os_random_bytes::<32>().expect("os_random_bytes");
        assert_ne!(r, [0u8; 32], "CSPRNG returned all zeros");
        assert!(seen_bytes.insert(r), "CSPRNG collision");
        let k = generate_session_key().expect("generate_session_key");
        assert!(seen_keys.insert(k.0), "session key collision");
        let n = try_fresh_session_challenge(0, 0).expect("challenge");
        assert!(seen_nonces.insert(n), "nonce collision for identical rank/salt");
    }
}

#[test]
fn blind_m04_ml_wire_codec_strict_bounds() {
    assert!(encode_ml_batch_request("", 0, &[], &[]).is_err());
    assert!(encode_ml_batch_request(&"a".repeat(256), 0, &[], &[]).is_err());
    let mut req = encode_ml_batch_request("silu", 7, &[1.5], &[2.0, -3.0]).expect("encode req");
    let (k, step, u, s) = decode_ml_batch_request(&req).expect("decode req");
    assert_eq!((k.as_str(), step, u, s), ("silu", 7, vec![1.5], vec![2.0, -3.0]));
    req.push(0);
    assert!(decode_ml_batch_request(&req).is_err(), "trailing bytes must fail");
    req.pop();
    req.pop();
    assert!(decode_ml_batch_request(&req).is_err(), "truncated req must fail");

    let mut resp = encode_ml_batch_result(&[1.0, 2.0], 42);
    let (vals, sum) = decode_ml_batch_result(&resp).expect("decode resp");
    assert_eq!((vals, sum), (vec![1.0, 2.0], 42));
    resp.push(0);
    assert!(decode_ml_batch_result(&resp).is_err(), "trailing byte on result must fail");
    assert!(decode_ml_batch_result(&[0u8; 10]).is_err(), "truncated result must fail");
}

#[test]
fn blind_m04_shard_graph_edge_cases() {
    let g10 = make_map_graph(10);

    // 0 devices
    let empty_topo = ClusterTopology { nodes: vec![] };
    assert!(shard_mir_compute_graph(&g10, &empty_topo).is_err());

    // 1 node, 1 device -> unsharded
    let single = ClusterTopology {
        nodes: vec![ClusterNode {
            id: NodeId(0),
            host: "n0".to_owned(),
            devices: vec![DeviceKind::Gpu(0)],
            mem_bytes: 1_048_576,
            link_bw_bps: 10_000,
        }],
    };
    let s1 = shard_mir_compute_graph(&g10, &single).expect("single node");
    assert_eq!(s1.placements.len(), 1);

    // 2 nodes x 2 GPUs, uneven 10 elements -> 4 shards (3,3,2,2) + 1 gather = 5 stages
    let multi = ClusterTopology {
        nodes: vec![
            ClusterNode {
                id: NodeId(0),
                host: "n0".to_owned(),
                devices: vec![DeviceKind::Cpu, DeviceKind::Gpu(0), DeviceKind::Gpu(1)],
                mem_bytes: 1_048_576,
                link_bw_bps: 10_000,
            },
            ClusterNode {
                id: NodeId(1),
                host: "n1".to_owned(),
                devices: vec![DeviceKind::Cpu, DeviceKind::Gpu(0), DeviceKind::Gpu(1)],
                mem_bytes: 1_048_576,
                link_bw_bps: 10_000,
            },
        ],
    };
    let sm = shard_mir_compute_graph(&g10, &multi).expect("multi gpu shard");
    assert_eq!(sm.placements.len(), 5, "expected 4 shards + 1 gather");
    let shard_mem: Vec<u64> = sm
        .annotations
        .iter()
        .filter(|s| s.name.contains("_shard_"))
        .map(|s| s.mem_bytes)
        .collect();
    assert_eq!(shard_mem, vec![12, 12, 8, 8], "uneven 10 f32s across 4 GPUs => 3,3,2,2 * 4B");

    // Tiny buffer (count=2 < 4 GPU slots) -> unsharded
    let g2 = make_map_graph(2);
    let st = shard_mir_compute_graph(&g2, &multi).expect("tiny unsharded");
    assert_eq!(st.placements.len(), 1);
}

#[test]
fn blind_m04_live_uneven_ml_workers_and_error_bounds() {
    let key = generate_session_key().expect("key");
    let key_hex = sha256_hex(&key.0);
    assert!(run_ml_batch_on_live_workers(&[], &key_hex, "f", &[], &[1.0]).is_err());
    assert!(
        run_ml_batch_on_live_workers(&["127.0.0.1:1".to_owned(), "127.0.0.1:2".to_owned()], &key_hex, "f", &[], &[1.0]).is_err(),
        "samples.len() < peers.len() must fail"
    );

    let key_obj = slime_cluster::SessionKey::from_hex(&key_hex).expect("from_hex");
    let mut addrs = Vec::new();
    let mut handles = Vec::new();
    for rank in 0..2u32 {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr").to_string();
        let k = key_obj.clone();
        handles.push(thread::spawn(move || {
            let (stream, _) = listener.accept().expect("accept");
            serve_worker_stream_with_ml(
                stream,
                rank,
                2,
                &k,
                Some(|_kern: &str, _step: u64, u: &[f32], s: &[f32]| -> Result<(Vec<f32>, i128), String> {
                    let scale = u[0];
                    let out: Vec<f32> = s.iter().map(|x| x * scale + 1.0).collect();
                    let mut sum = 0i128;
                    for &y in &out {
                        sum += f64_to_fixed(f64::from(y))?;
                    }
                    Ok((out, sum))
                }),
            )
            .expect("serve worker");
        }));
        addrs.push(addr);
    }

    let inputs = [1.0f32, 2.0, 3.0, 4.0, 5.0];
    let res = run_ml_batch_on_live_workers(&addrs, &key_hex, "affine", &[2.5], &inputs).expect("run live");
    for h in handles {
        h.join().expect("join");
    }
    let expected: Vec<f32> = inputs.iter().map(|x| x * 2.5 + 1.0).collect();
    assert_eq!(res.outputs, expected);
    assert_eq!(res.outputs_sha256, sha256_hex(&sha256_f32_le(&expected)));
    let exp_sum: i128 = expected.iter().map(|&y| f64_to_fixed(f64::from(y)).expect("fixed")).sum();
    assert_eq!(res.exact_sum_i128, exp_sum);
}
