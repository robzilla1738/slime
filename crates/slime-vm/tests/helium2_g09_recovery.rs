//! Helium 2 G09 tests: deterministic mid-stage checkpoint & recovery for
//! `Filter`, `Reduce`, `PrefixScan`, and `Scatter` compute graph stages.

use slime_mir::graph::*;
use slime_mir::{
    BinOp, ConstValue, FuncId, Function, Module, Operand, Place, Rvalue, Span, Statement,
    Terminator, Type,
};
use slime_vm::compute_graph::{execute_compute_graph, GraphBufferData, GraphExecError};
use slime_vm::compute_recovery::{Checkpoint, Event, RecoveryError, RecoveryPolicy};
use slime_vm::Value;
use std::collections::BTreeMap;

fn sp() -> Span {
    Span::new(0, 1, 2)
}

fn software_and_scalar() -> Vec<DeviceCapabilities> {
    let mut sw = DeviceCapabilities::scalar();
    sw.kind = DeviceKind::Software;
    sw.name = "host-vector".into();
    sw.max_dispatch_elements = 2;
    vec![sw, DeviceCapabilities::scalar()]
}

fn add_buf(
    graph: &mut ComputeGraph,
    name: &str,
    elem_ty: Type,
    shape: BufferShape,
    lifetime: BufferLifetime,
) -> BufferHandle {
    BufferHandle::new(
        graph.add_buffer(BufferDecl {
            id: BufferId(0),
            name: name.into(),
            elem_ty,
            shape,
            layout: BufferLayoutKind::Std430,
            lifetime,
            byte_capacity: None,
            span: sp(),
        }),
        0,
    )
}

fn make_is_even_fn(mir: &mut Module) -> FuncId {
    let mut f = Function::new("is_even", Type::Bool, sp());
    let x = f.add_param("x", Type::I32, false, sp());
    let bb = f.add_block();
    f.entry_block = bb;
    let rem = f.add_local("r", Type::I32, false, sp());
    let ok = f.add_local("ok", Type::Bool, false, sp());
    f.blocks[bb.index()].push(Statement::Assign {
        place: Place::local(rem),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedRem,
            lhs: Operand::copy_local(x),
            rhs: Operand::Const(ConstValue::I32(2)),
        },
        span: sp(),
    });
    f.blocks[bb.index()].push(Statement::Assign {
        place: Place::local(ok),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::Eq,
            lhs: Operand::copy_local(rem),
            rhs: Operand::Const(ConstValue::I32(0)),
        },
        span: sp(),
    });
    f.blocks[bb.index()].set_term(Terminator::Return {
        value: Operand::copy_local(ok),
        span: sp(),
    });
    mir.add_function(f)
}

fn make_node(
    op: GraphOp,
    name: &str,
    inputs: Vec<BufferHandle>,
    output: BufferHandle,
    shape: BufferShape,
    overflow: OverflowPolicy,
) -> GraphNode {
    GraphNode {
        id: NodeId(0),
        name: name.into(),
        step: StepId(0),
        op,
        inputs: inputs.into_iter().map(|h| EdgeAccess::read(h, sp())).collect(),
        outputs: vec![EdgeAccess::write(output, sp())],
        after: vec![],
        shape,
        layout: BufferLayoutKind::Std430,
        numeric: NumericPolicy {
            overflow,
            ..NumericPolicy::default()
        },
        ordering: OrderingPolicy::Elementwise,
        traps: TrapPolicy::default(),
        purity: PurityContract::Pure,
        lifetime: BufferLifetime::Output,
        span: sp(),
    }
}

fn policy(pinned: bool, max_bytes: usize, tile_elements: usize) -> RecoveryPolicy {
    RecoveryPolicy {
        pinned,
        max_checkpoint_bytes: max_bytes,
        tile_elements,
    }
}

