//! Wave 2B G07 tests: expanded `synthesize_fused_mir` for `Filter`, `Reduce`,
//! `PrefixScan`, and `Scatter`, plus explicit `lower_explicit_pipeline` parsing
//! of op/exclusive/conflict arguments and safety/alias/trap-reordering guards.

use std::collections::BTreeMap;

use slime_lower::compute_graph::{compile_pipeline_from_source, lower_explicit_pipeline};
use slime_lower::{compile_source, lower_to_mir};
use slime_mir::graph::{
    plan_execution, synthesize_fused_mir, BufferDecl, BufferHandle, BufferId, BufferLayoutKind,
    BufferLifetime, BufferShape, BufferValue, ComputeGraph, EdgeAccess, ExecutionLimits,
    GraphNode, GraphOp, NodeId, NumericPolicy, OrderingPolicy, OverflowPolicy, PlanOptions,
    PurityContract, ScanReduceOp, ScatterConflict, StageKind, StepId, TrapMode, TrapPolicy,
};
use slime_mir::{Span as MirSpan, Type};
use slime_vm::{NullCapabilities, Value, Vm};

fn add_buf(g: &mut ComputeGraph, name: &str, ty: Type, life: BufferLifetime) -> BufferHandle {
    let id = g.add_buffer(BufferDecl {
        id: BufferId(0),
        name: name.into(),
        elem_ty: ty,
        shape: BufferShape::Dynamic1D { max_len: None },
        layout: BufferLayoutKind::Std430,
        lifetime: life,
        byte_capacity: None,
        span: MirSpan::synthetic(),
    });
    BufferHandle::new(id, 0)
}

fn find_fn(mir: &slime_mir::Module, name: &str) -> slime_mir::FuncId {
    mir.functions.iter().find(|f| f.name == name).expect("line 33").id
}

#[test]
fn fuse_filter_short_circuits_post_map_and_executes_in_vm() {
    let src = r#"
@cpu_gpu
fn xor_one(x: i32) -> i32 { x ^ 1 }
@cpu_gpu
fn is_positive(x: i32) -> bool { x > 0 }
@cpu_gpu
fn recip_100(x: i32) -> i32 { 100 / x }
"#;
    let (hir, check) = compile_source(src).expect("line 46");
    let mut mir = lower_to_mir("g07_filter", &hir, &check).expect("line 47");
    let k_add = find_fn(&mir, "xor_one");
    let k_pred = find_fn(&mir, "is_positive");
    let k_post = find_fn(&mir, "recip_100");

    let mut g = ComputeGraph::new("g07_filter_test");
    let b_in = add_buf(&mut g, "in", Type::I32, BufferLifetime::Input);
    let b_p = add_buf(&mut g, "p", Type::I32, BufferLifetime::Transient);
    let b_f = add_buf(&mut g, "f", Type::I32, BufferLifetime::Transient);
    let b_out = add_buf(&mut g, "out", Type::I32, BufferLifetime::Output);
    g.mark_input(b_in);
    g.mark_output(b_out);

    let s = MirSpan::synthetic();
    let wrap = NumericPolicy {
        overflow: OverflowPolicy::Wrapping,
        ..NumericPolicy::default()
    };
    let n0 = g.add_node(GraphNode {
        id: NodeId(0),
        name: "add_one".into(),
        step: StepId(0),
        op: GraphOp::Map {
            kernel: k_add,
            input: b_in,
            uniforms: vec![],
        },
        inputs: vec![EdgeAccess::read(b_in, s)],
        outputs: vec![EdgeAccess::write(b_p, s)],
        after: vec![],
        shape: BufferShape::Dynamic1D { max_len: None },
        layout: BufferLayoutKind::Std430,
        numeric: wrap,
        ordering: OrderingPolicy::Elementwise,
        traps: TrapPolicy::default(),
        purity: PurityContract::Pure,
        lifetime: BufferLifetime::Transient,
        span: s,
    });
    let n1 = g.add_node(GraphNode {
        id: NodeId(0),
        name: "is_positive".into(),
        step: StepId(0),
        op: GraphOp::Filter {
            predicate: k_pred,
            input: b_p,
            stable: true,
            uniforms: vec![],
        },
        inputs: vec![EdgeAccess::read(b_p, s)],
        outputs: vec![EdgeAccess::write(b_f, s)],
        after: vec![n0],
        shape: BufferShape::Dynamic1D { max_len: None },
        layout: BufferLayoutKind::Std430,
        numeric: wrap,
        ordering: OrderingPolicy::Stable,
        traps: TrapPolicy::default(),
        purity: PurityContract::Pure,
        lifetime: BufferLifetime::Transient,
        span: s,
    });
    g.add_node(GraphNode {
        id: NodeId(0),
        name: "recip_100".into(),
        step: StepId(0),
        op: GraphOp::Map {
            kernel: k_post,
            input: b_f,
            uniforms: vec![],
        },
        inputs: vec![EdgeAccess::read(b_f, s)],
        outputs: vec![EdgeAccess::write(b_out, s)],
        after: vec![n1],
        shape: BufferShape::Dynamic1D { max_len: None },
        layout: BufferLayoutKind::Std430,
        numeric: wrap,
        ordering: OrderingPolicy::Elementwise,
        traps: TrapPolicy::default(),
        purity: PurityContract::Pure,
        lifetime: BufferLifetime::Output,
        span: s,
    });

    let mut plan = plan_execution(&g, &mir, &ExecutionLimits::default(), &PlanOptions::default()).expect("line 130");
    let created = synthesize_fused_mir(&g, &mut mir, &mut plan);
    assert_eq!(created.len(), 1, "expected 1 fused Filter MIR function");
    assert!(matches!(plan.stages[0].kind, StageKind::Filter { .. }));
    let fid = plan.stages[0].fused_mir_fn.expect("line 134");

    let mut vm = Vm::new(&mir);
    let mut caps = NullCapabilities;
    // Input 1 -> xor_one -> 0 -> filtered out -> must NOT divide by zero!
    let r_drop = vm.call(fid, vec![Value::I32(1)], &mut caps, None).expect("line 139");
    assert_eq!(r_drop, Value::Tuple(vec![Value::Bool(false), Value::I32(0)]));
    // Input 4 -> xor_one -> 5 -> kept -> 100 / 5 == 20.
    let r_keep = vm.call(fid, vec![Value::I32(4)], &mut caps, None).expect("line 142");
    assert_eq!(r_keep, Value::Tuple(vec![Value::Bool(true), Value::I32(20)]));
}

