//! End-to-end Wave 3E integration tests bridging real `slime_mir::graph::ComputeGraph`
//! compiled from Slime source into `slime-cluster` placement, link-byte accounting,
//! effect-boundary tagging, and live authenticated `SLMCLST2` fault-recovery execution.

use std::path::PathBuf;

use slime_cluster::text_model::{run_cluster_training_with_auth, run_cluster_training_with_faults};
use slime_cluster::{
    place_mir_compute_graph, ClusterError, ClusterNode, ClusterTopology, DeviceKind,
    MirPurityTag, NodeId, TrainClusterConfig,
};
use slime_diagnostics::FileId;
use slime_mir::graph::{
    BufferDecl, BufferHandle, BufferLayoutKind, BufferLifetime, BufferShape, BufferValue,
    ComputeGraph, EdgeAccess, GraphNode, GraphOp, NumericPolicy, OrderingPolicy, PurityContract,
    ScanReduceOp, StepId, TrapPolicy,
};
use slime_mir::{Span as MirSpan, Type};
use slime_syntax::Edition;

fn worker_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_slime-cluster-worker"))
}

fn compile_mir(src: &str) -> slime_mir::Module {
    let parsed = slime_syntax::parse_with_edition(FileId(0), src, Edition::V05);
    assert!(!parsed.diagnostics.has_errors(), "{:?}", parsed.diagnostics);
    let hir = slime_hir::lower_module(slime_hir::ModuleId(0), &parsed.module);
    assert!(!hir.diagnostics.has_errors(), "{:?}", hir.diagnostics);
    let check = slime_check::check_module(&hir);
    assert!(!check.diagnostics.has_errors(), "{:?}", check.diagnostics);
    slime_lower::lower_to_mir("w3e_cluster", &hir, &check).expect("MIR lowering")
}

fn two_machine_topology() -> ClusterTopology {
    ClusterTopology {
        nodes: vec![
            ClusterNode {
                id: NodeId(0),
                host: "node-a".to_owned(),
                devices: vec![DeviceKind::Cpu, DeviceKind::Gpu(0)],
                mem_bytes: 1_048_576,
                link_bw_bps: 10_000_000_000,
            },
            ClusterNode {
                id: NodeId(1),
                host: "node-b".to_owned(),
                devices: vec![DeviceKind::Cpu, DeviceKind::Gpu(0)],
                mem_bytes: 1_048_576,
                link_bw_bps: 10_000_000_000,
            },
        ],
    }
}