#[test]
fn g09_filter_mid_stage_recovery_matches_uninterrupted() {
    let mut mir = Module::new("filter_rec");
    let pred = make_is_even_fn(&mut mir);
    let raw = [1, 2, 3, 4, 5, 6, 7];
    let n = raw.len() as u64;
    let mut graph = ComputeGraph::new("filter_even");
    let in_b = add_buf(&mut graph, "in", Type::I32, BufferShape::Dense1D(n), BufferLifetime::Input);
    let out_b = add_buf(
        &mut graph,
        "out",
        Type::I32,
        BufferShape::Dynamic1D { max_len: Some(n) },
        BufferLifetime::Output,
    );
    graph.mark_input(in_b);
    graph.mark_output(out_b);
    graph.add_node(make_node(
        GraphOp::Filter {
            predicate: pred,
            input: in_b,
            stable: true,
            uniforms: vec![],
        },
        "filter",
        vec![in_b],
        out_b,
        BufferShape::Dense1D(n),
        OverflowPolicy::CheckedTrap,
    ));
    let inputs = BTreeMap::from([(
        in_b,
        GraphBufferData {
            shape: BufferShape::Dense1D(n),
            values: raw.iter().copied().map(Value::I32).collect(),
        },
    )]);
    let devices = software_and_scalar();
    let expected = execute_compute_graph(&graph, &mir, inputs.clone(), &devices)
        .expect("uninterrupted filter")
        .buffers[&out_b]
        .clone();

    let mut cp = Checkpoint::new(&graph, &mir, NodeId(0), &inputs, &devices, policy(false, 4096, 3))
        .expect("admitted filter");
    let gen0 = cp.generation();
    let t0 = cp.issue().expect("live").expect("tile 0");
    assert_eq!(t0.range(), 0..2);
    // Tile 0 completes on software device: [false, true]
    assert_eq!(cp.complete(&t0, &[Value::Bool(false), Value::Bool(true)]), Ok(Event::Saved));
    assert_eq!(cp.saved(), 2);
    // Stale duplicate ignored
    assert_eq!(cp.complete(&t0, &[Value::Bool(true), Value::Bool(true)]), Ok(Event::Stale));

    let t1 = cp.issue().expect("live").expect("tile 1");
    assert_eq!(t1.range(), 2..4);
    assert_eq!(cp.device_lost(&gen0), Ok(Event::Recovered));
    // Late completion after device loss ignored
    assert_eq!(cp.complete(&t1, &[Value::Bool(true), Value::Bool(false)]), Ok(Event::Stale));
    assert_eq!(cp.saved(), 2);

    cp.finish_scalar().expect("scalar finish");
    let got = cp.publish().expect("publish once");
    assert_eq!(got, expected);
    assert_eq!(got.values, vec![Value::I32(2), Value::I32(4), Value::I32(6)]);
    assert_eq!(cp.publish(), Err(RecoveryError::Closed));

    // Pinned device loss fails closed without publishing.
    let mut pinned = Checkpoint::new(&graph, &mir, NodeId(0), &inputs, &devices, policy(true, 4096, 2))
        .expect("pinned");
    assert_eq!(pinned.device_lost(&pinned.generation()), Err(RecoveryError::PinnedLoss));
    assert_eq!(pinned.publish(), Err(RecoveryError::Closed));
    // Invalid completion payload (non-bool) fails closed.
    let mut bad = Checkpoint::new(&graph, &mir, NodeId(0), &inputs, &devices, policy(false, 4096, 2))
        .expect("bad");
    let tb = bad.issue().expect("unwrap ok").expect("unwrap ok");
    assert_eq!(bad.complete(&tb, &[Value::I32(1), Value::Bool(false)]), Err(RecoveryError::InvalidCompletion));
    assert_eq!(bad.publish(), Err(RecoveryError::Closed));
}

#[test]
fn g09_reduce_mid_stage_recovery_matches_uninterrupted() {
    let mir = Module::new("reduce_rec");
    let raw = [3, 10, -2, 7, 5, 11];
    let n = raw.len() as u64;
    let mut graph = ComputeGraph::new("reduce_sum");
    let in_b = add_buf(&mut graph, "in", Type::I32, BufferShape::Dense1D(n), BufferLifetime::Input);
    let out_b = add_buf(&mut graph, "out", Type::I32, BufferShape::Scalar, BufferLifetime::Output);
    graph.mark_input(in_b);
    graph.mark_output(out_b);
    graph.add_node(make_node(
        GraphOp::Reduce {
            input: in_b,
            op: ScanReduceOp::Add,
            identity: BufferValue::I32(0),
        },
        "reduce",
        vec![in_b],
        out_b,
        BufferShape::Dense1D(n),
        OverflowPolicy::CheckedTrap,
    ));
    let inputs = BTreeMap::from([(
        in_b,
        GraphBufferData {
            shape: BufferShape::Dense1D(n),
            values: raw.iter().copied().map(Value::I32).collect(),
        },
    )]);
    let devices = software_and_scalar();
    let expected = execute_compute_graph(&graph, &mir, inputs.clone(), &devices)
        .expect("uninterrupted reduce")
        .buffers[&out_b]
        .clone();

    let mut cp = Checkpoint::new(&graph, &mir, NodeId(0), &inputs, &devices, policy(false, 4096, 2))
        .expect("admitted reduce");
    let gen0 = cp.generation();
    let t0 = cp.issue().expect("unwrap ok").expect("unwrap ok");
    assert_eq!(t0.range(), 0..2);
    assert_eq!(cp.accumulator(), Some(&Value::I32(0)));
    // Running accumulator after [3, 10] is 13
    assert_eq!(cp.complete(&t0, &[Value::I32(13)]), Ok(Event::Saved));
    assert_eq!(cp.saved(), 2);
    assert_eq!(cp.accumulator(), Some(&Value::I32(13)));

    let t1 = cp.issue().expect("unwrap ok").expect("unwrap ok");
    assert_eq!(cp.device_lost(&gen0), Ok(Event::Recovered));
    assert_eq!(cp.complete(&t1, &[Value::I32(999)]), Ok(Event::Stale));
    cp.finish_scalar().expect("finish scalar");
    let got = cp.publish().expect("publish");
    assert_eq!(got, expected);
    assert_eq!(got.values, vec![Value::I32(34)]);
    assert_eq!(got.shape, BufferShape::Scalar);
}

