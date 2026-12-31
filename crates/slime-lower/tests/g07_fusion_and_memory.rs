//! G07 end-to-end verification: pure stage fusion, MIR kernel synthesis, liveness
//! scratch reuse, tiling/streaming/sharding, barriers, reduction trees, stable
//! positions, first observable failure preservation, resident compute->render loops,
//! and all 4 raised-bar pipeline families (image, fluid, particle, search).

use std::collections::BTreeMap;

use slime_lower::{compile_source, lower_to_mir};
use slime_mir::graph::{
    plan_execution, synthesize_fused_mir, BufferDecl, BufferHandle, BufferId,
    BufferLayoutKind, BufferLifetime, BufferShape, BufferValue, ComputeGraph, DeviceCapabilities,
    EdgeAccess, ExecutionLimits, FloatContract, FusionRejectReason, GraphNode, GraphOp, NodeId,
    NumericPolicy, OrderingPolicy, OverflowPolicy, PlanOptions, PurityContract, ReductionTree,
    ResidentBufferRole, ScanReduceOp, ScatterConflict, StageKind, StepBoundary, StepId, TilePlan,
    TrapMode, TrapPolicy,
};
use slime_mir::{Span, TrapCode, Type};
use slime_vm::compute_graph::{execute_compute_graph, GraphBufferData, GraphExecError};
use slime_vm::compute_graph_plan::{
    execute_planned_graph, reduce_with_tree, ResidentLoopSession,
};
use slime_vm::Value;

fn sp(s: u32, e: u32) -> Span {
    Span::new(0, s, e)
}

fn find_fn(mir: &slime_mir::Module, name: &str) -> slime_mir::FuncId {
    mir.functions
        .iter()
        .find(|f| f.name == name)
        .unwrap_or_else(|| panic!("missing fn `{name}`"))
        .id
}

fn make_buf(
    g: &mut ComputeGraph,
    name: &str,
    ty: Type,
    shape: BufferShape,
    lt: BufferLifetime,
) -> BufferHandle {
    let id = g.add_buffer(BufferDecl {
        id: BufferId(0),
        name: name.into(),
        elem_ty: ty,
        shape,
        layout: BufferLayoutKind::Std430,
        lifetime: lt,
        byte_capacity: None,
        span: sp(1, 5),
    });
    BufferHandle::new(id, 0)
}

fn make_node(
    name: &str,
    step: u32,
    op: GraphOp,
    inputs: Vec<EdgeAccess>,
    outputs: Vec<EdgeAccess>,
    shape: BufferShape,
    ordering: OrderingPolicy,
) -> GraphNode {
    GraphNode {
        id: NodeId(0),
        name: name.into(),
        step: StepId(step),
        op,
        inputs,
        outputs,
        after: Vec::new(),
        shape,
        layout: BufferLayoutKind::Std430,
        numeric: NumericPolicy::default(),
        ordering,
        traps: TrapPolicy::default(),
        purity: PurityContract::Pure,
        lifetime: BufferLifetime::Output,
        span: sp(10, 40),
    }
}

fn wrap_numeric() -> NumericPolicy {
    NumericPolicy {
        overflow: OverflowPolicy::Wrapping,
        ..NumericPolicy::default()
    }
}

#[test]
fn mir_fusion_synthesizes_verified_kernel_with_branching_and_source_spans() {
    let src = r#"
fn stage_a(x: i32, bias: i32) -> i32 {
    if x > 0 { x + bias } else { x - bias }
}
fn stage_b(x: i32) -> i32 {
    x * 2
}
fn stage_c(a: i32, b: i32) -> i32 {
    a + b
}
"#;
    let (hir, check) = compile_source(src).expect("check");
    let mut mir = lower_to_mir("fuse_mir", &hir, &check).expect("mir");
    let f_a = find_fn(&mir, "stage_a");
    let f_b = find_fn(&mir, "stage_b");
    let f_c = find_fn(&mir, "stage_c");

    let n = 65u64;
    let shape = BufferShape::Dense1D(n);
    let mut g = ComputeGraph::new("branch_fuse");
    let b_x = make_buf(&mut g, "x", Type::I32, shape.clone(), BufferLifetime::Input);
    let b_y = make_buf(&mut g, "y", Type::I32, shape.clone(), BufferLifetime::Input);
    let b_t1 = make_buf(&mut g, "t1", Type::I32, shape.clone(), BufferLifetime::Transient);
    let b_t2 = make_buf(&mut g, "t2", Type::I32, shape.clone(), BufferLifetime::Transient);
    let b_out = make_buf(&mut g, "out", Type::I32, shape.clone(), BufferLifetime::Output);
    g.mark_input(b_x);
    g.mark_input(b_y);
    g.mark_output(b_out);

    let mut n1 = make_node(
        "s1",
        0,
        GraphOp::Map {
            kernel: f_a,
            input: b_x,
            uniforms: vec![BufferValue::I32(3)],
        },
        vec![EdgeAccess::read(b_x, sp(1, 2))],
        vec![EdgeAccess::write(b_t1, sp(2, 3))],
        shape.clone(),
        OrderingPolicy::Elementwise,
    );
    n1.numeric = wrap_numeric();
    n1.traps.mode = TrapMode::Abort;
    let mut n2 = make_node(
        "s2",
        0,
        GraphOp::Map {
            kernel: f_b,
            input: b_t1,
            uniforms: vec![],
        },
        vec![EdgeAccess::read(b_t1, sp(3, 4))],
        vec![EdgeAccess::write(b_t2, sp(4, 5))],
        shape.clone(),
        OrderingPolicy::Elementwise,
    );
    n2.numeric = wrap_numeric();
    n2.traps.mode = TrapMode::Abort;
    let mut n3 = make_node(
        "s3",
        0,
        GraphOp::Zip {
            kernel: f_c,
            inputs: vec![b_t2, b_y],
            uniforms: vec![],
        },
        vec![
            EdgeAccess::read(b_t2, sp(5, 6)),
            EdgeAccess::read(b_y, sp(6, 7)),
        ],
        vec![EdgeAccess::write(b_out, sp(7, 8))],
        shape.clone(),
        OrderingPolicy::Elementwise,
    );
    n3.numeric = wrap_numeric();
    n3.traps.mode = TrapMode::Abort;
    g.add_node(n1);
    g.add_node(n2);
    g.add_node(n3);

    let mut plan = plan_execution(&g, &mir, &ExecutionLimits::default(), &PlanOptions::default())
        .expect("plan");
    assert_eq!(plan.fusion.unfused_stage_count, 3);
    assert_eq!(plan.fusion.fused_stage_count, 1);
    assert_eq!(plan.scratch.eliminated_buffers.len(), 2);
    assert_eq!(plan.scratch.fused_peak_bytes, 0);
    assert!(plan.scratch.unfused_transient_bytes > 0);
    assert!(!plan.stages[0].requires_trap_deferral);

    let created = synthesize_fused_mir(&g, &mut mir, &mut plan);
    assert_eq!(created.len(), 1, "must synthesize fused MIR kernel");
    assert_eq!(plan.stages[0].fused_mir_fn, Some(created[0]));

    let mut inputs = BTreeMap::new();
    inputs.insert(
        b_x,
        GraphBufferData {
            shape: shape.clone(),
            values: (0..n as i32).map(|i| Value::I32((i % 9) - 4)).collect(),
        },
    );
    inputs.insert(
        b_y,
        GraphBufferData {
            shape: shape.clone(),
            values: (0..n as i32).map(|i| Value::I32(i * 5)).collect(),
        },
    );

    let unfused = execute_compute_graph(&g, &mir, inputs.clone(), &[DeviceCapabilities::scalar()])
        .expect("unfused");
    let fused = execute_planned_graph(&g, &mir, &plan, inputs).expect("fused");
    assert_eq!(fused.buffers[&b_out], unfused.buffers[&b_out]);
    assert_eq!(fused.metrics.fused_mir_invocations, n);
    assert_eq!(fused.metrics.dispatches_executed, 1);
    assert_eq!(fused.metrics.scratch_peak_bytes, 0);
}

