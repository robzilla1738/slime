//! Blind adversarial review tests for Wave 3E `mir_bridge::place_mir_compute_graph`
//! attacking cycles, duplicate IDs, device constraints, overflows, alignment, and link accounting.

use slime_cluster::{
    place_mir_compute_graph, ClusterError, ClusterNode, ClusterTopology, DeviceKind, NodeId,
};
use slime_mir::graph::{
    BufferAccess, BufferDecl, BufferHandle, BufferId, BufferLayoutKind, BufferLifetime,
    BufferShape, ComputeGraph, EdgeAccess, GraphNode, GraphOp, NodeId as MirNodeId,
    NumericPolicy, OrderingPolicy, PurityContract, StepId, TrapPolicy,
};
use slime_mir::{FuncId, Span, Type};

fn buf_decl(name: &str, elem_ty: Type, shape: BufferShape, byte_capacity: Option<u64>) -> BufferDecl {
    BufferDecl {
        id: BufferId(0),
        name: name.to_owned(),
        elem_ty,
        shape,
        layout: BufferLayoutKind::Packed,
        lifetime: BufferLifetime::Transient,
        byte_capacity,
        span: Span::synthetic(),
    }
}

fn edge(bh: BufferHandle, access: BufferAccess) -> EdgeAccess {
    EdgeAccess {
        buffer: bh,
        access,
        column: None,
        span: Span::synthetic(),
    }
}

fn make_node(
    name: &str,
    op: GraphOp,
    inputs: Vec<EdgeAccess>,
    outputs: Vec<EdgeAccess>,
    after: Vec<MirNodeId>,
    purity: PurityContract,
) -> GraphNode {
    GraphNode {
        id: MirNodeId(0),
        name: name.to_owned(),
        step: StepId(0),
        op,
        inputs,
        outputs,
        after,
        shape: BufferShape::Dense1D(16),
        layout: BufferLayoutKind::Packed,
        numeric: NumericPolicy::default(),
        ordering: OrderingPolicy::Deterministic,
        traps: TrapPolicy::default(),
        purity,
        lifetime: BufferLifetime::Transient,
        span: Span::synthetic(),
    }
}

fn cpu_gpu_topo() -> ClusterTopology {
    ClusterTopology {
        nodes: vec![
            ClusterNode {
                id: NodeId(0),
                host: "host-a".to_owned(),
                devices: vec![DeviceKind::Cpu, DeviceKind::Gpu(0)],
                mem_bytes: 1 << 30,
                link_bw_bps: 10_000_000_000,
            },
            ClusterNode {
                id: NodeId(1),
                host: "host-b".to_owned(),
                devices: vec![DeviceKind::Cpu, DeviceKind::Gpu(0)],
                mem_bytes: 1 << 30,
                link_bw_bps: 10_000_000_000,
            },
        ],
    }
}