fn build_sample_graph(mir: &slime_mir::Module) -> ComputeGraph {
    let span = MirSpan::synthetic();
    let kernel_id = mir.func_by_name("scale_add").expect("scale_add fn").id;
    let mut g = ComputeGraph::new("w3e_mir_pipeline");

    let b_in = g.add_buffer(BufferDecl {
        id: slime_mir::graph::BufferId(0),
        name: "input_vals".to_owned(),
        elem_ty: Type::F32,
        shape: BufferShape::Dense1D(128),
        layout: BufferLayoutKind::Packed,
        lifetime: BufferLifetime::Input,
        byte_capacity: None,
        span,
    });
    let b_mid = g.add_buffer(BufferDecl {
        id: slime_mir::graph::BufferId(0),
        name: "scaled_vals".to_owned(),
        elem_ty: Type::F32,
        shape: BufferShape::Dense1D(128),
        layout: BufferLayoutKind::Packed,
        lifetime: BufferLifetime::Transient,
        byte_capacity: None,
        span,
    });
    let b_sum = g.add_buffer(BufferDecl {
        id: slime_mir::graph::BufferId(0),
        name: "reduced_sum".to_owned(),
        elem_ty: Type::F32,
        shape: BufferShape::Scalar,
        layout: BufferLayoutKind::Packed,
        lifetime: BufferLifetime::Transient,
        byte_capacity: None,
        span,
    });
    let b_out = g.add_buffer(BufferDecl {
        id: slime_mir::graph::BufferId(0),
        name: "commit_ack".to_owned(),
        elem_ty: Type::F32,
        shape: BufferShape::Scalar,
        layout: BufferLayoutKind::Packed,
        lifetime: BufferLifetime::Output,
        byte_capacity: None,
        span,
    });

    let h_in = BufferHandle::new(b_in, 0);
    let h_mid = BufferHandle::new(b_mid, 0);
    let h_sum = BufferHandle::new(b_sum, 0);
    let h_out = BufferHandle::new(b_out, 0);
    g.mark_input(h_in);
    g.mark_output(h_out);

    g.add_node(GraphNode {
        id: slime_mir::graph::NodeId(0),
        name: "map_scale".to_owned(),
        step: StepId(0),
        op: GraphOp::Map {
            kernel: kernel_id,
            input: h_in,
            uniforms: vec![],
        },
        inputs: vec![EdgeAccess::read(h_in, span)],
        outputs: vec![EdgeAccess::write(h_mid, span)],
        after: vec![],
        shape: BufferShape::Dense1D(128),
        layout: BufferLayoutKind::Packed,
        numeric: NumericPolicy::default(),
        ordering: OrderingPolicy::Elementwise,
        traps: TrapPolicy::default(),
        purity: PurityContract::Pure,
        lifetime: BufferLifetime::Transient,
        span,
    });
    g.add_node(GraphNode {
        id: slime_mir::graph::NodeId(0),
        name: "reduce_sum".to_owned(),
        step: StepId(0),
        op: GraphOp::Reduce {
            input: h_mid,
            op: ScanReduceOp::Add,
            identity: BufferValue::F32(0.0),
        },
        inputs: vec![EdgeAccess::read(h_mid, span)],
        outputs: vec![EdgeAccess::write(h_sum, span)],
        after: vec![],
        shape: BufferShape::Scalar,
        layout: BufferLayoutKind::Packed,
        numeric: NumericPolicy::default(),
        ordering: OrderingPolicy::Associative,
        traps: TrapPolicy::default(),
        purity: PurityContract::Pure,
        lifetime: BufferLifetime::Transient,
        span,
    });
    g.add_node(GraphNode {
        id: slime_mir::graph::NodeId(0),
        name: "commit_store".to_owned(),
        step: StepId(0),
        op: GraphOp::Reduce {
            input: h_sum,
            op: ScanReduceOp::Add,
            identity: BufferValue::F32(0.0),
        },
        inputs: vec![EdgeAccess::read(h_sum, span)],
        outputs: vec![EdgeAccess::write(h_out, span)],
        after: vec![],
        shape: BufferShape::Scalar,
        layout: BufferLayoutKind::Packed,
        numeric: NumericPolicy::default(),
        ordering: OrderingPolicy::Deterministic,
        traps: TrapPolicy::default(),
        purity: PurityContract::ImpureEffect {
            capability: "Store".to_owned(),
            origin_package: None,
            span,
        },
        lifetime: BufferLifetime::Output,
        span,
    });
    g
}

#[test]
fn mir_compute_graph_places_and_executes_authenticated_fault_recovery() {
    let mir = compile_mir("pub fn scale_add(x: f32) -> f32 { x * 2.0f32 + 1.0f32 }\n");
    let graph = build_sample_graph(&mir);
    // Validate pure MIR compute subgraph before attaching the host Store effect boundary.
    let mut pure_graph = graph.clone();
    pure_graph.nodes.pop();
    pure_graph.final_outputs.clear();
    pure_graph.buffers[2].lifetime = BufferLifetime::Output;
    pure_graph.nodes[1].lifetime = BufferLifetime::Output;
    pure_graph.mark_output(BufferHandle::new(slime_mir::graph::BufferId(2), 0));
    slime_mir::graph::validate_compute_graph(&pure_graph, &mir)
        .expect("pure MIR subgraph must validate");
    assert!(
        slime_mir::graph::validate_compute_graph(&graph, &mir)
            .expect_err("impure Store node must fail validate_compute_graph")
            .iter()
            .any(|d| d.code == "E_GRAPH_EFFECT"),
        "validate_compute_graph must reject impure Store node"
    );

    let placement = place_mir_compute_graph(&graph, &two_machine_topology())
        .expect("placement across heterogeneous cluster must succeed");
    assert_eq!(placement.placements.len(), 3);
    assert_eq!(placement.placements[0].device, DeviceKind::Gpu(0));
    assert_eq!(placement.placements[1].device, DeviceKind::Gpu(0));
    assert_eq!(placement.placements[2].device, DeviceKind::Cpu);
    assert!(placement.has_side_effect_boundaries());
    assert!(placement.annotations[0].replay_safe && placement.annotations[0].idempotent);
    assert!(placement.annotations[1].replay_safe && placement.annotations[1].idempotent);
    assert!(!placement.annotations[2].replay_safe && !placement.annotations[2].idempotent);
    assert_eq!(
        placement.annotations[2].purity,
        MirPurityTag::ImpureEffect {
            capability: "Store".to_owned()
        }
    );
    // Transfer from reduce_sum (Gpu(0)) to commit_store (Cpu) carries 1 f32 = 4 bytes.
    assert!(
        placement
            .transfers
            .iter()
            .any(|t| t.buffer_name == "reduced_sum" && t.bytes == 4 && t.cross_device),
        "expected cross-device reduced_sum transfer: {:?}",
        placement.transfers
    );

    // Execute live authenticated SLMCLST2 distributed training: 1 worker vs 2 workers + kill/recover.
    let key_hex = "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";
    let base_cfg = TrainClusterConfig {
        seed: 2026,
        steps: 60,
        total_batch: 8,
        world_size: 1,
        lr: 0.08,
        extra_iters: 1,
        kill_steps: vec![],
    };
    let single = run_cluster_training_with_auth(&worker_bin(), "127.0.0.1:0", &[], key_hex, &base_cfg)
        .expect("single-worker run");
    let auth_cfg = TrainClusterConfig {
        world_size: 2,
        kill_steps: vec![],
        ..base_cfg.clone()
    };
    let auth_dist =
        run_cluster_training_with_auth(&worker_bin(), "127.0.0.1:0", &[], key_hex, &auth_cfg)
            .expect("2-worker SLMCLST2 run");
    assert_eq!(auth_dist.weights_sha256, single.weights_sha256);
    assert_eq!(auth_dist.effect_executions, auth_dist.unique_effects_committed);
    assert!(auth_dist.bytes_tx > 0 && auth_dist.bytes_rx > 0);

    let fault_cfg = TrainClusterConfig {
        world_size: 2,
        kill_steps: vec![20],
        ..base_cfg
    };
    let snap_dir =
        std::env::temp_dir().join(format!("slime_w3e_cluster_{}", std::process::id()));
    let _ = std::fs::create_dir_all(&snap_dir);
    let snap_path = snap_dir.join("ckpt.slmsnp");
    let dist = run_cluster_training_with_faults(&worker_bin(), &snap_path, &fault_cfg)
        .expect("2-worker fault-recovery run");
    let _ = std::fs::remove_dir_all(&snap_dir);
    assert_eq!(dist.weights_sha256, single.weights_sha256);
    assert!(dist.recoveries >= 1, "expected worker kill recovery: {dist:?}");
    assert_eq!(dist.effect_executions, dist.unique_effects_committed);
    assert!(dist.bytes_tx > 0 && dist.bytes_rx > 0);
}