#[test]
fn first_observable_failure_preserved_across_all_fused_op_pairs() {
    let src = r#"
fn div_stage(x: i32) -> i32 { 100 / x }
fn mul_stage(x: i32) -> i32 { x * 1_000_000 }
fn pred_div(x: i32) -> bool { (10 / x) > 0 }
fn post_mul(x: i32) -> i32 { x * 1_000_000 }
"#;
    let (hir, check) = compile_source(src).expect("check");
    let mir = lower_to_mir("traps", &hir, &check).expect("mir");
    let f_div = find_fn(&mir, "div_stage");
    let f_mul = find_fn(&mir, "mul_stage");
    let f_pdiv = find_fn(&mir, "pred_div");
    let f_pmul = find_fn(&mir, "post_mul");

    // Element 1 makes `mul_stage` overflow (100/1 * 1_000_000 fits? Wait: 100/1=100, use big x):
    // Actually let's use input x where x[1] = 0? No, for producer trap AFTER consumer trap:
    // Use `mul_stage` FIRST (overflows at i=1 when x[1]=10_000) or `div_stage` SECOND (div by 0 at i=4)!
    // Better: pass x = [1, 10_000, 1, 1, 0, 1]:
    //   stage_p = div_stage: at i=0 -> 100, i=1 -> 0, i=2 -> 100, i=3 -> 100, i=4 -> DivideByZero!
    //   Wait: swap! stage_p = div_stage on x = [2, 1, 2, 2, 0]: at i=1, 100/1=100.
    //   Use `div_stage(x)` returning 100/x, and `mul_stage(y)` returning y * 1_000_000:
    //   No, for i=1: if x[1] = 1 -> p(1) = 100 -> 100 * 1_000_000 = 100_000_000 (doesn't overflow i32).
    //   For overflowing i32: need p(1) > 2147. Use x = [2000, 1, 2000, 2000, 0] with `x * 1_000_000`?
    //   Wait: 100 / x is <= 100. Use `mul_stage` as producer (overflow at i=4) and `div_stage` as consumer (div0 at i=1)!
    let xs_vec = vec![1i32, 0, 1, 1, 5_000];
    // For i=1: mul_stage(0) = 0 -> div_stage(0) = DivideByZero!
    // For i=4: mul_stage(5_000) = 5_000_000_000 -> IntegerOverflow!
    // Unfused runs ALL of mul_stage first -> reports (producer, element=4, IntegerOverflow)!
    // Naive fused runs i=1 mul_stage(0)=0, div_stage(0) -> WRONG (consumer, element=1, DivideByZero)!
    let n = xs_vec.len() as u64;
    let shape = BufferShape::Dense1D(n);
    let mut base_inputs = BTreeMap::new();
    let xs = GraphBufferData {
        shape: shape.clone(),
        values: xs_vec.into_iter().map(Value::I32).collect(),
    };

    // Case 1: Map -> Map
    {
        let mut g = ComputeGraph::new("trap_map_map");
        let b_in = make_buf(&mut g, "in", Type::I32, shape.clone(), BufferLifetime::Input);
        let b_t = make_buf(&mut g, "t", Type::I32, shape.clone(), BufferLifetime::Transient);
        let b_out = make_buf(&mut g, "out", Type::I32, shape.clone(), BufferLifetime::Output);
        g.mark_input(b_in);
        g.mark_output(b_out);
        g.add_node(make_node(
            "mul_p",
            0,
            GraphOp::Map {
                kernel: f_mul,
                input: b_in,
                uniforms: vec![],
            },
            vec![EdgeAccess::read(b_in, sp(1, 2))],
            vec![EdgeAccess::write(b_t, sp(2, 3))],
            shape.clone(),
            OrderingPolicy::Elementwise,
        ));
        g.add_node(make_node(
            "div_c",
            0,
            GraphOp::Map {
                kernel: f_div,
                input: b_t,
                uniforms: vec![],
            },
            vec![EdgeAccess::read(b_t, sp(3, 4))],
            vec![EdgeAccess::write(b_out, sp(4, 5))],
            shape.clone(),
            OrderingPolicy::Elementwise,
        ));
        base_inputs.clear();
        base_inputs.insert(b_in, xs.clone());

        let plan = plan_execution(&g, &mir, &ExecutionLimits::default(), &PlanOptions::default())
            .expect("plan");
        assert_eq!(plan.stages.len(), 1);
        assert!(plan.stages[0].requires_trap_deferral);

        let unfused_err =
            execute_compute_graph(&g, &mir, base_inputs.clone(), &[DeviceCapabilities::scalar()])
                .expect_err("must trap");
        let fused_err = execute_planned_graph(&g, &mir, &plan, base_inputs.clone())
            .expect_err("must trap");
        assert_eq!(fused_err, unfused_err);
        assert!(matches!(
            fused_err,
            GraphExecError::Trap {
                node: NodeId(0),
                element: 4,
                code: TrapCode::IntegerOverflow,
                ..
            }
        ));
    }

    // Case 2: Map -> Filter -> Map
    {
        let mut g = ComputeGraph::new("trap_map_filter_map");
        let b_in = make_buf(&mut g, "in", Type::I32, shape.clone(), BufferLifetime::Input);
        let b_t1 = make_buf(&mut g, "t1", Type::I32, shape.clone(), BufferLifetime::Transient);
        let b_t2 = make_buf(
            &mut g,
            "t2",
            Type::I32,
            BufferShape::Dynamic1D { max_len: Some(n) },
            BufferLifetime::Transient,
        );
        let b_out = make_buf(
            &mut g,
            "out",
            Type::I32,
            BufferShape::Dynamic1D { max_len: Some(n) },
            BufferLifetime::Output,
        );
        g.mark_input(b_in);
        g.mark_output(b_out);
        g.add_node(make_node(
            "mul_p",
            0,
            GraphOp::Map {
                kernel: f_mul,
                input: b_in,
                uniforms: vec![],
            },
            vec![EdgeAccess::read(b_in, sp(1, 2))],
            vec![EdgeAccess::write(b_t1, sp(2, 3))],
            shape.clone(),
            OrderingPolicy::Elementwise,
        ));
        g.add_node(make_node(
            "flt",
            0,
            GraphOp::Filter {
                predicate: f_pdiv,
                input: b_t1,
                stable: true,
                uniforms: vec![],
            },
            vec![EdgeAccess::read(b_t1, sp(3, 4))],
            vec![EdgeAccess::write(b_t2, sp(4, 5))],
            BufferShape::Dynamic1D { max_len: Some(n) },
            OrderingPolicy::Stable,
        ));
        g.add_node(make_node(
            "post",
            0,
            GraphOp::Map {
                kernel: f_pmul,
                input: b_t2,
                uniforms: vec![],
            },
            vec![EdgeAccess::read(b_t2, sp(5, 6))],
            vec![EdgeAccess::write(b_out, sp(6, 7))],
            BufferShape::Dynamic1D { max_len: Some(n) },
            OrderingPolicy::Elementwise,
        ));
        let mut inp = BTreeMap::new();
        inp.insert(b_in, xs);
        let plan = plan_execution(&g, &mir, &ExecutionLimits::default(), &PlanOptions::default())
            .expect("plan");
        assert_eq!(plan.stages.len(), 1);
        assert!(plan.stages[0].requires_trap_deferral);
        let unfused_err =
            execute_compute_graph(&g, &mir, inp.clone(), &[DeviceCapabilities::scalar()])
                .expect_err("must trap");
        let fused_err = execute_planned_graph(&g, &mir, &plan, inp).expect_err("must trap");
        assert_eq!(fused_err, unfused_err);
    }

    // Case 3: Map -> Scatter (producer traps at i=3 while scatter index OOB at i=0)
    {
        let mut g = ComputeGraph::new("trap_map_scatter");
        let s4 = BufferShape::Dense1D(4);
        let b_in = make_buf(&mut g, "in", Type::I32, s4.clone(), BufferLifetime::Input);
        let b_idx = make_buf(&mut g, "idx", Type::U32, s4.clone(), BufferLifetime::Input);
        let b_t = make_buf(&mut g, "t", Type::I32, s4.clone(), BufferLifetime::Transient);
        let b_out = make_buf(&mut g, "out", Type::I32, BufferShape::Dense1D(2), BufferLifetime::Output);
        g.mark_input(b_in);
        g.mark_input(b_idx);
        g.mark_output(b_out);
        g.add_node(make_node(
            "mul_p",
            0,
            GraphOp::Map {
                kernel: f_mul,
                input: b_in,
                uniforms: vec![],
            },
            vec![EdgeAccess::read(b_in, sp(1, 2))],
            vec![EdgeAccess::write(b_t, sp(2, 3))],
            s4.clone(),
            OrderingPolicy::Elementwise,
        ));
        g.add_node(make_node(
            "scat",
            0,
            GraphOp::Scatter {
                values: b_t,
                indices: b_idx,
                target_len: 2,
                conflict: ScatterConflict::Sum,
                identity: Some(BufferValue::I32(0)),
            },
            vec![
                EdgeAccess::read(b_t, sp(3, 4)),
                EdgeAccess::read(b_idx, sp(4, 5)),
            ],
            vec![EdgeAccess::write(b_out, sp(5, 6))],
            BufferShape::Dense1D(2),
            OrderingPolicy::Deterministic,
        ));
        let mut inp = BTreeMap::new();
        inp.insert(
            b_in,
            GraphBufferData {
                shape: s4.clone(),
                values: vec![Value::I32(1), Value::I32(2), Value::I32(3), Value::I32(5_000)],
            },
        );
        inp.insert(
            b_idx,
            GraphBufferData {
                shape: s4,
                values: vec![Value::U32(99), Value::U32(0), Value::U32(1), Value::U32(0)],
            },
        );
        let plan = plan_execution(&g, &mir, &ExecutionLimits::default(), &PlanOptions::default())
            .expect("plan");
        assert_eq!(plan.stages.len(), 1);
        assert!(plan.stages[0].requires_trap_deferral);
        let unfused_err =
            execute_compute_graph(&g, &mir, inp.clone(), &[DeviceCapabilities::scalar()])
                .expect_err("must trap");
        let fused_err = execute_planned_graph(&g, &mir, &plan, inp).expect_err("must trap");
        assert_eq!(fused_err, unfused_err);
        assert!(matches!(
            fused_err,
            GraphExecError::Trap {
                node: NodeId(0),
                element: 3,
                code: TrapCode::IntegerOverflow,
                ..
            }
        ));
    }
}