#[test]
fn fuse_reduce_scan_and_scatter_match_semantics_and_reject_unsafe_scatter() {
    let src = r#"
@cpu_gpu
fn double_val(x: i32) -> i32 { x + x }
@cpu_gpu
fn wrap_div(x: i32) -> i32 { 10 / x }
"#;
    let (hir, check) = compile_source(src).expect("line 154");
    let mut mir = lower_to_mir("g07_rss", &hir, &check).expect("line 155");
    let k_dbl = find_fn(&mir, "double_val");
    let k_div = find_fn(&mir, "wrap_div");
    let s = MirSpan::synthetic();
    let wrap = NumericPolicy {
        overflow: OverflowPolicy::Wrapping,
        ..NumericPolicy::default()
    };

    // 1. Reduce(Max): double(x) folded with Max starting at -100.
    let mut gr = ComputeGraph::new("g07_red");
    let r_in = add_buf(&mut gr, "in", Type::I32, BufferLifetime::Input);
    let r_t = add_buf(&mut gr, "t", Type::I32, BufferLifetime::Transient);
    let r_out = add_buf(&mut gr, "out", Type::I32, BufferLifetime::Output);
    gr.mark_input(r_in);
    gr.mark_output(r_out);
    let rn0 = gr.add_node(GraphNode {
        id: NodeId(0),
        name: "dbl".into(),
        step: StepId(0),
        op: GraphOp::Map { kernel: k_dbl, input: r_in, uniforms: vec![] },
        inputs: vec![EdgeAccess::read(r_in, s)],
        outputs: vec![EdgeAccess::write(r_t, s)],
        after: vec![],
        shape: BufferShape::Dynamic1D { max_len: None },
        layout: BufferLayoutKind::Std430,
        numeric: wrap,
        ordering: OrderingPolicy::Elementwise,
        traps: TrapPolicy::default(),
        purity: PurityContract::Pure,
        lifetime: BufferLifetime::Transient,
        span: s,
    });
    gr.add_node(GraphNode {
        id: NodeId(0),
        name: "red_max".into(),
        step: StepId(0),
        op: GraphOp::Reduce { input: r_t, op: ScanReduceOp::Max, identity: BufferValue::I32(-100) },
        inputs: vec![EdgeAccess::read(r_t, s)],
        outputs: vec![EdgeAccess::write(r_out, s)],
        after: vec![rn0],
        shape: BufferShape::Dynamic1D { max_len: None },
        layout: BufferLayoutKind::Std430,
        numeric: wrap,
        ordering: OrderingPolicy::Deterministic,
        traps: TrapPolicy::default(),
        purity: PurityContract::Pure,
        lifetime: BufferLifetime::Output,
        span: s,
    });
    let mut rplan = plan_execution(&gr, &mir, &ExecutionLimits::default(), &PlanOptions::default()).expect("line 205");
    let r_created = synthesize_fused_mir(&gr, &mut mir, &mut rplan);
    assert_eq!(r_created.len(), 1);
    let rfid = rplan.stages[0].fused_mir_fn.expect("line 208");
    let mut vm = Vm::new(&mir);
    let mut caps = NullCapabilities;
    let mut acc = Value::I32(-100);
    for x in [3, 9, -2, 5] {
        acc = vm.call(rfid, vec![acc, Value::I32(x)], &mut caps, None).expect("line 213");
    }
    assert_eq!(acc, Value::I32(18));

    // 2. PrefixScan(Add): double(x) running sum.
    let mut gs = ComputeGraph::new("g07_scan");
    let s_in = add_buf(&mut gs, "in", Type::I32, BufferLifetime::Input);
    let s_t = add_buf(&mut gs, "t", Type::I32, BufferLifetime::Transient);
    let s_out = add_buf(&mut gs, "out", Type::I32, BufferLifetime::Output);
    gs.mark_input(s_in);
    gs.mark_output(s_out);
    let sn0 = gs.add_node(GraphNode {
        id: NodeId(0),
        name: "dbl".into(),
        step: StepId(0),
        op: GraphOp::Map { kernel: k_dbl, input: s_in, uniforms: vec![] },
        inputs: vec![EdgeAccess::read(s_in, s)],
        outputs: vec![EdgeAccess::write(s_t, s)],
        after: vec![],
        shape: BufferShape::Dynamic1D { max_len: None },
        layout: BufferLayoutKind::Std430,
        numeric: wrap,
        ordering: OrderingPolicy::Elementwise,
        traps: TrapPolicy::default(),
        purity: PurityContract::Pure,
        lifetime: BufferLifetime::Transient,
        span: s,
    });
    gs.add_node(GraphNode {
        id: NodeId(0),
        name: "scan_add".into(),
        step: StepId(0),
        op: GraphOp::PrefixScan {
            input: s_t,
            op: ScanReduceOp::Add,
            exclusive: false,
            identity: BufferValue::I32(0),
        },
        inputs: vec![EdgeAccess::read(s_t, s)],
        outputs: vec![EdgeAccess::write(s_out, s)],
        after: vec![sn0],
        shape: BufferShape::Dynamic1D { max_len: None },
        layout: BufferLayoutKind::Std430,
        numeric: wrap,
        ordering: OrderingPolicy::Associative,
        traps: TrapPolicy::default(),
        purity: PurityContract::Pure,
        lifetime: BufferLifetime::Output,
        span: s,
    });
    let mut splan = plan_execution(&gs, &mir, &ExecutionLimits::default(), &PlanOptions::default()).expect("line 263");
    let s_created = synthesize_fused_mir(&gs, &mut mir, &mut splan);
    assert_eq!(s_created.len(), 1);
    let sfid = splan.stages[0].fused_mir_fn.expect("line 266");
    let mut vm2 = Vm::new(&mir);
    let mut sacc = Value::I32(0);
    let mut prefix = Vec::new();
    for x in [1, 2, 3, 4] {
        sacc = vm2.call(sfid, vec![sacc, Value::I32(x)], &mut caps, None).expect("line 271");
        prefix.push(sacc.clone());
    }
    assert_eq!(prefix, vec![Value::I32(2), Value::I32(6), Value::I32(12), Value::I32(20)]);

    // 3. Scatter with trapping producer MUST be refused (trap-reordering guard).
    let mut gbad = ComputeGraph::new("g07_scatter_trap");
    let b_in = add_buf(&mut gbad, "in", Type::I32, BufferLifetime::Input);
    let b_idx = add_buf(&mut gbad, "idx", Type::U32, BufferLifetime::Input);
    let b_val = add_buf(&mut gbad, "val", Type::I32, BufferLifetime::Transient);
    let b_out = add_buf(&mut gbad, "out", Type::I32, BufferLifetime::Output);
    gbad.buffers[b_out.id.0 as usize].shape = BufferShape::Dense1D(8);
    gbad.mark_input(b_in);
    gbad.mark_input(b_idx);
    gbad.mark_output(b_out);
    let bn0 = gbad.add_node(GraphNode {
        id: NodeId(0),
        name: "div".into(),
        step: StepId(0),
        op: GraphOp::Map { kernel: k_div, input: b_in, uniforms: vec![] },
        inputs: vec![EdgeAccess::read(b_in, s)],
        outputs: vec![EdgeAccess::write(b_val, s)],
        after: vec![],
        shape: BufferShape::Dynamic1D { max_len: None },
        layout: BufferLayoutKind::Std430,
        numeric: NumericPolicy::default(),
        ordering: OrderingPolicy::Elementwise,
        traps: TrapPolicy { mode: TrapMode::PropagateExact, ..TrapPolicy::default() },
        purity: PurityContract::Pure,
        lifetime: BufferLifetime::Transient,
        span: s,
    });
    gbad.add_node(GraphNode {
        id: NodeId(0),
        name: "scatter".into(),
        step: StepId(0),
        op: GraphOp::Scatter {
            values: b_val,
            indices: b_idx,
            target_len: 8,
            conflict: ScatterConflict::KeepLast,
            identity: None,
        },
        inputs: vec![EdgeAccess::read(b_val, s), EdgeAccess::read(b_idx, s)],
        outputs: vec![EdgeAccess::write(b_out, s)],
        after: vec![bn0],
        shape: BufferShape::Dense1D(8),
        layout: BufferLayoutKind::Std430,
        numeric: NumericPolicy::default(),
        ordering: OrderingPolicy::ConflictResolved(ScatterConflict::KeepLast),
        traps: TrapPolicy::default(),
        purity: PurityContract::Pure,
        lifetime: BufferLifetime::Output,
        span: s,
    });
    let mut bplan = plan_execution(&gbad, &mir, &ExecutionLimits::default(), &PlanOptions::default()).expect("line 326");
    let b_created = synthesize_fused_mir(&gbad, &mut mir, &mut bplan);
    assert_eq!(bplan.stages.len(), 1, "expected fused Scatter stage to test guard");
    assert!(matches!(bplan.stages[0].kind, StageKind::Scatter { .. }));
    assert!(b_created.is_empty(), "trapping Scatter producer must NOT fuse");
}