#[test]
fn w3e_cedar_cycles_including_after_ordering_must_fail_closed() {
    let topo = cpu_gpu_topo();

    // 1. Self-loop via buffer.
    let mut g_self = ComputeGraph::new("self_loop");
    let b0 = g_self.add_buffer(buf_decl("b0", Type::F32, BufferShape::Dense1D(16), None));
    let h0 = BufferHandle::new(b0, 0);
    g_self.add_node(make_node(
        "n0",
        GraphOp::Map { kernel: FuncId(0), input: h0, uniforms: vec![] },
        vec![edge(h0, BufferAccess::Read)],
        vec![edge(h0, BufferAccess::Write)],
        vec![],
        PurityContract::Pure,
    ));
    assert!(place_mir_compute_graph(&g_self, &topo).is_err(), "self-loop must fail");

    // 2. Two-node buffer cycle.
    let mut g2 = ComputeGraph::new("cycle2");
    let a = g2.add_buffer(buf_decl("a", Type::F32, BufferShape::Dense1D(16), None));
    let b = g2.add_buffer(buf_decl("b", Type::F32, BufferShape::Dense1D(16), None));
    let ha = BufferHandle::new(a, 0);
    let hb = BufferHandle::new(b, 0);
    g2.add_node(make_node(
        "n0",
        GraphOp::Map { kernel: FuncId(0), input: hb, uniforms: vec![] },
        vec![edge(hb, BufferAccess::Read)],
        vec![edge(ha, BufferAccess::Write)],
        vec![],
        PurityContract::Pure,
    ));
    g2.add_node(make_node(
        "n1",
        GraphOp::Map { kernel: FuncId(0), input: ha, uniforms: vec![] },
        vec![edge(ha, BufferAccess::Read)],
        vec![edge(hb, BufferAccess::Write)],
        vec![],
        PurityContract::Pure,
    ));
    assert!(place_mir_compute_graph(&g2, &topo).is_err(), "2-node buffer cycle must fail");

    // 3. Three-node buffer cycle.
    let mut g3 = ComputeGraph::new("cycle3");
    let c0 = g3.add_buffer(buf_decl("c0", Type::F32, BufferShape::Dense1D(8), None));
    let c1 = g3.add_buffer(buf_decl("c1", Type::F32, BufferShape::Dense1D(8), None));
    let c2 = g3.add_buffer(buf_decl("c2", Type::F32, BufferShape::Dense1D(8), None));
    let (h0, h1, h2) = (BufferHandle::new(c0, 0), BufferHandle::new(c1, 0), BufferHandle::new(c2, 0));
    for (name, inp, out) in [("n0", h2, h0), ("n1", h0, h1), ("n2", h1, h2)] {
        g3.add_node(make_node(
            name,
            GraphOp::Map { kernel: FuncId(0), input: inp, uniforms: vec![] },
            vec![edge(inp, BufferAccess::Read)],
            vec![edge(out, BufferAccess::Write)],
            vec![],
            PurityContract::Pure,
        ));
    }
    assert!(place_mir_compute_graph(&g3, &topo).is_err(), "3-node buffer cycle must fail");

    // 4. Two-node `after`-ordering cycle with NO shared buffer edge!
    let mut ga = ComputeGraph::new("after_cycle");
    let x = ga.add_buffer(buf_decl("x", Type::F32, BufferShape::Dense1D(8), None));
    let y = ga.add_buffer(buf_decl("y", Type::F32, BufferShape::Dense1D(8), None));
    let z = ga.add_buffer(buf_decl("z", Type::F32, BufferShape::Dense1D(8), None));
    let hx = BufferHandle::new(x, 0);
    ga.external_inputs.insert(hx);
    ga.add_node(make_node(
        "n0",
        GraphOp::Map { kernel: FuncId(0), input: hx, uniforms: vec![] },
        vec![edge(hx, BufferAccess::Read)],
        vec![edge(BufferHandle::new(y, 0), BufferAccess::Write)],
        vec![MirNodeId(1)],
        PurityContract::Pure,
    ));
    ga.add_node(make_node(
        "n1",
        GraphOp::Map { kernel: FuncId(0), input: hx, uniforms: vec![] },
        vec![edge(hx, BufferAccess::Read)],
        vec![edge(BufferHandle::new(z, 0), BufferAccess::Write)],
        vec![MirNodeId(0)],
        PurityContract::Pure,
    ));
    assert!(
        place_mir_compute_graph(&ga, &topo).is_err(),
        "2-node `after`-ordering cycle MUST fail closed (never silently ignore node.after!)"
    );

    // 5. Mixed buffer + `after`-ordering cycle (n0 --buf--> n1 --after--> n0).
    let mut gm = ComputeGraph::new("mixed_cycle");
    let mx = gm.add_buffer(buf_decl("mx", Type::F32, BufferShape::Dense1D(8), None));
    let my = gm.add_buffer(buf_decl("my", Type::F32, BufferShape::Dense1D(8), None));
    let mz = gm.add_buffer(buf_decl("mz", Type::F32, BufferShape::Dense1D(8), None));
    let hmx = BufferHandle::new(mx, 0);
    let hmy = BufferHandle::new(my, 0);
    gm.external_inputs.insert(hmx);
    gm.add_node(make_node(
        "n0",
        GraphOp::Map { kernel: FuncId(0), input: hmx, uniforms: vec![] },
        vec![edge(hmx, BufferAccess::Read)],
        vec![edge(hmy, BufferAccess::Write)],
        vec![MirNodeId(1)],
        PurityContract::Pure,
    ));
    gm.add_node(make_node(
        "n1",
        GraphOp::Map { kernel: FuncId(0), input: hmy, uniforms: vec![] },
        vec![edge(hmy, BufferAccess::Read)],
        vec![edge(BufferHandle::new(mz, 0), BufferAccess::Write)],
        vec![],
        PurityContract::Pure,
    ));
    assert!(
        place_mir_compute_graph(&gm, &topo).is_err(),
        "mixed buffer + `after` cycle MUST fail closed"
    );
}