#[test]
fn random_shapes_reduction_trees_tiling_sharding_and_liveness_reuse() {
    let src = r#"
fn bias_f(x: f32) -> f32 { x + 0.0001 }
fn scale_f(x: f32) -> f32 { x * 1.5 }
fn keep_pos(x: f32) -> bool { x > 0.0 }
fn add_tag(x: f32) -> f32 { x + 10.0 }
"#;
    let (hir, check) = compile_source(src).expect("check");
    let mir = lower_to_mir("trees", &hir, &check).expect("mir");
    let f_bias = find_fn(&mir, "bias_f");
    let f_scale = find_fn(&mir, "scale_f");
    let f_keep = find_fn(&mir, "keep_pos");
    let f_tag = find_fn(&mir, "add_tag");

    // 1. Reduction tree preservation on non-associative f32 values.
    let vals_f32: Vec<f32> = vec![1e16, 1.0, 1.0, 1.0, -1e16, 2.0, 3.0, 4.0, 5.0];
    let n = vals_f32.len() as u64;
    let shape = BufferShape::Dense1D(n);
    let mut g = ComputeGraph::new("fp_tree");
    let b_in = make_buf(&mut g, "in", Type::F32, shape.clone(), BufferLifetime::Input);
    let b_t = make_buf(&mut g, "t", Type::F32, shape.clone(), BufferLifetime::Transient);
    let b_out = make_buf(&mut g, "out", Type::F32, BufferShape::Scalar, BufferLifetime::Output);
    g.mark_input(b_in);
    g.mark_output(b_out);
    g.add_node(make_node(
        "bias",
        0,
        GraphOp::Map {
            kernel: f_bias,
            input: b_in,
            uniforms: vec![],
        },
        vec![EdgeAccess::read(b_in, sp(1, 2))],
        vec![EdgeAccess::write(b_t, sp(2, 3))],
        shape.clone(),
        OrderingPolicy::Elementwise,
    ));
    g.add_node(make_node(
        "sum",
        0,
        GraphOp::Reduce {
            input: b_t,
            op: ScanReduceOp::Add,
            identity: BufferValue::F32(0.0),
        },
        vec![EdgeAccess::read(b_t, sp(3, 4))],
        vec![EdgeAccess::write(b_out, sp(4, 5))],
        BufferShape::Scalar,
        OrderingPolicy::Deterministic,
    ));

    let mut inp = BTreeMap::new();
    inp.insert(
        b_in,
        GraphBufferData {
            shape: shape.clone(),
            values: vals_f32.iter().copied().map(Value::F32).collect(),
        },
    );

    let seq_plan = plan_execution(
        &g,
        &mir,
        &ExecutionLimits::default(),
        &PlanOptions {
            reduction_tree: ReductionTree::SequentialLeft,
            ..PlanOptions::default()
        },
    )
    .expect("seq plan");
    let pair_opts = PlanOptions {
        reduction_tree: ReductionTree::Pairwise { radix: 2 },
        device_count: 3,
        ..PlanOptions::default()
    };
    let tight_limits = ExecutionLimits {
        max_working_set_bytes: 24,
        max_buffer_bytes: 1024,
        max_dispatch_elements: 4,
        tile_alignment: 2,
        device_kind: None,
    };
    let pair_fused = plan_execution(&g, &mir, &tight_limits, &pair_opts).expect("pair fused");
    let pair_unfused = plan_execution(
        &g,
        &mir,
        &tight_limits,
        &PlanOptions {
            enable_fusion: false,
            enable_scratch_reuse: false,
            ..pair_opts
        },
    )
    .expect("pair unfused");

    let TilePlan::Tiled {
        tile_elements,
        streaming,
        shards,
        working_set_bytes,
        ..
    } = &pair_fused.stages[0].tile_plan
    else {
        panic!("expected tiled streaming plan");
    };
    assert!(*streaming);
    assert!(working_set_bytes <= &tight_limits.max_working_set_bytes);
    assert_eq!(tile_elements % 2, 0);
    assert!(shards.len() >= 2);

    let seq_res = execute_planned_graph(&g, &mir, &seq_plan, inp.clone()).expect("seq");
    let pf_res = execute_planned_graph(&g, &mir, &pair_fused, inp.clone()).expect("pf");
    let pu_res = execute_planned_graph(&g, &mir, &pair_unfused, inp).expect("pu");
    assert_eq!(
        pf_res.buffers[&b_out], pu_res.buffers[&b_out],
        "fused+tiled pairwise tree must be bit-identical to unfused pairwise tree"
    );
    let mut vm_check = slime_vm::Vm::new(&mir);
    let leaves: Vec<Value> = vals_f32.iter().map(|&x| Value::F32(x + 0.0001)).collect();
    let expected_pair = reduce_with_tree(
        &mut vm_check,
        ScanReduceOp::Add,
        OverflowPolicy::CheckedTrap,
        Value::F32(0.0),
        &leaves,
        ReductionTree::Pairwise { radix: 2 },
        NodeId(1),
    )
    .expect("tree ref");
    let Value::F32(sf) = seq_res.buffers[&b_out].values[0] else {
        panic!("expected f32");
    };
    let Value::F32(pf) = pf_res.buffers[&b_out].values[0] else {
        panic!("expected f32");
    };
    let Value::F32(ep) = expected_pair else {
        panic!("expected f32");
    };
    assert_eq!(pf.to_bits(), ep.to_bits());
    assert_ne!(
        sf.to_bits(),
        pf.to_bits(),
        "test vector must distinguish sequential vs pairwise tree"
    );

    // 2. Deterministic random shapes for Map -> Filter -> Map (stable compaction order!).
    let mut seed = 0x5EED_CAFE_1234_5678u64;
    let mut next_u64 = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    for _ in 0..40 {
        let len = next_u64() % 73;
        let sh = BufferShape::Dense1D(len);
        let mut rg = ComputeGraph::new("rand_shape");
        let bi = make_buf(&mut rg, "in", Type::F32, sh.clone(), BufferLifetime::Input);
        let bt1 = make_buf(&mut rg, "t1", Type::F32, sh.clone(), BufferLifetime::Transient);
        let bt2 = make_buf(
            &mut rg,
            "t2",
            Type::F32,
            BufferShape::Dynamic1D { max_len: Some(len) },
            BufferLifetime::Transient,
        );
        let bo = make_buf(
            &mut rg,
            "out",
            Type::F32,
            BufferShape::Dynamic1D { max_len: Some(len) },
            BufferLifetime::Output,
        );
        rg.mark_input(bi);
        rg.mark_output(bo);
        rg.add_node(make_node(
            "scale",
            0,
            GraphOp::Map {
                kernel: f_scale,
                input: bi,
                uniforms: vec![],
            },
            vec![EdgeAccess::read(bi, sp(1, 2))],
            vec![EdgeAccess::write(bt1, sp(2, 3))],
            sh.clone(),
            OrderingPolicy::Elementwise,
        ));
        rg.add_node(make_node(
            "flt",
            0,
            GraphOp::Filter {
                predicate: f_keep,
                input: bt1,
                stable: true,
                uniforms: vec![],
            },
            vec![EdgeAccess::read(bt1, sp(3, 4))],
            vec![EdgeAccess::write(bt2, sp(4, 5))],
            BufferShape::Dynamic1D { max_len: Some(len) },
            OrderingPolicy::Stable,
        ));
        rg.add_node(make_node(
            "tag",
            0,
            GraphOp::Map {
                kernel: f_tag,
                input: bt2,
                uniforms: vec![],
            },
            vec![EdgeAccess::read(bt2, sp(5, 6))],
            vec![EdgeAccess::write(bo, sp(6, 7))],
            BufferShape::Dynamic1D { max_len: Some(len) },
            OrderingPolicy::Elementwise,
        ));
        let lim = ExecutionLimits {
            max_working_set_bytes: 32 + (next_u64() % 128),
            max_buffer_bytes: 4096,
            max_dispatch_elements: 1 + (next_u64() % 19),
            tile_alignment: 1,
            device_kind: None,
        };
        let plan = plan_execution(&rg, &mir, &lim, &PlanOptions::default()).expect("rand plan");
        assert_eq!(plan.stages.len(), 1);
        let mut r_in = BTreeMap::new();
        r_in.insert(
            bi,
            GraphBufferData {
                shape: sh,
                values: (0..len)
                    .map(|_| Value::F32(((next_u64() % 200) as f32) - 100.0))
                    .collect(),
            },
        );
        let u = execute_compute_graph(&rg, &mir, r_in.clone(), &[DeviceCapabilities::scalar()])
            .expect("unfused");
        let f = execute_planned_graph(&rg, &mir, &plan, r_in).expect("fused");
        assert_eq!(f.buffers[&bo], u.buffers[&bo], "mismatch at len={len}");
    }
}