#[test]
fn g09_prefix_scan_inclusive_and_exclusive_recovery_matches_uninterrupted() {
    let mir = Module::new("scan_rec");
    let raw = [2, 5, 1, 4, 3];
    let n = raw.len() as u64;
    let devices = software_and_scalar();

    for exclusive in [false, true] {
        let mut graph = ComputeGraph::new("scan");
        let in_b = add_buf(&mut graph, "in", Type::I32, BufferShape::Dense1D(n), BufferLifetime::Input);
        let out_b = add_buf(&mut graph, "out", Type::I32, BufferShape::Dense1D(n), BufferLifetime::Output);
        graph.mark_input(in_b);
        graph.mark_output(out_b);
        graph.add_node(make_node(
            GraphOp::PrefixScan {
                input: in_b,
                op: ScanReduceOp::Add,
                exclusive,
                identity: BufferValue::I32(10),
            },
            "scan",
            vec![in_b],
            out_b,
            BufferShape::Dense1D(n),
            OverflowPolicy::CheckedTrap,
        ));
        let inputs = BTreeMap::from([(
            in_b,
            GraphBufferData {
                shape: BufferShape::Dense1D(n),
                values: raw.iter().copied().map(Value::I32).collect(),
            },
        )]);
        let expected = execute_compute_graph(&graph, &mir, inputs.clone(), &devices)
            .expect("uninterrupted scan")
            .buffers[&out_b]
            .clone();

        let mut cp = Checkpoint::new(&graph, &mir, NodeId(0), &inputs, &devices, policy(false, 4096, 2))
            .expect("admitted scan");
        let gen0 = cp.generation();
        let t0 = cp.issue().expect("unwrap ok").expect("unwrap ok");
        let first_tile = if exclusive {
            vec![Value::I32(10), Value::I32(12)]
        } else {
            vec![Value::I32(12), Value::I32(17)]
        };
        assert_eq!(cp.complete(&t0, &first_tile), Ok(Event::Saved));
        assert_eq!(cp.accumulator(), Some(&Value::I32(17)));

        let _t1 = cp.issue().expect("unwrap ok").expect("unwrap ok");
        assert_eq!(cp.device_lost(&gen0), Ok(Event::Recovered));
        cp.finish_scalar().expect("finish scalar");
        let got = cp.publish().expect("publish");
        assert_eq!(got, expected, "exclusive={exclusive}");
    }

    // Wrong starting accumulator on exclusive PrefixScan fails closed.
    let mut graph = ComputeGraph::new("scan_bad");
    let in_b = add_buf(&mut graph, "in", Type::I32, BufferShape::Dense1D(2), BufferLifetime::Input);
    let out_b = add_buf(&mut graph, "out", Type::I32, BufferShape::Dense1D(2), BufferLifetime::Output);
    graph.mark_input(in_b);
    graph.mark_output(out_b);
    graph.add_node(make_node(
        GraphOp::PrefixScan {
            input: in_b,
            op: ScanReduceOp::Add,
            exclusive: true,
            identity: BufferValue::I32(10),
        },
        "scan",
        vec![in_b],
        out_b,
        BufferShape::Dense1D(2),
        OverflowPolicy::CheckedTrap,
    ));
    let inputs = BTreeMap::from([(
        in_b,
        GraphBufferData {
            shape: BufferShape::Dense1D(2),
            values: vec![Value::I32(1), Value::I32(2)],
        },
    )]);
    let mut bad = Checkpoint::new(&graph, &mir, NodeId(0), &inputs, &devices, policy(false, 4096, 2)).expect("unwrap ok");
    let tb = bad.issue().expect("unwrap ok").expect("unwrap ok");
    assert_eq!(bad.complete(&tb, &[Value::I32(99), Value::I32(100)]), Err(RecoveryError::InvalidCompletion));
}

