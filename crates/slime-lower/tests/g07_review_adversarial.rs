//! Blind adversarial tests for G07 compute graph planning, fusion, memory reuse, and execution.

use std::collections::BTreeMap;

use slime_lower::{compile_source, lower_to_mir};
use slime_mir::graph::{
    plan_execution, synthesize_fused_mir, BufferDecl, BufferHandle, BufferId, BufferLayoutKind,
    BufferLifetime, BufferShape, BufferValue, ComputeGraph, DeviceCapabilities, EdgeAccess,
    ExecutionLimits, GraphNode, GraphOp, NodeId, NumericPolicy, OrderingPolicy, OverflowPolicy,
    PlanOptions, PurityContract, ScanReduceOp, ScatterConflict, StageBarrierKind, StepBoundary,
    StepId, TrapMode, TrapPolicy,
};
use slime_mir::{Span, TrapCode, Type};
use slime_vm::compute_graph::{execute_compute_graph, GraphBufferData, GraphExecError};
use slime_vm::compute_graph_plan::{execute_planned_graph, ResidentLoopSession};
use slime_vm::Value;

fn sp(s: u32, e: u32) -> Span {
    Span::new(0, s, e)
}

fn find_fn(mir: &slime_mir::Module, name: &str) -> Result<slime_mir::FuncId, String> {
    mir.functions
        .iter()
        .find(|f| f.name == name)
        .map(|f| f.id)
        .ok_or_else(|| format!("missing fn `{name}`"))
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

#[test]
fn diamond_zip_preserves_first_observable_trap_order() -> Result<(), String> {
    let src = r#"
fn div_a(x: i32) -> i32 { 100 / x }
fn div_b(x: i32) -> i32 { 200 / x }
fn add_z(a: i32, b: i32) -> i32 { a + b }
"#;
    let (hir, check) = compile_source(src).map_err(|e| format!("compile: {e:?}"))?;
    let mir = lower_to_mir("g07_rev_diamond", &hir, &check).map_err(|e| format!("lower: {e:?}"))?;
    let f_a = find_fn(&mir, "div_a")?;
    let f_b = find_fn(&mir, "div_b")?;
    let f_z = find_fn(&mir, "add_z")?;

    let sh = BufferShape::Dense1D(5);
    let mut g = ComputeGraph::new("diamond_trap");
    let bx = make_buf(&mut g, "x", Type::I32, sh.clone(), BufferLifetime::Input);
    let by = make_buf(&mut g, "y", Type::I32, sh.clone(), BufferLifetime::Input);
    let t1 = make_buf(&mut g, "t1", Type::I32, sh.clone(), BufferLifetime::Transient);
    let t2 = make_buf(&mut g, "t2", Type::I32, sh.clone(), BufferLifetime::Transient);
    let out = make_buf(&mut g, "out", Type::I32, sh.clone(), BufferLifetime::Output);
    g.mark_input(bx);
    g.mark_input(by);
    g.mark_output(out);

    g.add_node(make_node(
        "a",
        0,
        GraphOp::Map {
            kernel: f_a,
            input: bx,
            uniforms: vec![],
        },
        vec![EdgeAccess::read(bx, sp(1, 2))],
        vec![EdgeAccess::write(t1, sp(2, 3))],
        sh.clone(),
        OrderingPolicy::Elementwise,
    ));
    g.add_node(make_node(
        "b",
        0,
        GraphOp::Map {
            kernel: f_b,
            input: by,
            uniforms: vec![],
        },
        vec![EdgeAccess::read(by, sp(3, 4))],
        vec![EdgeAccess::write(t2, sp(4, 5))],
        sh.clone(),
        OrderingPolicy::Elementwise,
    ));
    g.add_node(make_node(
        "z",
        0,
        GraphOp::Zip {
            kernel: f_z,
            inputs: vec![t1, t2],
            uniforms: vec![],
        },
        vec![EdgeAccess::read(t1, sp(5, 6)), EdgeAccess::read(t2, sp(6, 7))],
        vec![EdgeAccess::write(out, sp(7, 8))],
        sh.clone(),
        OrderingPolicy::Elementwise,
    ));

    // b traps earlier by index (i=1), but a (NodeId(0)) runs first unfused and traps at i=3.
    let mut inputs = BTreeMap::new();
    inputs.insert(
        bx,
        GraphBufferData {
            shape: sh.clone(),
            values: vec![Value::I32(1), Value::I32(2), Value::I32(4), Value::I32(0), Value::I32(5)],
        },
    );
    inputs.insert(
        by,
        GraphBufferData {
            shape: sh,
            values: vec![Value::I32(1), Value::I32(0), Value::I32(4), Value::I32(2), Value::I32(5)],
        },
    );

    let plan = plan_execution(&g, &mir, &ExecutionLimits::default(), &PlanOptions::default())
        .map_err(|e| format!("plan: {e:?}"))?;
    assert_eq!(plan.stages.len(), 1);
    assert!(plan.stages[0].requires_trap_deferral);

    let u_err = execute_compute_graph(&g, &mir, inputs.clone(), &[DeviceCapabilities::scalar()])
        .err()
        .ok_or_else(|| "unfused must trap".to_string())?;
    let f_err = execute_planned_graph(&g, &mir, &plan, inputs)
        .err()
        .ok_or_else(|| "fused must trap".to_string())?;
    assert_eq!(f_err, u_err);
    assert!(matches!(
        f_err,
        GraphExecError::Trap {
            node: NodeId(0),
            element: 3,
            code: TrapCode::DivideByZero,
            ..
        }
    ));
    Ok(())
}

#[test]
fn filter_post_map_chain_preserves_trap_order_across_post_maps() -> Result<(), String> {
    let src = r#"
fn id_i(x: i32) -> i32 { x }
fn keep_all(x: i32) -> bool { x >= 0 }
fn p_mul(x: i32) -> i32 { x * 1_000_000 }
fn p_div(x: i32) -> i32 { 100 / x }
"#;
    let (hir, check) = compile_source(src).map_err(|e| format!("compile: {e:?}"))?;
    let mir = lower_to_mir("g07_rev_postmap", &hir, &check).map_err(|e| format!("lower: {e:?}"))?;
    let f_id = find_fn(&mir, "id_i")?;
    let f_keep = find_fn(&mir, "keep_all")?;
    let f_mul = find_fn(&mir, "p_mul")?;
    let f_div = find_fn(&mir, "p_div")?;

    let sh = BufferShape::Dense1D(5);
    let dyn_sh = BufferShape::Dynamic1D { max_len: Some(5) };
    let mut g = ComputeGraph::new("post_map_traps");
    let bi = make_buf(&mut g, "in", Type::I32, sh.clone(), BufferLifetime::Input);
    let t0 = make_buf(&mut g, "t0", Type::I32, sh.clone(), BufferLifetime::Transient);
    let t1 = make_buf(&mut g, "t1", Type::I32, dyn_sh.clone(), BufferLifetime::Transient);
    let t2 = make_buf(&mut g, "t2", Type::I32, dyn_sh.clone(), BufferLifetime::Transient);
    let out = make_buf(&mut g, "out", Type::I32, dyn_sh.clone(), BufferLifetime::Output);
    g.mark_input(bi);
    g.mark_output(out);

    g.add_node(make_node(
        "pre",
        0,
        GraphOp::Map {
            kernel: f_id,
            input: bi,
            uniforms: vec![],
        },
        vec![EdgeAccess::read(bi, sp(1, 2))],
        vec![EdgeAccess::write(t0, sp(2, 3))],
        sh.clone(),
        OrderingPolicy::Elementwise,
    ));
    g.add_node(make_node(
        "flt",
        0,
        GraphOp::Filter {
            predicate: f_keep,
            input: t0,
            stable: true,
            uniforms: vec![],
        },
        vec![EdgeAccess::read(t0, sp(3, 4))],
        vec![EdgeAccess::write(t1, sp(4, 5))],
        dyn_sh.clone(),
        OrderingPolicy::Stable,
    ));
    g.add_node(make_node(
        "post1",
        0,
        GraphOp::Map {
            kernel: f_mul,
            input: t1,
            uniforms: vec![],
        },
        vec![EdgeAccess::read(t1, sp(5, 6))],
        vec![EdgeAccess::write(t2, sp(6, 7))],
        dyn_sh.clone(),
        OrderingPolicy::Elementwise,
    ));
    g.add_node(make_node(
        "post2",
        0,
        GraphOp::Map {
            kernel: f_div,
            input: t2,
            uniforms: vec![],
        },
        vec![EdgeAccess::read(t2, sp(7, 8))],
        vec![EdgeAccess::write(out, sp(8, 9))],
        dyn_sh,
        OrderingPolicy::Elementwise,
    ));

    let mut inputs = BTreeMap::new();
    inputs.insert(
        bi,
        GraphBufferData {
            shape: sh,
            values: vec![Value::I32(1), Value::I32(0), Value::I32(2), Value::I32(5_000), Value::I32(1)],
        },
    );

    let plan = plan_execution(&g, &mir, &ExecutionLimits::default(), &PlanOptions::default())
        .map_err(|e| format!("plan: {e:?}"))?;
    assert_eq!(plan.stages.len(), 1);
    assert!(plan.stages[0].requires_trap_deferral);

    let u_err = execute_compute_graph(&g, &mir, inputs.clone(), &[DeviceCapabilities::scalar()])
        .err()
        .ok_or_else(|| "unfused must trap".to_string())?;
    let f_err = execute_planned_graph(&g, &mir, &plan, inputs)
        .err()
        .ok_or_else(|| "fused must trap".to_string())?;
    assert_eq!(f_err, u_err);
    assert!(matches!(
        f_err,
        GraphExecError::Trap {
            node: NodeId(2),
            element: 3,
            code: TrapCode::IntegerOverflow,
            ..
        }
    ));
    Ok(())
}

#[test]
fn scatter_keep_first_wrapping_defers_oob_and_empty_elementwise_fused_mir_ok() -> Result<(), String> {
    let src = r#"
fn div_k(x: i32) -> i32 { 100 / x }
fn add1_k(x: i32) -> i32 { x + 1 }
"#;
    let (hir, check) = compile_source(src).map_err(|e| format!("compile: {e:?}"))?;
    let mut mir = lower_to_mir("g07_rev_scat", &hir, &check).map_err(|e| format!("lower: {e:?}"))?;
    let f_div = find_fn(&mir, "div_k")?;
    let f_add = find_fn(&mir, "add1_k")?;

    // Map -> Scatter (KeepFirst, Wrapping, allowed_traps=[DivideByZero]) must defer OOB at i=0.
    let s4 = BufferShape::Dense1D(4);
    let mut g = ComputeGraph::new("scat_kf");
    let bi = make_buf(&mut g, "in", Type::I32, s4.clone(), BufferLifetime::Input);
    let bidx = make_buf(&mut g, "idx", Type::U32, s4.clone(), BufferLifetime::Input);
    let t0 = make_buf(&mut g, "t0", Type::I32, s4.clone(), BufferLifetime::Transient);
    let out = make_buf(&mut g, "out", Type::I32, BufferShape::Dense1D(2), BufferLifetime::Output);
    g.mark_input(bi);
    g.mark_input(bidx);
    g.mark_output(out);

    let mut n0 = make_node(
        "div_p",
        0,
        GraphOp::Map {
            kernel: f_div,
            input: bi,
            uniforms: vec![],
        },
        vec![EdgeAccess::read(bi, sp(1, 2))],
        vec![EdgeAccess::write(t0, sp(2, 3))],
        s4.clone(),
        OrderingPolicy::Elementwise,
    );
    n0.numeric.overflow = OverflowPolicy::Wrapping;
    n0.traps = TrapPolicy {
        mode: TrapMode::PropagateExact,
        allowed_traps: vec![TrapCode::DivideByZero],
    };
    let mut n1 = make_node(
        "scat",
        0,
        GraphOp::Scatter {
            values: t0,
            indices: bidx,
            target_len: 2,
            conflict: ScatterConflict::KeepFirst,
            identity: Some(BufferValue::I32(0)),
        },
        vec![EdgeAccess::read(t0, sp(3, 4)), EdgeAccess::read(bidx, sp(4, 5))],
        vec![EdgeAccess::write(out, sp(5, 6))],
        BufferShape::Dense1D(2),
        OrderingPolicy::Deterministic,
    );
    n1.numeric.overflow = OverflowPolicy::Wrapping;
    n1.traps = TrapPolicy {
        mode: TrapMode::PropagateExact,
        allowed_traps: vec![TrapCode::DivideByZero],
    };
    g.add_node(n0);
    g.add_node(n1);

    let mut inp = BTreeMap::new();
    inp.insert(
        bi,
        GraphBufferData {
            shape: s4.clone(),
            values: vec![Value::I32(1), Value::I32(2), Value::I32(4), Value::I32(0)],
        },
    );
    inp.insert(
        bidx,
        GraphBufferData {
            shape: s4,
            values: vec![Value::U32(99), Value::U32(0), Value::U32(1), Value::U32(0)],
        },
    );
    let plan = plan_execution(&g, &mir, &ExecutionLimits::default(), &PlanOptions::default())
        .map_err(|e| format!("plan: {e:?}"))?;
    assert_eq!(plan.stages.len(), 1);
    assert!(plan.stages[0].requires_trap_deferral);
    let u_err = execute_compute_graph(&g, &mir, inp.clone(), &[DeviceCapabilities::scalar()])
        .err()
        .ok_or_else(|| "unfused must trap".to_string())?;
    let f_err = execute_planned_graph(&g, &mir, &plan, inp)
        .err()
        .ok_or_else(|| "fused must trap".to_string())?;
    assert_eq!(f_err, u_err);
    assert!(matches!(
        f_err,
        GraphExecError::Trap {
            node: NodeId(0),
            element: 3,
            code: TrapCode::DivideByZero,
            ..
        }
    ));

    // Zero-length fused MIR elementwise stage executes cleanly.
    let s0 = BufferShape::Dense1D(0);
    let mut ge = ComputeGraph::new("empty_fuse");
    let ei = make_buf(&mut ge, "in", Type::I32, s0.clone(), BufferLifetime::Input);
    let et = make_buf(&mut ge, "t", Type::I32, s0.clone(), BufferLifetime::Transient);
    let eo = make_buf(&mut ge, "out", Type::I32, s0.clone(), BufferLifetime::Output);
    ge.mark_input(ei);
    ge.mark_output(eo);
    ge.add_node(make_node(
        "m0",
        0,
        GraphOp::Map {
            kernel: f_div,
            input: ei,
            uniforms: vec![],
        },
        vec![EdgeAccess::read(ei, sp(1, 2))],
        vec![EdgeAccess::write(et, sp(2, 3))],
        s0.clone(),
        OrderingPolicy::Elementwise,
    ));
    let mut en1 = make_node(
        "m1",
        0,
        GraphOp::Map {
            kernel: f_add,
            input: et,
            uniforms: vec![],
        },
        vec![EdgeAccess::read(et, sp(3, 4))],
        vec![EdgeAccess::write(eo, sp(4, 5))],
        s0.clone(),
        OrderingPolicy::Elementwise,
    );
    en1.numeric.overflow = OverflowPolicy::CheckedTrap;
    ge.nodes[0].traps.mode = TrapMode::Abort;
    en1.traps.mode = TrapMode::Abort;
    ge.add_node(en1);

    let mut pe = plan_execution(&ge, &mir, &ExecutionLimits::default(), &PlanOptions::default())
        .map_err(|e| format!("empty plan: {e:?}"))?;
    let created = synthesize_fused_mir(&ge, &mut mir, &mut pe);
    assert_eq!(created.len(), 1);
    let mut ein = BTreeMap::new();
    ein.insert(
        ei,
        GraphBufferData {
            shape: s0,
            values: vec![],
        },
    );
    let er = execute_planned_graph(&ge, &mir, &pe, ein).map_err(|e| format!("empty exec: {e:?}"))?;
    assert!(er.buffers[&eo].values.is_empty());
    Ok(())
}

#[test]
fn unfused_liveness_reuse_colors_four_stage_chain_and_emits_slot_barriers() -> Result<(), String> {
    let src = r#"
fn step1(x: i32) -> i32 { x + 1 }
fn step2(x: i32) -> i32 { x * 2 }
fn step3(x: i32) -> i32 { x - 3 }
fn step4(x: i32) -> i32 { x + 7 }
"#;
    let (hir, check) = compile_source(src).map_err(|e| format!("compile: {e:?}"))?;
    let mir = lower_to_mir("g07_rev_reuse", &hir, &check).map_err(|e| format!("lower: {e:?}"))?;
    let f1 = find_fn(&mir, "step1")?;
    let f2 = find_fn(&mir, "step2")?;
    let f3 = find_fn(&mir, "step3")?;
    let f4 = find_fn(&mir, "step4")?;

    let sh = BufferShape::Dense1D(128);
    let mut g = ComputeGraph::new("four_stage_reuse");
    let b0 = make_buf(&mut g, "in", Type::I32, sh.clone(), BufferLifetime::Input);
    let t1 = make_buf(&mut g, "t1", Type::I32, sh.clone(), BufferLifetime::Transient);
    let t2 = make_buf(&mut g, "t2", Type::I32, sh.clone(), BufferLifetime::Transient);
    let t3 = make_buf(&mut g, "t3", Type::I32, sh.clone(), BufferLifetime::Transient);
    let bo = make_buf(&mut g, "out", Type::I32, sh.clone(), BufferLifetime::Output);
    g.mark_input(b0);
    g.mark_output(bo);

    for (name, f, i_b, o_b) in [
        ("s1", f1, b0, t1),
        ("s2", f2, t1, t2),
        ("s3", f3, t2, t3),
        ("s4", f4, t3, bo),
    ] {
        g.add_node(make_node(
            name,
            0,
            GraphOp::Map {
                kernel: f,
                input: i_b,
                uniforms: vec![],
            },
            vec![EdgeAccess::read(i_b, sp(1, 2))],
            vec![EdgeAccess::write(o_b, sp(2, 3))],
            sh.clone(),
            OrderingPolicy::Elementwise,
        ));
    }

    let plan = plan_execution(
        &g,
        &mir,
        &ExecutionLimits::default(),
        &PlanOptions {
            enable_fusion: false,
            enable_scratch_reuse: true,
            ..PlanOptions::default()
        },
    )
    .map_err(|e| format!("plan: {e:?}"))?;
    assert_eq!(plan.stages.len(), 4);
    assert_eq!(plan.scratch.slots.len(), 2, "3 sequential intermediates must reuse into 2 slots");
    assert!(plan.scratch.fused_peak_bytes < plan.scratch.unfused_transient_bytes);
    assert_eq!(plan.scratch.assignments[&t1].slot, plan.scratch.assignments[&t3].slot);
    assert!(
        plan.stages.iter().any(|s| s
            .barriers
            .iter()
            .any(|b| b.scratch_slot.is_some()
                && matches!(b.kind, StageBarrierKind::WriteAfterRead | StageBarrierKind::WriteAfterWrite))),
        "reused scratch slot must carry WAR/WAW barrier"
    );

    let mut inp = BTreeMap::new();
    inp.insert(
        b0,
        GraphBufferData {
            shape: sh,
            values: (0..128).map(Value::I32).collect(),
        },
    );
    let u = execute_compute_graph(&g, &mir, inp.clone(), &[DeviceCapabilities::scalar()])
        .map_err(|e| format!("unfused: {e:?}"))?;
    let p = execute_planned_graph(&g, &mir, &plan, inp).map_err(|e| format!("planned: {e:?}"))?;
    assert_eq!(p.buffers[&bo], u.buffers[&bo]);
    Ok(())
}

#[test]
fn resident_loop_two_steps_with_step_boundary_matches_unfused() -> Result<(), String> {
    let src = r#"
fn adv(x: f32) -> f32 { x + 1.0 }
fn scale(x: f32) -> f32 { x * 2.0 }
"#;
    let (hir, check) = compile_source(src).map_err(|e| format!("compile: {e:?}"))?;
    let mir = lower_to_mir("g07_rev_step", &hir, &check).map_err(|e| format!("lower: {e:?}"))?;
    let f_adv = find_fn(&mir, "adv")?;
    let f_scale = find_fn(&mir, "scale")?;

    let sh = BufferShape::Dense1D(8);
    let mut g = ComputeGraph::new("two_step_resident");
    let s0_in = make_buf(&mut g, "s0_in", Type::F32, sh.clone(), BufferLifetime::Input);
    let s0_out = make_buf(&mut g, "s0_out", Type::F32, sh.clone(), BufferLifetime::StepState);
    let s1_in = make_buf(&mut g, "s1_in", Type::F32, sh.clone(), BufferLifetime::StepState);
    let final_out = make_buf(&mut g, "out", Type::F32, sh.clone(), BufferLifetime::Output);
    g.mark_input(s0_in);
    g.mark_output(final_out);

    g.add_node(make_node(
        "n0",
        0,
        GraphOp::Map {
            kernel: f_adv,
            input: s0_in,
            uniforms: vec![],
        },
        vec![EdgeAccess::read(s0_in, sp(1, 2))],
        vec![EdgeAccess::write(s0_out, sp(2, 3))],
        sh.clone(),
        OrderingPolicy::Elementwise,
    ));
    g.step_boundaries.push(StepBoundary {
        from_step: StepId(0),
        to_step: StepId(1),
        carried: vec![(s0_out, s1_in)],
        span: sp(3, 4),
    });
    g.add_node(make_node(
        "n1",
        1,
        GraphOp::Map {
            kernel: f_scale,
            input: s1_in,
            uniforms: vec![],
        },
        vec![EdgeAccess::read(s1_in, sp(4, 5))],
        vec![EdgeAccess::write(final_out, sp(5, 6))],
        sh.clone(),
        OrderingPolicy::Elementwise,
    ));

    let plan = plan_execution(&g, &mir, &ExecutionLimits::default(), &PlanOptions::default())
        .map_err(|e| format!("plan: {e:?}"))?;
    assert_eq!(plan.stages.len(), 2);

    let mut init = BTreeMap::new();
    init.insert(
        s0_in,
        GraphBufferData {
            shape: sh.clone(),
            values: (0..8).map(|i| Value::F32(i as f32)).collect(),
        },
    );
    let mut sess = ResidentLoopSession::new(&g, &mir, &plan, init.clone())
        .map_err(|e| format!("session: {e:?}"))?;
    for _ in 0..20 {
        sess.run_frame(&[]).map_err(|e| format!("frame: {e:?}"))?;
    }
    assert_eq!(sess.metrics().loop_allocations, 0);
    assert_eq!(sess.metrics().implicit_full_readback_bytes, 0);
    assert_eq!(sess.metrics().host_copy_bytes, 0);

    let got = sess
        .read_explicit(final_out)
        .map_err(|e| format!("read_explicit: {e:?}"))?;
    let unfused = execute_compute_graph(&g, &mir, init, &[DeviceCapabilities::scalar()])
        .map_err(|e| format!("unfused: {e:?}"))?;
    assert_eq!(got, unfused.buffers[&final_out]);
    Ok(())
}

#[test]
fn prefix_scan_empty_outputs_int_input_defers_trap() -> Result<(), String> {
    let src = r#"
fn div_k(x: i32) -> i32 { 100 / x }
"#;
    let (hir, check) = compile_source(src).map_err(|e| format!("compile: {e:?}"))?;
    let mir = lower_to_mir("g07_rev_scan", &hir, &check).map_err(|e| format!("lower: {e:?}"))?;
    let f_div = find_fn(&mir, "div_k")?;

    let sh = BufferShape::Dense1D(4);
    let mut g = ComputeGraph::new("scan_empty_out");
    let bi = make_buf(&mut g, "in", Type::I32, sh.clone(), BufferLifetime::Input);
    let t0 = make_buf(&mut g, "t0", Type::I32, sh.clone(), BufferLifetime::Transient);
    g.mark_input(bi);

    g.add_node(make_node(
        "p0",
        0,
        GraphOp::Map {
            kernel: f_div,
            input: bi,
            uniforms: vec![],
        },
        vec![EdgeAccess::read(bi, sp(1, 2))],
        vec![EdgeAccess::write(t0, sp(2, 3))],
        sh.clone(),
        OrderingPolicy::Elementwise,
    ));
    g.add_node(make_node(
        "scan",
        0,
        GraphOp::PrefixScan {
            input: t0,
            op: ScanReduceOp::Mul,
            exclusive: false,
            identity: BufferValue::I32(1),
        },
        vec![EdgeAccess::read(t0, sp(3, 4))],
        vec![],
        sh,
        OrderingPolicy::Deterministic,
    ));

    let plan = plan_execution(&g, &mir, &ExecutionLimits::default(), &PlanOptions::default())
        .map_err(|e| format!("plan: {e:?}"))?;
    assert_eq!(plan.stages.len(), 1);
    assert!(plan.stages[0].requires_trap_deferral);
    Ok(())
}