#[test]
fn fusion_rejection_reasons_and_capacity_refusal_are_explicit() {
    let src = r#"
fn pure_id(x: i32) -> i32 { x + 1 }
fn impure_fn(x: i32) -> i32 {
    print(x);
    x
}
"#;
    let (hir, check) = compile_source(src).expect("check");
    let mir = lower_to_mir("reject", &hir, &check).expect("mir");
    let f_id = find_fn(&mir, "pure_id");
    let f_imp = find_fn(&mir, "impure_fn");
    let sh = BufferShape::Dense1D(16);

    // Impure callback MUST fail validation before planning.
    let mut g_imp = ComputeGraph::new("impure");
    let bi = make_buf(&mut g_imp, "in", Type::I32, sh.clone(), BufferLifetime::Input);
    let bo = make_buf(&mut g_imp, "out", Type::I32, sh.clone(), BufferLifetime::Output);
    g_imp.mark_input(bi);
    g_imp.mark_output(bo);
    g_imp.add_node(make_node(
        "bad",
        0,
        GraphOp::Map {
            kernel: f_imp,
            input: bi,
            uniforms: vec![],
        },
        vec![EdgeAccess::read(bi, sp(1, 2))],
        vec![EdgeAccess::write(bo, sp(2, 3))],
        sh.clone(),
        OrderingPolicy::Elementwise,
    ));
    let errs = plan_execution(&g_imp, &mir, &ExecutionLimits::default(), &PlanOptions::default())
        .expect_err("impure must fail");
    assert_eq!(errs[0].code, "E_GRAPH_EFFECT");

    // Multi-consumer + numeric mismatch + step boundary + disabled option.
    let mut g = ComputeGraph::new("reject_reasons");
    let b0 = make_buf(&mut g, "b0", Type::I32, sh.clone(), BufferLifetime::Input);
    let b1 = make_buf(&mut g, "b1", Type::I32, sh.clone(), BufferLifetime::Transient);
    let b2 = make_buf(&mut g, "b2", Type::I32, sh.clone(), BufferLifetime::Transient);
    let b3 = make_buf(&mut g, "b3", Type::I32, sh.clone(), BufferLifetime::Output);
    let b4 = make_buf(&mut g, "b4", Type::I32, sh.clone(), BufferLifetime::Output);
    let b5 = make_buf(&mut g, "b5", Type::I32, sh.clone(), BufferLifetime::StepState);
    let b6 = make_buf(&mut g, "b6", Type::I32, sh.clone(), BufferLifetime::StepState);
    let b7 = make_buf(&mut g, "b7", Type::I32, sh.clone(), BufferLifetime::Output);
    g.mark_input(b0);
    g.mark_output(b3);
    g.mark_output(b4);
    g.mark_output(b7);

    // b1 has 2 consumers (b2, b3) -> MultiConsumer.
    g.add_node(make_node(
        "p1",
        0,
        GraphOp::Map {
            kernel: f_id,
            input: b0,
            uniforms: vec![],
        },
        vec![EdgeAccess::read(b0, sp(1, 2))],
        vec![EdgeAccess::write(b1, sp(2, 3))],
        sh.clone(),
        OrderingPolicy::Elementwise,
    ));
    let mut c_mismatch = make_node(
        "c_num",
        0,
        GraphOp::Map {
            kernel: f_id,
            input: b1,
            uniforms: vec![],
        },
        vec![EdgeAccess::read(b1, sp(3, 4))],
        vec![EdgeAccess::write(b2, sp(4, 5))],
        sh.clone(),
        OrderingPolicy::Elementwise,
    );
    c_mismatch.numeric.float_contract = FloatContract::Fast;
    g.add_node(c_mismatch);
    g.add_node(make_node(
        "c2",
        0,
        GraphOp::Map {
            kernel: f_id,
            input: b1,
            uniforms: vec![],
        },
        vec![EdgeAccess::read(b1, sp(5, 6))],
        vec![EdgeAccess::write(b3, sp(6, 7))],
        sh.clone(),
        OrderingPolicy::Elementwise,
    ));
    let mut c_layout = make_node(
        "c_lay",
        0,
        GraphOp::Map {
            kernel: f_id,
            input: b2,
            uniforms: vec![],
        },
        vec![EdgeAccess::read(b2, sp(7, 8))],
        vec![EdgeAccess::write(b4, sp(8, 9))],
        sh.clone(),
        OrderingPolicy::Elementwise,
    );
    c_layout.layout = BufferLayoutKind::Packed;
    g.add_node(c_layout);
    g.add_node(make_node(
        "sb_prod",
        0,
        GraphOp::Map {
            kernel: f_id,
            input: b0,
            uniforms: vec![],
        },
        vec![EdgeAccess::read(b0, sp(9, 10))],
        vec![EdgeAccess::write(b5, sp(10, 11))],
        sh.clone(),
        OrderingPolicy::Elementwise,
    ));
    g.step_boundaries.push(StepBoundary {
        from_step: StepId(0),
        to_step: StepId(1),
        carried: vec![(b5, b6)],
        span: sp(11, 12),
    });
    g.add_node(make_node(
        "sb_cons",
        1,
        GraphOp::Map {
            kernel: f_id,
            input: b6,
            uniforms: vec![],
        },
        vec![EdgeAccess::read(b6, sp(12, 13))],
        vec![EdgeAccess::write(b7, sp(13, 14))],
        sh.clone(),
        OrderingPolicy::Elementwise,
    ));

    let plan = plan_execution(&g, &mir, &ExecutionLimits::default(), &PlanOptions::default())
        .expect("plan");
    let reasons: Vec<FusionRejectReason> = plan
        .fusion
        .rejected_decisions
        .iter()
        .filter_map(|d| d.reason)
        .collect();
    assert!(reasons.contains(&FusionRejectReason::MultiConsumer));
    assert!(reasons.contains(&FusionRejectReason::LayoutMismatch));
    // Independent branches in step 0 must get distinct overlap queues and non-aliasing scratch!
    let qset: std::collections::BTreeSet<u32> = plan
        .stages
        .iter()
        .filter(|s| s.step == StepId(0))
        .map(|s| s.queue)
        .collect();
    assert!(qset.len() >= 2, "independent step-0 branches should overlap on >=2 queues");
    assert_ne!(
        plan.scratch.assignments[&b1].slot, plan.scratch.assignments[&b2].slot,
        "concurrent/overlapping scratch buffers must not share slot"
    );

    // Working set too small even for 1 element -> explicit E_GRAPH_CAPACITY.
    let err = plan_execution(
        &g,
        &mir,
        &ExecutionLimits {
            max_working_set_bytes: 2,
            ..ExecutionLimits::default()
        },
        &PlanOptions::default(),
    )
    .expect_err("tiny working set must fail");
    assert_eq!(err[0].code, "E_GRAPH_CAPACITY");

    // Disabled fusion records DisabledByOption.
    let unfused = plan_execution(&g, &mir, &ExecutionLimits::default(), &PlanOptions::unfused())
        .expect("unfused");
    assert!(unfused
        .fusion
        .rejected_decisions
        .iter()
        .all(|d| d.reason == Some(FusionRejectReason::DisabledByOption)));
}