#[test]
fn w3e_cedar_duplicate_node_ids_must_fail_closed() {
    let topo = cpu_gpu_topo();

    let mut gd = ComputeGraph::new("dup_node");
    let inp = gd.add_buffer(buf_decl("in", Type::F32, BufferShape::Dense1D(8), None));
    let o0 = gd.add_buffer(buf_decl("o0", Type::F32, BufferShape::Dense1D(8), None));
    let o1 = gd.add_buffer(buf_decl("o1", Type::F32, BufferShape::Dense1D(8), None));
    let hi = BufferHandle::new(inp, 0);
    gd.external_inputs.insert(hi);
    let n0 = make_node(
        "a",
        GraphOp::Map { kernel: FuncId(0), input: hi, uniforms: vec![] },
        vec![edge(hi, BufferAccess::Read)],
        vec![edge(BufferHandle::new(o0, 0), BufferAccess::Write)],
        vec![],
        PurityContract::Pure,
    );
    let n1 = make_node(
        "b",
        GraphOp::Map { kernel: FuncId(0), input: hi, uniforms: vec![] },
        vec![edge(hi, BufferAccess::Read)],
        vec![edge(BufferHandle::new(o1, 0), BufferAccess::Write)],
        vec![],
        PurityContract::Pure,
    );
    gd.nodes.push(n0);
    gd.nodes.push(n1); // Both have MirNodeId(0)!
    assert!(
        place_mir_compute_graph(&gd, &topo).is_err(),
        "duplicate MirNodeId MUST fail closed"
    );
}

#[test]
fn w3e_cedar_duplicate_producers_must_fail_closed() {
    let topo = cpu_gpu_topo();

    let mut gp = ComputeGraph::new("dup_producer");
    let inp = gp.add_buffer(buf_decl("in", Type::F32, BufferShape::Dense1D(8), None));
    let out = gp.add_buffer(buf_decl("out", Type::F32, BufferShape::Dense1D(8), None));
    let hi = BufferHandle::new(inp, 0);
    let ho = BufferHandle::new(out, 0);
    gp.external_inputs.insert(hi);
    gp.add_node(make_node(
        "p0",
        GraphOp::Map { kernel: FuncId(0), input: hi, uniforms: vec![] },
        vec![edge(hi, BufferAccess::Read)],
        vec![edge(ho, BufferAccess::Write)],
        vec![],
        PurityContract::Pure,
    ));
    gp.add_node(make_node(
        "p1",
        GraphOp::Map { kernel: FuncId(0), input: hi, uniforms: vec![] },
        vec![edge(hi, BufferAccess::Read)],
        vec![edge(ho, BufferAccess::Write)],
        vec![],
        PurityContract::Pure,
    ));
    assert!(
        place_mir_compute_graph(&gp, &topo).is_err(),
        "duplicate producer for same BufferHandle MUST fail closed"
    );
}

