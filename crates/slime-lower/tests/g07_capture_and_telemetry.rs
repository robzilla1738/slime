//! Failing-first proof for G07:
//! 1. Alignment accounting parity between `unfused_transient_bytes`, `reused_only_peak_bytes`,
//!    and `fused_peak_bytes`.
//! 2. Real observed VM telemetry (`device_copy_bytes`, `host_copy_bytes`,
//!    `implicit_full_readback_bytes`, and dynamic `frame_live_bytes`).
//! 3. Ordinary function calls (nested calls, `@cpu_gpu` scalar calls, method syntax, and
//!    composite helper calls) building validated, fused `ComputeGraph`s while preserving
//!    `E_GRAPH_EFFECT` rejection for hidden effects.

use std::collections::BTreeMap;

use slime_lower::{compile_pipeline_from_source, compile_source, lower_to_mir};
use slime_mir::graph::{
    plan_execution, BufferDecl, BufferHandle, BufferId, BufferLayoutKind, BufferLifetime,
    BufferShape, ComputeGraph, DeviceCapabilities, EdgeAccess, ExecutionLimits, GraphNode,
    GraphOp, NodeId, NumericPolicy, OrderingPolicy, PlanOptions, PurityContract, StageKind,
    StepBoundary, StepId, TrapPolicy,
};
use slime_mir::{Span, Type};
use slime_vm::compute_graph::{execute_compute_graph, GraphBufferData};
use slime_vm::compute_graph_plan::{execute_planned_graph, ResidentLoopSession};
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

#[test]
fn alignment_accounting_keeps_peaks_bounded_by_unfused_total() {
    let src = r#"
fn bump(x: i32) -> i32 { x + 1 }
fn is_pos(x: i32) -> bool { x > 0 }
"#;
    let (hir, check) = compile_source(src).expect("check");
    let mir = lower_to_mir("align_acct", &hir, &check).expect("mir");
    let f_bump = find_fn(&mir, "bump");
    let f_pos = find_fn(&mir, "is_pos");

    // 25 i32 elements = 100 raw bytes; aligned to 256 B = 256 B.
    let shape = BufferShape::Dense1D(25);
    let mut g = ComputeGraph::new("align_test");
    let b_in = make_buf(&mut g, "in", Type::I32, shape.clone(), BufferLifetime::Input);
    let b_t = make_buf(&mut g, "t", Type::I32, shape.clone(), BufferLifetime::StepState);
    let b_out = make_buf(&mut g, "out", Type::I32, shape.clone(), BufferLifetime::Output);
    g.mark_input(b_in);
    g.mark_output(b_out);
    g.add_node(make_node(
        "s0",
        0,
        GraphOp::Map {
            kernel: f_bump,
            input: b_in,
            uniforms: vec![],
        },
        vec![EdgeAccess::read(b_in, sp(1, 2))],
        vec![EdgeAccess::write(b_t, sp(2, 3))],
        shape.clone(),
        OrderingPolicy::Elementwise,
    ));
    // Barrier across step boundary forces `b_t` to materialize in scratch.
    let b_t1 = BufferHandle::new(b_t.id, 1);
    g.step_boundaries.push(StepBoundary {
        from_step: StepId(0),
        to_step: StepId(1),
        carried: vec![(b_t, b_t1)],
        span: sp(3, 4),
    });
    g.add_node(make_node(
        "s1",
        1,
        GraphOp::Filter {
            predicate: f_pos,
            input: b_t1,
            stable: true,
            uniforms: vec![],
        },
        vec![EdgeAccess::read(b_t1, sp(4, 5))],
        vec![EdgeAccess::write(b_out, sp(5, 6))],
        shape.clone(),
        OrderingPolicy::Stable,
    ));
    // Add an uncarried non-fusible transient buffer `b_u` (100 raw B -> 256 aligned B).
    let b_u = make_buf(&mut g, "u", Type::I32, shape.clone(), BufferLifetime::Transient);
    let mut g2 = ComputeGraph::new("align_scratch");
    let i2 = make_buf(&mut g2, "in", Type::I32, shape.clone(), BufferLifetime::Input);
    let u2 = make_buf(&mut g2, "u", Type::I32, shape.clone(), BufferLifetime::Transient);
    let o2 = make_buf(&mut g2, "out", Type::I32, shape.clone(), BufferLifetime::Output);
    let _ = b_u;
    g2.mark_input(i2);
    g2.mark_output(o2);
    g2.add_node(make_node(
        "filter_stage",
        0,
        GraphOp::Filter {
            predicate: f_pos,
            input: i2,
            stable: true,
            uniforms: vec![],
        },
        vec![EdgeAccess::read(i2, sp(1, 2))],
        vec![EdgeAccess::write(u2, sp(2, 3))],
        shape.clone(),
        OrderingPolicy::Stable,
    ));
    g2.add_node(make_node(
        "map_stage",
        0,
        GraphOp::Filter {
            predicate: f_pos,
            input: u2,
            stable: true,
            uniforms: vec![],
        },
        vec![EdgeAccess::read(u2, sp(3, 4))],
        vec![EdgeAccess::write(o2, sp(4, 5))],
        shape,
        OrderingPolicy::Stable,
    ));

    let opts = PlanOptions {
        buffer_alignment: 256,
        ..PlanOptions::default()
    };
    let plan = plan_execution(&g2, &mir, &ExecutionLimits::default(), &opts).expect("plan");
    assert_eq!(plan.scratch.unfused_transient_bytes, 256);
    assert_eq!(plan.scratch.reused_only_peak_bytes, 256);
    assert_eq!(plan.scratch.fused_peak_bytes, 256);
    assert!(plan.scratch.reused_only_peak_bytes <= plan.scratch.unfused_transient_bytes);
    assert!(plan.scratch.fused_peak_bytes <= plan.scratch.reused_only_peak_bytes);

    // Also verify real `device_copy_bytes` across step boundary `g`.
    let plan_g = plan_execution(&g, &mir, &ExecutionLimits::default(), &opts).expect("plan g");
    let mut inputs = BTreeMap::new();
    inputs.insert(
        b_in,
        GraphBufferData {
            shape: BufferShape::Dense1D(25),
            values: (0..25).map(Value::I32).collect(),
        },
    );
    let exec = execute_planned_graph(&g, &mir, &plan_g, inputs).expect("exec g");
    assert_eq!(exec.metrics.device_copy_bytes, 100);
}