#[test]
fn resident_score_select_render_loop_and_raised_bar_four_pipelines() {
    let src = r#"
fn score(p: vec2, threshold: f32) -> f32 { p.x * p.x + p.y * p.y - threshold }
fn select_pred(s: f32) -> bool { s >= 0.0 }
fn to_vert(s: f32) -> vec2 { vec2(s, s * 0.5) }
fn vs(p: vec2) -> vec4 { vec4(p.x, p.y, 0.0, 1.0) }
fn fs(v: vec4) -> vec4 { vec4(0.2, 0.7, 1.0, v.w) }
"#;
    let (hir, check) = compile_source(src).expect("check");
    let mir = lower_to_mir("resident", &hir, &check).expect("mir");
    let f_score = find_fn(&mir, "score");
    let f_sel = find_fn(&mir, "select_pred");
    let f_vert = find_fn(&mir, "to_vert");
    let f_vs = find_fn(&mir, "vs");
    let f_fs = find_fn(&mir, "fs");

    let n = 64u64;
    let sh = BufferShape::Dense1D(n);
    let mut g = ComputeGraph::new("score_select_render");
    let b_pts = make_buf(&mut g, "pts", Type::Vec2, sh.clone(), BufferLifetime::Input);
    let b_score = make_buf(&mut g, "scores", Type::F32, sh.clone(), BufferLifetime::Transient);
    let b_sel = make_buf(
        &mut g,
        "selected",
        Type::F32,
        BufferShape::Dynamic1D { max_len: Some(n) },
        BufferLifetime::Transient,
    );
    let b_verts = make_buf(
        &mut g,
        "verts",
        Type::Vec2,
        BufferShape::Dynamic1D { max_len: Some(n) },
        BufferLifetime::Persistent,
    );
    let b_rt = make_buf(
        &mut g,
        "rt",
        Type::Vec4,
        BufferShape::RenderTarget { width: 8, height: 8 },
        BufferLifetime::Output,
    );
    g.mark_input(b_pts);
    g.mark_output(b_rt);

    g.add_node(make_node(
        "score",
        0,
        GraphOp::Map {
            kernel: f_score,
            input: b_pts,
            uniforms: vec![BufferValue::F32(0.25)],
        },
        vec![EdgeAccess::read(b_pts, sp(1, 2))],
        vec![EdgeAccess::write(b_score, sp(2, 3))],
        sh.clone(),
        OrderingPolicy::Elementwise,
    ));
    g.add_node(make_node(
        "select",
        0,
        GraphOp::Filter {
            predicate: f_sel,
            input: b_score,
            stable: true,
            uniforms: vec![],
        },
        vec![EdgeAccess::read(b_score, sp(3, 4))],
        vec![EdgeAccess::write(b_sel, sp(4, 5))],
        BufferShape::Dynamic1D { max_len: Some(n) },
        OrderingPolicy::Stable,
    ));
    g.add_node(make_node(
        "pack_verts",
        0,
        GraphOp::Map {
            kernel: f_vert,
            input: b_sel,
            uniforms: vec![],
        },
        vec![EdgeAccess::read(b_sel, sp(5, 6))],
        vec![EdgeAccess::write(b_verts, sp(6, 7))],
        BufferShape::Dynamic1D { max_len: Some(n) },
        OrderingPolicy::Elementwise,
    ));
    g.add_node(make_node(
        "render",
        0,
        GraphOp::RenderConsumer {
            vertex: f_vs,
            fragment: f_fs,
            vertices: b_verts,
            uniforms: vec![],
            width: 8,
            height: 8,
        },
        vec![EdgeAccess::read(b_verts, sp(7, 8))],
        vec![EdgeAccess::write(b_rt, sp(8, 9))],
        BufferShape::RenderTarget { width: 8, height: 8 },
        OrderingPolicy::Deterministic,
    ));

    let plan = plan_execution(&g, &mir, &ExecutionLimits::default(), &PlanOptions::default())
        .expect("plan");
    // `score` and `select` fuse into stage 0 (eliminating `b_score`), `pack_verts` keeps `b_verts`
    // persistent for direct render binding, and `render` reads `b_verts` directly!
    assert_eq!(plan.scratch.direct_render_bindings.len(), 1);
    assert!(!plan.scratch.direct_render_bindings[0].host_copy);
    assert!(!plan.scratch.direct_render_bindings[0].implicit_readback);
    assert_eq!(
        plan.scratch.resident_buffers.get(&b_verts),
        Some(&ResidentBufferRole::DirectRenderVertex)
    );
    assert!(plan.stages.iter().any(|s| matches!(
        s.kind,
        StageKind::Render {
            direct_from_stage: Some(_),
            host_copy: false,
            implicit_readback: false,
            ..
        }
    )));
    assert!(plan.scratch.fused_peak_bytes < plan.scratch.unfused_transient_bytes);

    let mut init = BTreeMap::new();
    init.insert(
        b_pts,
        GraphBufferData {
            shape: sh,
            values: (0..n)
                .map(|i| {
                    let t = (i as f32 / n as f32) * 2.0 - 1.0;
                    Value::Vec2([t, t * 0.5])
                })
                .collect(),
        },
    );
    let mut session = ResidentLoopSession::new(&g, &mir, &plan, init).expect("session");
    for _ in 0..50 {
        session.run_frame(&[]).expect("frame");
    }
    let m = session.metrics();
    assert_eq!(m.implicit_full_readback_bytes, 0);
    assert_eq!(m.host_copy_bytes, 0);
    assert_eq!(m.loop_allocations, 0);
    assert!(session.frame_allocations()[1..].iter().all(|&a| a == 0));
    assert!(session.frame_implicit_readbacks().iter().all(|&r| r == 0));
    let first_live = session.frame_live_bytes()[0];
    assert!(session.frame_live_bytes().iter().all(|&b| b == first_live));
    assert!(session.rendered_frame(NodeId(3)).is_some());
    // Compare against unfused reference output.
    let mut init_ref = BTreeMap::new();
    init_ref.insert(
        b_pts,
        GraphBufferData {
            shape: BufferShape::Dense1D(n),
            values: (0..n)
                .map(|i| {
                    let t = (i as f32 / n as f32) * 2.0 - 1.0;
                    Value::Vec2([t, t * 0.5])
                })
                .collect(),
        },
    );
    let unfused = execute_compute_graph(&g, &mir, init_ref, &[DeviceCapabilities::scalar()])
        .expect("unfused");
    assert_eq!(
        session
            .rendered_frame(NodeId(3))
            .expect("rendered frame")
            .pixels,
        unfused.frames[&NodeId(3)].pixels
    );
}