#[test]
fn g09_scatter_conflicts_oob_and_recovery_match_uninterrupted() {
    let mir = Module::new("scatter_rec");
    let devices = software_and_scalar();
    let vals = [10, 20, 30, 40, 50];
    let idxs = [1u32, 3, 1, 0, 3];
    let n = vals.len() as u64;
    let target_len = 4u64;

    for conflict in [
        ScatterConflict::Sum,
        ScatterConflict::KeepFirst,
        ScatterConflict::KeepLast,
        ScatterConflict::Min,
        ScatterConflict::Max,
    ] {
        let mut graph = ComputeGraph::new("scatter");
        let vb = add_buf(&mut graph, "vals", Type::I32, BufferShape::Dense1D(n), BufferLifetime::Input);
        let ib = add_buf(&mut graph, "idxs", Type::U32, BufferShape::Dense1D(n), BufferLifetime::Input);
        let ob = add_buf(&mut graph, "out", Type::I32, BufferShape::Dense1D(target_len), BufferLifetime::Output);
        graph.mark_input(vb);
        graph.mark_input(ib);
        graph.mark_output(ob);
        graph.add_node(make_node(
            GraphOp::Scatter {
                values: vb,
                indices: ib,
                target_len,
                conflict,
                identity: Some(BufferValue::I32(0)),
            },
            "scatter",
            vec![vb, ib],
            ob,
            BufferShape::Dense1D(target_len),
            OverflowPolicy::CheckedTrap,
        ));
        let inputs = BTreeMap::from([
            (vb, GraphBufferData { shape: BufferShape::Dense1D(n), values: vals.iter().copied().map(Value::I32).collect() }),
            (ib, GraphBufferData { shape: BufferShape::Dense1D(n), values: idxs.iter().copied().map(Value::U32).collect() }),
        ]);
        let expected = execute_compute_graph(&graph, &mir, inputs.clone(), &devices)
            .expect("uninterrupted scatter")
            .buffers[&ob]
            .clone();

        let mut cp = Checkpoint::new(&graph, &mir, NodeId(0), &inputs, &devices, policy(false, 4096, 2))
            .expect("admitted scatter");
        let gen0 = cp.generation();
        let t0 = cp.issue().expect("unwrap ok").expect("unwrap ok");
        assert_eq!(cp.complete(&t0, &[Value::I32(10), Value::I32(20)]), Ok(Event::Saved));
        assert_eq!(cp.saved(), 2);
        let _t1 = cp.issue().expect("unwrap ok").expect("unwrap ok");
        assert_eq!(cp.device_lost(&gen0), Ok(Event::Recovered));
        cp.finish_scalar().expect("finish scalar");
        let got = cp.publish().expect("publish");
        assert_eq!(got, expected, "conflict={conflict:?}");
    }

    // ErrorOnDuplicate fails cleanly at exact duplicate element without publishing.
    {
        let mut graph = ComputeGraph::new("scatter_dup");
        let vb = add_buf(&mut graph, "vals", Type::I32, BufferShape::Dense1D(n), BufferLifetime::Input);
        let ib = add_buf(&mut graph, "idxs", Type::U32, BufferShape::Dense1D(n), BufferLifetime::Input);
        let ob = add_buf(&mut graph, "out", Type::I32, BufferShape::Dense1D(target_len), BufferLifetime::Output);
        graph.mark_input(vb);
        graph.mark_input(ib);
        graph.mark_output(ob);
        graph.add_node(make_node(
            GraphOp::Scatter {
                values: vb,
                indices: ib,
                target_len,
                conflict: ScatterConflict::ErrorOnDuplicate,
                identity: Some(BufferValue::I32(0)),
            },
            "scatter",
            vec![vb, ib],
            ob,
            BufferShape::Dense1D(target_len),
            OverflowPolicy::CheckedTrap,
        ));
        let inputs = BTreeMap::from([
            (vb, GraphBufferData { shape: BufferShape::Dense1D(n), values: vals.iter().copied().map(Value::I32).collect() }),
            (ib, GraphBufferData { shape: BufferShape::Dense1D(n), values: idxs.iter().copied().map(Value::U32).collect() }),
        ]);
        let mut cp = Checkpoint::new(&graph, &mir, NodeId(0), &inputs, &devices, policy(false, 4096, 2)).expect("unwrap ok");
        let t0 = cp.issue().expect("unwrap ok").expect("unwrap ok");
        assert_eq!(cp.complete(&t0, &[Value::I32(10), Value::I32(20)]), Ok(Event::Saved));
        assert_eq!(cp.device_lost(&cp.generation()), Ok(Event::Recovered));
        assert_eq!(
            cp.finish_scalar(),
            Err(RecoveryError::Execution(GraphExecError::ScatterConflict { node: NodeId(0), index: 1 }))
        );
        assert_eq!(cp.publish(), Err(RecoveryError::Closed));
    }

    // Out-of-bounds scatter index retains exact global element index.
    {
        let mut graph = ComputeGraph::new("scatter_oob");
        let vb = add_buf(&mut graph, "vals", Type::I32, BufferShape::Dense1D(3), BufferLifetime::Input);
        let ib = add_buf(&mut graph, "idxs", Type::U32, BufferShape::Dense1D(3), BufferLifetime::Input);
        let ob = add_buf(&mut graph, "out", Type::I32, BufferShape::Dense1D(2), BufferLifetime::Output);
        graph.mark_input(vb);
        graph.mark_input(ib);
        graph.mark_output(ob);
        graph.add_node(make_node(
            GraphOp::Scatter {
                values: vb,
                indices: ib,
                target_len: 2,
                conflict: ScatterConflict::KeepLast,
                identity: Some(BufferValue::I32(0)),
            },
            "scatter",
            vec![vb, ib],
            ob,
            BufferShape::Dense1D(2),
            OverflowPolicy::CheckedTrap,
        ));
        let inputs = BTreeMap::from([
            (vb, GraphBufferData { shape: BufferShape::Dense1D(3), values: vec![Value::I32(1), Value::I32(2), Value::I32(3)] }),
            (ib, GraphBufferData { shape: BufferShape::Dense1D(3), values: vec![Value::U32(0), Value::U32(1), Value::U32(9)] }),
        ]);
        let mut cp = Checkpoint::new(&graph, &mir, NodeId(0), &inputs, &devices, policy(false, 4096, 2)).expect("unwrap ok");
        let t0 = cp.issue().expect("unwrap ok").expect("unwrap ok");
        assert_eq!(cp.complete(&t0, &[Value::I32(1), Value::I32(2)]), Ok(Event::Saved));
        assert_eq!(cp.device_lost(&cp.generation()), Ok(Event::Recovered));
        assert!(matches!(
            cp.finish_scalar(),
            Err(RecoveryError::Execution(GraphExecError::Trap { element: 2, .. }))
        ));
    }

    // Budget enforcement refuses undersized scatter checkpoint.
    {
        let mut graph = ComputeGraph::new("scatter_budget");
        let vb = add_buf(&mut graph, "vals", Type::I32, BufferShape::Dense1D(n), BufferLifetime::Input);
        let ib = add_buf(&mut graph, "idxs", Type::U32, BufferShape::Dense1D(n), BufferLifetime::Input);
        let ob = add_buf(&mut graph, "out", Type::I32, BufferShape::Dense1D(target_len), BufferLifetime::Output);
        graph.mark_input(vb);
        graph.mark_input(ib);
        graph.mark_output(ob);
        graph.add_node(make_node(
            GraphOp::Scatter {
                values: vb,
                indices: ib,
                target_len,
                conflict: ScatterConflict::Sum,
                identity: Some(BufferValue::I32(0)),
            },
            "scatter",
            vec![vb, ib],
            ob,
            BufferShape::Dense1D(target_len),
            OverflowPolicy::CheckedTrap,
        ));
        let inputs = BTreeMap::from([
            (vb, GraphBufferData { shape: BufferShape::Dense1D(n), values: vals.iter().copied().map(Value::I32).collect() }),
            (ib, GraphBufferData { shape: BufferShape::Dense1D(n), values: idxs.iter().copied().map(Value::U32).collect() }),
        ]);
        assert!(matches!(
            Checkpoint::new(&graph, &mir, NodeId(0), &inputs, &devices, policy(false, 8, 2)),
            Err(RecoveryError::Budget { .. })
        ));
    }
}