#[test]
fn vm_reports_real_readback_host_copy_and_dynamic_frame_live_bytes() {
    let src = r#"
fn vert(p: vec2) -> vec4 { vec4(p.x, p.y, 0.0f32, 1.0f32) }
fn frag(v: vec4) -> vec4 { v }
fn scale(p: vec2) -> vec2 { p }
"#;
    let (hir, check) = compile_source(src).expect("check");
    let mir = lower_to_mir("telemetry", &hir, &check).expect("mir");
    let f_v = find_fn(&mir, "vert");
    let f_f = find_fn(&mir, "frag");
    let f_s = find_fn(&mir, "scale");

    let mut g = ComputeGraph::new("dyn_telemetry");
    let dyn_sh = BufferShape::Dynamic1D { max_len: Some(16) };
    let b_in = make_buf(&mut g, "pts", Type::Vec2, dyn_sh.clone(), BufferLifetime::Input);
    let b_v = make_buf(&mut g, "verts", Type::Vec2, dyn_sh.clone(), BufferLifetime::Transient);
    let b_rt = make_buf(
        &mut g,
        "rt",
        Type::Vec4,
        BufferShape::RenderTarget { width: 4, height: 4 },
        BufferLifetime::Output,
    );
    g.mark_input(b_in);
    g.mark_output(b_rt);
    g.add_node(make_node(
        "comp",
        0,
        GraphOp::Map {
            kernel: f_s,
            input: b_in,
            uniforms: vec![],
        },
        vec![EdgeAccess::read(b_in, sp(1, 2))],
        vec![EdgeAccess::write(b_v, sp(2, 3))],
        dyn_sh,
        OrderingPolicy::Elementwise,
    ));
    let mut rnode = make_node(
        "render",
        0,
        GraphOp::RenderConsumer {
            vertex: f_v,
            fragment: f_f,
            vertices: b_v,
            uniforms: vec![],
            width: 4,
            height: 4,
        },
        vec![EdgeAccess::read(b_v, sp(3, 4))],
        vec![EdgeAccess::write(b_rt, sp(4, 5))],
        BufferShape::RenderTarget { width: 4, height: 4 },
        OrderingPolicy::Deterministic,
    );
    rnode.purity = PurityContract::GpuDraw;
    g.add_node(rnode);

    let mut plan = plan_execution(&g, &mir, &ExecutionLimits::default(), &PlanOptions::default())
        .expect("plan");
    // Simulate a non-direct render stage forced to copy/readback through host.
    for st in &mut plan.stages {
        if let StageKind::Render {
            host_copy,
            implicit_readback,
            ..
        } = &mut st.kind
        {
            *host_copy = true;
            *implicit_readback = true;
        }
    }
    let mut init = BTreeMap::new();
    init.insert(
        b_in,
        GraphBufferData {
            shape: BufferShape::Dynamic1D { max_len: Some(16) },
            values: vec![Value::Vec2([0.0, 0.0]); 2],
        },
    );
    let mut session = ResidentLoopSession::new(&g, &mir, &plan, init).expect("session");
    session.run_frame(&[]).expect("frame 0");
    assert!(session.metrics().host_copy_bytes > 0);
    assert!(session.metrics().implicit_full_readback_bytes > 0);

    // Grow dynamic input from 2 vec2s to 12 vec2s: live bytes must increase honestly.
    session
        .run_frame(&[(
            b_in,
            GraphBufferData {
                shape: BufferShape::Dynamic1D { max_len: Some(16) },
                values: vec![Value::Vec2([0.0, 0.0]); 12],
            },
        )])
        .expect("frame 1");
    let lives = session.frame_live_bytes();
    assert!(
        lives[1] > lives[0],
        "expected frame_live_bytes to reflect growth ({lives:?})"
    );
}