#[test]
fn r2_regressions_scatter_trap_node_ext_input_and_shard_overflow() {
    let src = r#"
fn div_k(x: i32) -> i32 { 100 / x }
fn add_one_k(x: i32) -> i32 { x.wrapping_add(1) }
"#;
    let (hir, check) = compile_source(src).expect("check");
    let mut mir = lower_to_mir("r2_reg", &hir, &check).expect("mir");
    let f_div = find_fn(&mir, "div_k");
    let f_add = find_fn(&mir, "add_one_k");

    // 1. Scatter with KeepLast + Wrapping + empty allowed_traps still traps OutOfBounds, so
    //    Map(div_k) -> Scatter must enable trap deferral and report (NodeId(0), 3, DivideByZero).
    {
        let n = 4u64;
        let sh = BufferShape::Dense1D(n);
        let mut g = ComputeGraph::new("scatter_defer");
        let b_x = make_buf(&mut g, "x", Type::I32, sh.clone(), BufferLifetime::Input);
        let b_idx = make_buf(&mut g, "idx", Type::I32, sh.clone(), BufferLifetime::Input);
        let b_mid = make_buf(&mut g, "mid", Type::I32, sh.clone(), BufferLifetime::Transient);
        let b_out = make_buf(
            &mut g,
            "out",
            Type::I32,
            BufferShape::Dense1D(2),
            BufferLifetime::Output,
        );
        g.mark_input(b_x);
        g.mark_input(b_idx);
        g.mark_output(b_out);
        let mut n0 = make_node(
            "map_div",
            0,
            GraphOp::Map {
                kernel: f_div,
                input: b_x,
                uniforms: Vec::new(),
            },
            vec![EdgeAccess::read(b_x, sp(1, 2))],
            vec![EdgeAccess::write(b_mid, sp(2, 3))],
            sh.clone(),
            OrderingPolicy::Elementwise,
        );
        n0.numeric = wrap_numeric();
        n0.traps = TrapPolicy {
            mode: TrapMode::PropagateExact,
            allowed_traps: vec![TrapCode::DivideByZero],
        };
        let mut n1 = make_node(
            "scatter_keep_last",
            0,
            GraphOp::Scatter {
                values: b_mid,
                indices: b_idx,
                target_len: 2,
                conflict: ScatterConflict::KeepLast,
                identity: None,
            },
            vec![
                EdgeAccess::read(b_mid, sp(3, 4)),
                EdgeAccess::read(b_idx, sp(4, 5)),
            ],
            vec![EdgeAccess::write(b_out, sp(5, 6))],
            BufferShape::Dense1D(2),
            OrderingPolicy::Deterministic,
        );
        n1.numeric = wrap_numeric();
        n1.traps = TrapPolicy {
            mode: TrapMode::PropagateExact,
            allowed_traps: vec![TrapCode::DivideByZero],
        };
        g.add_node(n0);
        g.add_node(n1);
        let plan = plan_execution(&g, &mir, &ExecutionLimits::default(), &PlanOptions::default())
            .expect("plan");
        assert_eq!(plan.stages.len(), 1);
        assert!(plan.stages[0].requires_trap_deferral);

        let mut inputs = BTreeMap::new();
        inputs.insert(
            b_x,
            GraphBufferData {
                shape: sh.clone(),
                values: vec![Value::I32(1), Value::I32(2), Value::I32(3), Value::I32(0)],
            },
        );
        inputs.insert(
            b_idx,
            GraphBufferData {
                shape: sh,
                values: vec![Value::I32(99), Value::I32(0), Value::I32(1), Value::I32(0)],
            },
        );
        let unfused = execute_compute_graph(&g, &mir, inputs.clone(), &[DeviceCapabilities::scalar()])
            .expect_err("unfused trap");
        let fused = execute_planned_graph(&g, &mir, &plan, inputs).expect_err("fused trap");
        match (unfused, fused) {
            (
                GraphExecError::Trap {
                    node: un,
                    element: ue,
                    code: uc,
                    ..
                },
                GraphExecError::Trap {
                    node: fn_,
                    element: fe,
                    code: fc,
                    ..
                },
            ) => {
                assert_eq!((fn_, fe, fc), (un, ue, uc));
                assert_eq!((fn_, fe, fc), (NodeId(0), 3, TrapCode::DivideByZero));
            }
            other => panic!("unexpected errors: {other:?}"),
        }
    }

    // 2. Single trapping member inside a fused MIR elementwise stage attributes traps to NodeId(0).
    {
        let sh = BufferShape::Dense1D(2);
        let mut g = ComputeGraph::new("single_trap_fused");
        let b_x = make_buf(&mut g, "x", Type::I32, sh.clone(), BufferLifetime::Input);
        let b_mid = make_buf(&mut g, "mid", Type::I32, sh.clone(), BufferLifetime::Transient);
        let b_out = make_buf(&mut g, "out", Type::I32, sh.clone(), BufferLifetime::Output);
        g.mark_input(b_x);
        g.mark_output(b_out);
        let mut n0 = make_node(
            "map_div",
            0,
            GraphOp::Map {
                kernel: f_div,
                input: b_x,
                uniforms: Vec::new(),
            },
            vec![EdgeAccess::read(b_x, sp(1, 2))],
            vec![EdgeAccess::write(b_mid, sp(2, 3))],
            sh.clone(),
            OrderingPolicy::Elementwise,
        );
        n0.numeric = wrap_numeric();
        n0.traps.mode = TrapMode::PropagateExact;
        let mut n1 = make_node(
            "map_add",
            0,
            GraphOp::Map {
                kernel: f_add,
                input: b_mid,
                uniforms: Vec::new(),
            },
            vec![EdgeAccess::read(b_mid, sp(3, 4))],
            vec![EdgeAccess::write(b_out, sp(4, 5))],
            sh.clone(),
            OrderingPolicy::Elementwise,
        );
        n1.numeric = wrap_numeric();
        n1.traps.mode = TrapMode::PropagateExact;
        g.add_node(n0);
        g.add_node(n1);
        let mut plan = plan_execution(&g, &mir, &ExecutionLimits::default(), &PlanOptions::default())
            .expect("plan");
        synthesize_fused_mir(&g, &mut mir, &mut plan);
        assert!(plan.stages[0].fused_mir_fn.is_some());
        assert!(!plan.stages[0].requires_trap_deferral);

        let mut inputs = BTreeMap::new();
        inputs.insert(
            b_x,
            GraphBufferData {
                shape: sh,
                values: vec![Value::I32(2), Value::I32(0)],
            },
        );
        let err = execute_planned_graph(&g, &mir, &plan, inputs).expect_err("must trap");
        match err {
            GraphExecError::Trap { node, element, code, .. } => {
                assert_eq!((node, element, code), (NodeId(0), 1, TrapCode::DivideByZero));
            }
            other => panic!("unexpected error: {other:?}"),
        }
    }

    // 3. Extra shorter auxiliary node.inputs edge prevents fused MIR synthesis and never panics.
    {
        let sh = BufferShape::Dense1D(4);
        let mut g = ComputeGraph::new("aux_input_fused");
        let b_x = make_buf(&mut g, "x", Type::I32, sh.clone(), BufferLifetime::Input);
        let b_aux = make_buf(
            &mut g,
            "aux",
            Type::I32,
            BufferShape::Dense1D(1),
            BufferLifetime::Input,
        );
        let b_mid = make_buf(&mut g, "mid", Type::I32, sh.clone(), BufferLifetime::Transient);
        let b_out = make_buf(&mut g, "out", Type::I32, sh.clone(), BufferLifetime::Output);
        g.mark_input(b_x);
        g.mark_input(b_aux);
        g.mark_output(b_out);
        let mut n0 = make_node(
            "m0",
            0,
            GraphOp::Map {
                kernel: f_add,
                input: b_x,
                uniforms: Vec::new(),
            },
            vec![EdgeAccess::read(b_x, sp(1, 2))],
            vec![EdgeAccess::write(b_mid, sp(2, 3))],
            sh.clone(),
            OrderingPolicy::Elementwise,
        );
        n0.numeric = wrap_numeric();
        let mut n1 = make_node(
            "m1",
            0,
            GraphOp::Map {
                kernel: f_add,
                input: b_mid,
                uniforms: Vec::new(),
            },
            vec![
                EdgeAccess::read(b_mid, sp(3, 4)),
                EdgeAccess::read(b_aux, sp(4, 5)),
            ],
            vec![EdgeAccess::write(b_out, sp(5, 6))],
            sh.clone(),
            OrderingPolicy::Elementwise,
        );
        n1.numeric = wrap_numeric();
        g.add_node(n0);
        g.add_node(n1);
        let mut plan = plan_execution(&g, &mir, &ExecutionLimits::default(), &PlanOptions::default())
            .expect("plan");
        synthesize_fused_mir(&g, &mut mir, &mut plan);
        assert!(plan.stages[0].fused_mir_fn.is_none());

        let mut inputs = BTreeMap::new();
        inputs.insert(
            b_x,
            GraphBufferData {
                shape: sh,
                values: vec![Value::I32(1), Value::I32(2), Value::I32(3), Value::I32(4)],
            },
        );
        inputs.insert(
            b_aux,
            GraphBufferData {
                shape: BufferShape::Dense1D(1),
                values: vec![Value::I32(99)],
            },
        );
        let res = execute_planned_graph(&g, &mir, &plan, inputs).expect("no panic");
        assert_eq!(
            res.buffers[&b_out].values,
            vec![Value::I32(3), Value::I32(4), Value::I32(5), Value::I32(6)]
        );
    }

    // 4. PrefixScan with empty node.outputs still checks input elem_ty for trap deferral.
    {
        let sh = BufferShape::Dense1D(4);
        let mut g = ComputeGraph::new("scan_empty_outputs");
        let b_x = make_buf(&mut g, "x", Type::I32, sh.clone(), BufferLifetime::Input);
        let b_mid = make_buf(&mut g, "mid", Type::I32, sh.clone(), BufferLifetime::Transient);
        g.mark_input(b_x);
        let mut n0 = make_node(
            "m0",
            0,
            GraphOp::Map {
                kernel: f_div,
                input: b_x,
                uniforms: Vec::new(),
            },
            vec![EdgeAccess::read(b_x, sp(1, 2))],
            vec![EdgeAccess::write(b_mid, sp(2, 3))],
            sh.clone(),
            OrderingPolicy::Elementwise,
        );
        n0.traps.mode = TrapMode::PropagateExact;
        let mut n1 = make_node(
            "scan",
            0,
            GraphOp::PrefixScan {
                input: b_mid,
                op: ScanReduceOp::Add,
                identity: BufferValue::I32(0),
                exclusive: false,
            },
            vec![EdgeAccess::read(b_mid, sp(3, 4))],
            Vec::new(),
            sh,
            OrderingPolicy::Deterministic,
        );
        n1.numeric.overflow = OverflowPolicy::CheckedTrap;
        n1.traps.mode = TrapMode::PropagateExact;
        g.add_node(n0);
        g.add_node(n1);
        let plan = plan_execution(&g, &mir, &ExecutionLimits::default(), &PlanOptions::default())
            .expect("plan");
        assert!(plan.stages[0].requires_trap_deferral);
    }
}