#[test]
fn mir_compute_graph_rejects_unplaceable_and_invalid_graphs_fail_closed() {
    let mir = compile_mir("pub fn scale_add(x: f32) -> f32 { x * 2.0f32 + 1.0f32 }\n");
    let valid_graph = build_sample_graph(&mir);
    let topo = two_machine_topology();
    let span = MirSpan::synthetic();

    assert_eq!(
        place_mir_compute_graph(&valid_graph, &ClusterTopology::default()).expect_err("empty cluster"),
        ClusterError::EmptyCluster
    );
    assert_eq!(
        place_mir_compute_graph(&ComputeGraph::new("empty"), &topo).expect_err("empty graph"),
        ClusterError::EmptyGraph
    );

    // Unbounded Dynamic1D buffer must fail closed.
    let mut unbounded = valid_graph.clone();
    unbounded.buffers[0].shape = BufferShape::Dynamic1D { max_len: None };
    assert!(matches!(
        place_mir_compute_graph(&unbounded, &topo),
        Err(ClusterError::UnsupportedShape { .. })
    ));

    // ImpureEffect on GPU-only cluster must fail closed.
    let gpu_only = ClusterTopology {
        nodes: vec![ClusterNode {
            id: NodeId(0),
            host: "gpu-only".to_owned(),
            devices: vec![DeviceKind::Gpu(0)],
            mem_bytes: 1_048_576,
            link_bw_bps: 10_000_000_000,
        }],
    };
    assert!(matches!(
        place_mir_compute_graph(&valid_graph, &gpu_only),
        Err(ClusterError::NoCompatibleDevice { .. })
    ));

    // RenderConsumer on CPU-only cluster must fail closed (no silent CPU fallback).
    let mut render = valid_graph.clone();
    render.nodes[0].op = GraphOp::RenderConsumer {
        vertex: mir.func_by_name("scale_add").expect("fn").id,
        fragment: mir.func_by_name("scale_add").expect("fn").id,
        vertices: BufferHandle::new(slime_mir::graph::BufferId(0), 0),
        uniforms: vec![],
        width: 64,
        height: 64,
    };
    let cpu_only = ClusterTopology {
        nodes: vec![ClusterNode {
            id: NodeId(0),
            host: "cpu-only".to_owned(),
            devices: vec![DeviceKind::Cpu],
            mem_bytes: 1_048_576,
            link_bw_bps: 10_000_000_000,
        }],
    };
    assert!(matches!(
        place_mir_compute_graph(&render, &cpu_only),
        Err(ClusterError::NoCompatibleDevice { .. })
    ));

    // Missing buffer reference and insufficient memory must fail closed.
    let mut missing_buf = valid_graph.clone();
    missing_buf.nodes[0].inputs[0].buffer = BufferHandle::new(slime_mir::graph::BufferId(99), 0);
    assert!(matches!(
        place_mir_compute_graph(&missing_buf, &topo),
        Err(ClusterError::MissingBuffer(_))
    ));

    let tiny = ClusterTopology {
        nodes: vec![ClusterNode {
            id: NodeId(0),
            host: "tiny".to_owned(),
            devices: vec![DeviceKind::Cpu, DeviceKind::Gpu(0)],
            mem_bytes: 16,
            link_bw_bps: 1_000_000,
        }],
    };
    assert!(matches!(
        place_mir_compute_graph(&valid_graph, &tiny),
        Err(ClusterError::PlacementFailed(_))
    ));

    let mut bad_after = valid_graph.clone();
    bad_after.nodes[0].after.push(slime_mir::graph::NodeId(42));
    assert!(matches!(
        place_mir_compute_graph(&bad_after, &topo),
        Err(ClusterError::MissingNode(_))
    ));

    // Self-cycle and 2-node cycle through `after` ordering must fail closed.
    let mut self_after = valid_graph.clone();
    let self_id = self_after.nodes[0].id;
    self_after.nodes[0].after.push(self_id);
    assert!(matches!(
        place_mir_compute_graph(&self_after, &topo),
        Err(ClusterError::PlacementFailed(msg)) if msg.contains("E_GRAPH_CYCLE")
    ));

    let mut after_cycle = valid_graph.clone();
    let n0_id = after_cycle.nodes[0].id;
    let n1_id = after_cycle.nodes[1].id;
    after_cycle.nodes[0].after.push(n1_id);
    after_cycle.nodes[1].after.push(n0_id);
    assert!(matches!(
        place_mir_compute_graph(&after_cycle, &topo),
        Err(ClusterError::PlacementFailed(msg)) if msg.contains("E_GRAPH_CYCLE")
    ));

    // Valid redundant `after` ordering alongside a buffer edge must succeed without double-counting bytes.
    let mut redundant_after = valid_graph.clone();
    redundant_after.nodes[2].after.push(n1_id);
    let placed_redundant =
        place_mir_compute_graph(&redundant_after, &topo).expect("acyclic after edge must succeed");
    assert_eq!(
        placed_redundant
            .transfers
            .iter()
            .filter(|t| t.buffer_name == "reduced_sum")
            .map(|t| t.bytes)
            .sum::<u64>(),
        4
    );

    // Duplicate MirNodeId must fail closed.
    let mut dup_node = valid_graph.clone();
    dup_node.nodes[1].id = dup_node.nodes[0].id;
    assert_eq!(
        place_mir_compute_graph(&dup_node, &topo).expect_err("duplicate node id"),
        ClusterError::DuplicateNode(dup_node.nodes[0].id)
    );

    // Duplicate output BufferHandle across distinct nodes must fail closed.
    let mut dup_producer = valid_graph.clone();
    let shared_buf = dup_producer.nodes[0].outputs[0].buffer;
    dup_producer.nodes[1].outputs[0].buffer = shared_buf;
    assert_eq!(
        place_mir_compute_graph(&dup_producer, &topo).expect_err("duplicate producer"),
        ClusterError::DuplicateProducer(shared_buf)
    );

    // Unaligned byte_capacity on leaf output and external input must fail closed.
    let mut unaligned_input = valid_graph.clone();
    unaligned_input.buffers[0].byte_capacity = Some(5);
    assert!(matches!(
        place_mir_compute_graph(&unaligned_input, &topo),
        Err(ClusterError::UnsupportedShape { .. })
    ));
    let mut unaligned_leaf = valid_graph.clone();
    unaligned_leaf.buffers[3].byte_capacity = Some(6);
    assert!(matches!(
        place_mir_compute_graph(&unaligned_leaf, &topo),
        Err(ClusterError::UnsupportedShape { .. })
    ));

    // RenderConsumer pins to the actual exposed GPU ID (Gpu(1)) when Gpu(0) is absent.
    let gpu1_cluster = ClusterTopology {
        nodes: vec![ClusterNode {
            id: NodeId(0),
            host: "gpu1-host".to_owned(),
            devices: vec![DeviceKind::Cpu, DeviceKind::Gpu(1)],
            mem_bytes: 1_048_576,
            link_bw_bps: 10_000_000_000,
        }],
    };
    let placed_gpu1 =
        place_mir_compute_graph(&render, &gpu1_cluster).expect("render on Gpu(1) must succeed");
    assert_eq!(placed_gpu1.placements[0].device, DeviceKind::Gpu(1));
    let _ = span;
}