#[test]
fn explicit_pipeline_lowering_supports_scan_reduce_and_scatter_options() {
    let src = r#"
@cpu_gpu
fn add1(x: i32) -> i32 { x + 1 }
fn scan<A, B, C>(buf: A, op: B, excl: C) -> A { buf }
fn reduce<A, B>(buf: A, op: B) -> A { buf }
fn pipe(xs: i32) -> i32 {
    let s = scan(xs, "mul", true)
    reduce(s, "max")
}
"#;
    let (hir, check) = compile_source(src).expect("line 345");
    let mir = lower_to_mir("pipe_opts", &hir, &check).expect("line 346");
    let g = lower_explicit_pipeline("pipe_opts", &hir, &mir, "pipe").expect("line 347");
    assert_eq!(g.nodes.len(), 2);
    assert!(matches!(
        g.nodes[0].op,
        GraphOp::PrefixScan { op: ScanReduceOp::Mul, exclusive: true, .. }
    ));
    assert!(matches!(
        g.nodes[1].op,
        GraphOp::Reduce { op: ScanReduceOp::Max, .. }
    ));
    let _ = BTreeMap::<String, String>::new();
    let _ = compile_pipeline_from_source as fn(&str, &str, &str, &BTreeMap<String, String>) -> _;
}

#[test]
fn invalid_pipeline_option_literals_fail_closed() {
    let cases = [
        (
            "bad_scan_op",
            r#"
fn scan<A, B>(buf: A, op: B) -> A { buf }
fn pipe(xs: i32) -> i32 { scan(xs, "bogus_op") }
"#,
        ),
        (
            "bad_scan_bool",
            r#"
fn scan<A, B, C>(buf: A, op: B, excl: C) -> A { buf }
fn pipe(xs: i32) -> i32 { scan(xs, "add", "not_a_bool") }
"#,
        ),
        (
            "bad_reduce_op",
            r#"
fn reduce<A, B>(buf: A, op: B) -> A { buf }
fn pipe(xs: i32) -> i32 { reduce(xs, "bogus_op") }
"#,
        ),
        (
            "bad_scatter_conflict",
            r#"
fn scatter<A, B, C, D>(vals: A, idx: B, len: C, conflict: D) -> A { vals }
fn pipe(xs: i32, idx: i32) -> i32 { scatter(xs, idx, 10, "trap_typo") }
"#,
        ),
    ];
    for (name, src) in cases {
        let (hir, check) = compile_source(src).expect(name);
        let mir = lower_to_mir(name, &hir, &check).expect(name);
        let g = lower_explicit_pipeline(name, &hir, &mir, "pipe").expect(name);
        assert!(
            g.nodes.is_empty() && g.final_outputs.is_empty(),
            "{name} must fail closed (emit no graph node/output) instead of silently defaulting: nodes={:?}",
            g.nodes
        );
    }

    // Alias guard: output BufferId matching external_input BufferId (even with a newer version) must refuse fusion.
    let src = r#"
@cpu_gpu
fn add1(x: i32) -> i32 { x + 1 }
"#;
    let (hir, check) = compile_source(src).expect("alias");
    let mut mir = lower_to_mir("alias_id", &hir, &check).expect("alias");
    let k = find_fn(&mir, "add1");
    let s = MirSpan::synthetic();
    let mut g = ComputeGraph::new("alias_id");
    let b_in = add_buf(&mut g, "buf", Type::I32, BufferLifetime::Input);
    let b_out = add_buf(&mut g, "out", Type::I32, BufferLifetime::Output);
    g.mark_input(b_in);
    g.mark_output(b_out);
    let b_t = add_buf(&mut g, "mid", Type::I32, BufferLifetime::Transient);
    g.add_node(GraphNode {
        id: NodeId(0),
        name: "n0".into(),
        step: StepId(0),
        op: GraphOp::Map { kernel: k, input: b_in, uniforms: vec![] },
        inputs: vec![EdgeAccess::read(b_in, s)],
        outputs: vec![EdgeAccess::write(b_t, s)],
        after: vec![],
        shape: BufferShape::Dynamic1D { max_len: None },
        layout: BufferLayoutKind::Std430,
        numeric: NumericPolicy::default(),
        ordering: OrderingPolicy::Elementwise,
        traps: TrapPolicy::default(),
        purity: PurityContract::Pure,
        lifetime: BufferLifetime::Transient,
        span: s,
    });
    g.add_node(GraphNode {
        id: NodeId(0),
        name: "n1".into(),
        step: StepId(0),
        op: GraphOp::Map { kernel: k, input: b_t, uniforms: vec![] },
        inputs: vec![EdgeAccess::read(b_t, s)],
        outputs: vec![EdgeAccess::write(b_out, s)],
        after: vec![NodeId(0)],
        shape: BufferShape::Dynamic1D { max_len: None },
        layout: BufferLayoutKind::Std430,
        numeric: NumericPolicy::default(),
        ordering: OrderingPolicy::Elementwise,
        traps: TrapPolicy::default(),
        purity: PurityContract::Pure,
        lifetime: BufferLifetime::Output,
        span: s,
    });
    let mut plan = plan_execution(&g, &mir, &ExecutionLimits::default(), &PlanOptions::default()).expect("alias plan");
    // Synthetically test `synthesize_fused_mir` guard directly with differing versions of the same BufferId.
    plan.stages[0].external_inputs = vec![b_in];
    plan.stages[0].outputs = vec![BufferHandle::new(b_in.id, 1)];
    assert!(synthesize_fused_mir(&g, &mut mir, &mut plan).is_empty(), "same BufferId alias must refuse fusion");
}