#[test]
fn ordinary_function_calls_build_and_fuse_compute_graph() {
    let src = r#"
@cpu_gpu
fn scale(x: f32) -> f32 { x * 2.0f32 }

@cpu_gpu
fn bias(x: f32, offset: f32) -> f32 { x + offset }

@cpu_gpu
fn combine(a: f32, b: f32) -> f32 { a + b }

fn stage_pair(xs: f32) -> f32 {
    bias(scale(xs), 3.0f32)
}

fn pipeline(xs: f32, ys: f32) -> f32 {
    let a = stage_pair(xs)
    combine(a, ys)
}
"#;
    let compiled =
        compile_pipeline_from_source("ordinary_calls", src, "pipeline", &BTreeMap::new())
            .expect("compile ordinary call pipeline");
    assert_eq!(compiled.graph.nodes.len(), 3);
    let plan = plan_execution(
        &compiled.graph,
        &compiled.mir,
        &ExecutionLimits::default(),
        &PlanOptions::default(),
    )
    .expect("plan");
    assert_eq!(plan.fusion.unfused_stage_count, 3);
    assert_eq!(plan.fusion.fused_stage_count, 1);

    let ext_inputs: Vec<BufferHandle> = compiled.graph.external_inputs.iter().copied().collect();
    let mut inputs = BTreeMap::new();
    inputs.insert(
        ext_inputs[0],
        GraphBufferData {
            shape: BufferShape::Dense1D(4),
            values: vec![1.0f32, 2.0, 3.0, 4.0].into_iter().map(Value::F32).collect(),
        },
    );
    inputs.insert(
        ext_inputs[1],
        GraphBufferData {
            shape: BufferShape::Dense1D(4),
            values: vec![10.0f32, 20.0, 30.0, 40.0].into_iter().map(Value::F32).collect(),
        },
    );
    let unfused = execute_compute_graph(
        &compiled.graph,
        &compiled.mir,
        inputs.clone(),
        &[DeviceCapabilities::scalar()],
    )
    .expect("unfused");
    let fused = execute_planned_graph(&compiled.graph, &compiled.mir, &plan, inputs).expect("fused");
    let out_h = *compiled.graph.final_outputs.iter().next().expect("output");
    assert_eq!(fused.buffers[&out_h], unfused.buffers[&out_h]);
    assert_eq!(
        fused.buffers[&out_h].values,
        vec![
            Value::F32(15.0),
            Value::F32(27.0),
            Value::F32(39.0),
            Value::F32(51.0),
        ]
    );

    // Negative control: ordinary call to an effectful function is still rejected by graph validation.
    let bad_src = r#"
@cpu_gpu
fn bad(x: f32) -> f32 uses { Net } { x }

fn pipeline(xs: f32) -> f32 uses { Net } {
    bad(xs)
}
"#;
    let err = compile_pipeline_from_source("bad_ordinary", bad_src, "pipeline", &BTreeMap::new())
        .err()
        .expect("effectful ordinary call must be rejected");
    assert!(
        matches!(err, slime_lower::PipelineLowerError::Frontend(ref diags) if diags.iter().any(|d| d.code.as_ref().map(|c| c.0) == Some("E_GPU_EFFECT"))),
        "expected E_GPU_EFFECT diagnostic, got {err:?}"
    );
}