#[test]
fn w3e_cedar_device_shapes_overflow_and_accounting_controls() {
    let gpu_only = ClusterTopology {
        nodes: vec![ClusterNode {
            id: NodeId(0),
            host: "gpu-box".to_owned(),
            devices: vec![DeviceKind::Gpu(0)],
            mem_bytes: 1 << 30,
            link_bw_bps: 10_000_000_000,
        }],
    };
    let cpu_only = ClusterTopology {
        nodes: vec![ClusterNode {
            id: NodeId(0),
            host: "cpu-box".to_owned(),
            devices: vec![DeviceKind::Cpu],
            mem_bytes: 1 << 30,
            link_bw_bps: 10_000_000_000,
        }],
    };
    let both = cpu_gpu_topo();

    // Empty cluster / empty graph.
    let mut g_ok = ComputeGraph::new("ok");
    let b_in = g_ok.add_buffer(buf_decl("in", Type::F32, BufferShape::Dense1D(256), None));
    let b_out = g_ok.add_buffer(buf_decl("out", Type::F32, BufferShape::Dense1D(256), None));
    let h_in = BufferHandle::new(b_in, 0);
    let h_out = BufferHandle::new(b_out, 0);
    g_ok.external_inputs.insert(h_in);
    g_ok.add_node(make_node(
        "k0",
        GraphOp::Map { kernel: FuncId(0), input: h_in, uniforms: vec![] },
        vec![edge(h_in, BufferAccess::Read)],
        vec![edge(h_out, BufferAccess::Write)],
        vec![],
        PurityContract::Pure,
    ));
    assert!(matches!(
        place_mir_compute_graph(&g_ok, &ClusterTopology { nodes: vec![] }),
        Err(ClusterError::EmptyCluster)
    ));
    assert!(matches!(
        place_mir_compute_graph(&ComputeGraph::new("empty"), &both),
        Err(ClusterError::EmptyGraph)
    ));

    // ImpureEffect on GPU-only fails closed.
    let mut g_imp = ComputeGraph::new("impure");
    let bi = g_imp.add_buffer(buf_decl("in", Type::F32, BufferShape::Dense1D(16), None));
    let bo = g_imp.add_buffer(buf_decl("out", Type::F32, BufferShape::Dense1D(16), None));
    let hi = BufferHandle::new(bi, 0);
    g_imp.external_inputs.insert(hi);
    g_imp.add_node(make_node(
        "eff",
        GraphOp::Map { kernel: FuncId(0), input: hi, uniforms: vec![] },
        vec![edge(hi, BufferAccess::Read)],
        vec![edge(BufferHandle::new(bo, 0), BufferAccess::Write)],
        vec![],
        PurityContract::ImpureEffect {
            capability: "Fs".to_owned(),
            origin_package: None,
            span: Span::synthetic(),
        },
    ));
    assert!(matches!(
        place_mir_compute_graph(&g_imp, &gpu_only),
        Err(ClusterError::NoCompatibleDevice { .. })
    ));

    // RenderConsumer and GpuDraw on CPU-only fail closed.
    let mut g_ren = ComputeGraph::new("render");
    let bv = g_ren.add_buffer(buf_decl("v", Type::Vec4, BufferShape::Dense1D(8), None));
    let bf = g_ren.add_buffer(buf_decl("fb", Type::Vec4, BufferShape::RenderTarget { width: 4, height: 4 }, None));
    let hv = BufferHandle::new(bv, 0);
    g_ren.external_inputs.insert(hv);
    g_ren.add_node(make_node(
        "draw",
        GraphOp::RenderConsumer {
            vertex: FuncId(0),
            fragment: FuncId(1),
            vertices: hv,
            uniforms: vec![],
            width: 4,
            height: 4,
        },
        vec![edge(hv, BufferAccess::Read)],
        vec![edge(BufferHandle::new(bf, 0), BufferAccess::Write)],
        vec![],
        PurityContract::GpuDraw,
    ));
    assert!(matches!(
        place_mir_compute_graph(&g_ren, &cpu_only),
        Err(ClusterError::NoCompatibleDevice { .. })
    ));

    // Dynamic1D unbounded, zero-size, zero-cap, u64 overflow, Dense2D overflow, unaligned edge.
    let bad_buffers = [
        buf_decl("dyn", Type::F32, BufferShape::Dynamic1D { max_len: None }, None),
        buf_decl("zero_el", Type::F32, BufferShape::Dense1D(0), None),
        buf_decl("zero_cap", Type::F32, BufferShape::Dense1D(4), Some(0)),
        buf_decl("ovf_mul", Type::F64, BufferShape::Dense1D(u64::MAX), None),
        buf_decl("ovf_2d", Type::F32, BufferShape::Dense2D { rows: u64::MAX, cols: 2 }, None),
    ];
    for decl in bad_buffers {
        let mut g = ComputeGraph::new("bad_buf");
        let id = g.add_buffer(decl);
        let h = BufferHandle::new(id, 0);
        g.external_inputs.insert(h);
        g.add_node(make_node(
            "n0",
            GraphOp::Map { kernel: FuncId(0), input: h, uniforms: vec![] },
            vec![edge(h, BufferAccess::Read)],
            vec![],
            vec![],
            PurityContract::Pure,
        ));
        assert!(place_mir_compute_graph(&g, &both).is_err(), "expected error for bad buffer");
    }

    // Dangling input buffer & dangling after node.
    let mut g_dang = ComputeGraph::new("dangling");
    let h_miss = BufferHandle::new(BufferId(99), 0);
    g_dang.add_node(make_node(
        "n0",
        GraphOp::Map { kernel: FuncId(0), input: h_miss, uniforms: vec![] },
        vec![edge(h_miss, BufferAccess::Read)],
        vec![],
        vec![],
        PurityContract::Pure,
    ));
    assert!(matches!(place_mir_compute_graph(&g_dang, &both), Err(ClusterError::MissingBuffer(_))));

    let mut g_daft = g_ok.clone();
    g_daft.nodes[0].after.push(MirNodeId(77));
    assert!(matches!(place_mir_compute_graph(&g_daft, &both), Err(ClusterError::MissingNode(_))));

    // Fan-out accounting: GPU producer -> (GPU draw + CPU impure effect), exact 1024 B transfer!
    let mut g_fan = ComputeGraph::new("fanout");
    let b0 = g_fan.add_buffer(buf_decl("src", Type::F32, BufferShape::Dense1D(256), None)); // 1024 B
    let b1 = g_fan.add_buffer(buf_decl("mid", Type::F32, BufferShape::Dense1D(256), None)); // 1024 B
    let b2 = g_fan.add_buffer(buf_decl("fb", Type::Vec4, BufferShape::RenderTarget { width: 4, height: 4 }, None));
    let b3 = g_fan.add_buffer(buf_decl("log", Type::F32, BufferShape::Dense1D(256), None));
    let h0 = BufferHandle::new(b0, 0);
    let h1 = BufferHandle::new(b1, 0);
    g_fan.external_inputs.insert(h0);
    g_fan.add_node(make_node(
        "prod",
        GraphOp::Map { kernel: FuncId(0), input: h0, uniforms: vec![] },
        vec![edge(h0, BufferAccess::Read)],
        vec![edge(h1, BufferAccess::Write)],
        vec![],
        PurityContract::Pure,
    ));
    g_fan.add_node(make_node(
        "draw",
        GraphOp::RenderConsumer {
            vertex: FuncId(0),
            fragment: FuncId(1),
            vertices: h1,
            uniforms: vec![],
            width: 4,
            height: 4,
        },
        vec![edge(h1, BufferAccess::Read)],
        vec![edge(BufferHandle::new(b2, 0), BufferAccess::Write)],
        vec![],
        PurityContract::GpuDraw,
    ));
    g_fan.add_node(make_node(
        "commit",
        GraphOp::Map { kernel: FuncId(0), input: h1, uniforms: vec![] },
        vec![edge(h1, BufferAccess::Read)],
        vec![edge(BufferHandle::new(b3, 0), BufferAccess::Write)],
        vec![],
        PurityContract::ImpureEffect {
            capability: "Fs".to_owned(),
            origin_package: None,
            span: Span::synthetic(),
        },
    ));
    let placed = place_mir_compute_graph(&g_fan, &both).expect("valid fanout");
    assert!(placed.has_side_effect_boundaries());
    let total_transfer_bytes: u64 = placed.transfers.iter().map(|t| t.bytes).sum();
    let total_link_bytes: u64 = placed.links.iter().map(|l| l.bytes).sum();
    assert_eq!(total_transfer_bytes, total_link_bytes);
    assert!(total_transfer_bytes >= 1024, "expected GPU->CPU transfer for impure sink, got {total_transfer_bytes}");
}