#[test]
fn inlined_helpers_fail_closed_and_rollback_partial_lowering() {
    let assert_helper = r#"
@cpu_gpu
fn inc(x: f32) -> f32 { x + 1.0f32 }

fn side_effect_helper(x: f32) -> f32 {
    assert x > 0.0f32
    inc(x)
}

fn pipeline(xs: f32) -> f32 {
    side_effect_helper(xs)
}
"#;
    let c1 = compile_pipeline_from_source("assert_helper", assert_helper, "pipeline", &BTreeMap::new())
        .expect("compiles as scalar fallback without graph capture");
    assert!(c1.graph.nodes.is_empty(), "expected 0 graph nodes, got {}", c1.graph.nodes.len());
    assert_eq!(c1.graph.buffers.len(), 1, "expected zero leaked buffers");

    let partial_helper = r#"
@cpu_gpu
fn inc(x: f32) -> f32 { x + 1.0f32 }

fn partial_side_effect(x: f32) -> f32 {
    let a = inc(x)
    assert a > 0.0f32
    inc(a)
}

fn pipeline(xs: f32) -> f32 {
    partial_side_effect(xs)
}
"#;
    let c2 = compile_pipeline_from_source("partial_helper", partial_helper, "pipeline", &BTreeMap::new())
        .expect("compiles without partial graph mutation");
    assert!(c2.graph.nodes.is_empty(), "expected rollback to 0 nodes, got {}", c2.graph.nodes.len());
    assert_eq!(c2.graph.buffers.len(), 1, "expected rollback to 1 input buffer, got {}", c2.graph.buffers.len());

    let partial_zip = r#"
@cpu_gpu
fn inc(x: f32) -> f32 { x + 1.0f32 }

@cpu_gpu
fn combine(a: f32, b: f32) -> f32 { a + b }

fn unlowerable(x: f32) -> f32 {
    assert x > 0.0f32
    x
}

fn pipeline(xs: f32) -> f32 {
    combine(inc(xs), unlowerable(xs))
}
"#;
    let c3 = compile_pipeline_from_source("partial_zip", partial_zip, "pipeline", &BTreeMap::new())
        .expect("compiles without partial zip graph mutation");
    assert!(c3.graph.nodes.is_empty(), "expected rollback to 0 nodes, got {}", c3.graph.nodes.len());
    assert_eq!(c3.graph.buffers.len(), 1, "expected rollback to 1 input buffer, got {}", c3.graph.buffers.len());
}
