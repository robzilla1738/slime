//! Wave 3A G07 tests: end-to-end `execute_planned_graph` dispatch of
//! `synthesize_fused_mir` kernels for `Filter`, `Reduce`, `PrefixScan`, and
//! `Scatter`, checking `fused_mir_invocations`, exact parity against unfused
//! `execute_compute_graph`, `ReductionTree::Pairwise` preservation, float
//! `Min`/`Max` NaN fallback parity, trap attribution, and safety refusals.

use std::collections::BTreeMap;

use slime_mir::graph::{
    plan_execution, synthesize_fused_mir, BufferDecl, BufferHandle, BufferId, BufferLayoutKind,
    BufferLifetime, BufferShape, BufferValue, ComputeGraph, DeviceCapabilities, EdgeAccess,
    ExecutionLimits, GraphNode, GraphOp, NodeId, NumericPolicy, OrderingPolicy, OverflowPolicy,
    PlanOptions, PurityContract, ReductionTree, ScanReduceOp, ScatterConflict, StageKind, StepId,
    TrapPolicy,
};
use slime_mir::{
    BinOp, ConstValue, Function, Module, Operand, Place, Rvalue, Span, Statement, Terminator,
    TrapCode, Type,
};
use slime_vm::compute_graph::{execute_compute_graph, GraphBufferData, GraphExecError};
use slime_vm::compute_graph_plan::execute_planned_graph;
use slime_vm::Value;

fn add_buf(g: &mut ComputeGraph, name: &str, ty: Type, life: BufferLifetime) -> BufferHandle {
    let id = g.add_buffer(BufferDecl {
        id: BufferId(0),
        name: name.into(),
        elem_ty: ty,
        shape: BufferShape::Dynamic1D { max_len: None },
        layout: BufferLayoutKind::Std430,
        lifetime: life,
        byte_capacity: None,
        span: Span::synthetic(),
    });
    BufferHandle::new(id, 0)
}

fn mk_binop_fn(name: &str, ty: Type, ret_ty: Type, op: BinOp, rhs: ConstValue) -> Function {
    let s = Span::synthetic();
    let mut f = Function::new(name, ret_ty.clone(), s);
    let p = f.add_local("x", ty, false, s);
    let o = f.add_local("o", ret_ty, true, s);
    f.param_count = 1;
    f.param_takes = vec![false];
    f.is_no_alloc = true;
    let bb = f.add_block();
    f.block_mut(bb).push(Statement::StorageLive { local: o, span: s });
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(o),
        rvalue: Rvalue::BinaryOp {
            op,
            lhs: Operand::Copy(Place::local(p)),
            rhs: Operand::Const(rhs),
        },
        span: s,
    });
    f.block_mut(bb).set_term(Terminator::Return {
        value: Operand::Move(Place::local(o)),
        span: s,
    });
    f
}

fn mk_recip_fn(name: &str, num: i32) -> Function {
    let s = Span::synthetic();
    let mut f = Function::new(name, Type::I32, s);
    let p = f.add_local("x", Type::I32, false, s);
    let o = f.add_local("o", Type::I32, true, s);
    f.param_count = 1;
    f.param_takes = vec![false];
    f.is_no_alloc = true;
    let bb = f.add_block();
    f.block_mut(bb).push(Statement::StorageLive { local: o, span: s });
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(o),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedDiv,
            lhs: Operand::Const(ConstValue::I32(num)),
            rhs: Operand::Copy(Place::local(p)),
        },
        span: s,
    });
    f.block_mut(bb).set_term(Terminator::Return {
        value: Operand::Move(Place::local(o)),
        span: s,
    });
    f
}

fn wrap_num() -> NumericPolicy {
    NumericPolicy {
        overflow: OverflowPolicy::Wrapping,
        ..NumericPolicy::default()
    }
}

fn mk_node(name: &str, op: GraphOp, ins: Vec<BufferHandle>, outs: Vec<BufferHandle>, after: Vec<NodeId>, ord: OrderingPolicy, life: BufferLifetime) -> GraphNode {
    let s = Span::synthetic();
    GraphNode {
        id: NodeId(0),
        name: name.into(),
        step: StepId(0),
        op,
        inputs: ins.into_iter().map(|h| EdgeAccess::read(h, s)).collect(),
        outputs: outs.into_iter().map(|h| EdgeAccess::write(h, s)).collect(),
        after,
        shape: BufferShape::Dynamic1D { max_len: None },
        layout: BufferLayoutKind::Std430,
        numeric: wrap_num(),
        ordering: ord,
        traps: TrapPolicy::default(),
        purity: PurityContract::Pure,
        lifetime: life,
        span: s,
    }
}

#[test]
fn vm_executes_fused_filter_short_circuit_and_matches_unfused() {
    let mut mir = Module::new("w3a_filter");
    let k_xor = mir.add_function(mk_binop_fn("xor1", Type::I32, Type::I32, BinOp::BitXor, ConstValue::I32(1)));
    let k_pos = mir.add_function(mk_binop_fn("pos", Type::I32, Type::Bool, BinOp::Gt, ConstValue::I32(0)));
    let k_rec = mir.add_function(mk_recip_fn("rec100", 100));

    let mut g = ComputeGraph::new("w3a_filter_g");
    let b_in = add_buf(&mut g, "in", Type::I32, BufferLifetime::Input);
    let b_p = add_buf(&mut g, "p", Type::I32, BufferLifetime::Transient);
    let b_f = add_buf(&mut g, "f", Type::I32, BufferLifetime::Transient);
    let b_out = add_buf(&mut g, "out", Type::I32, BufferLifetime::Output);
    g.mark_input(b_in);
    g.mark_output(b_out);
    let n0 = g.add_node(mk_node("xor1", GraphOp::Map { kernel: k_xor, input: b_in, uniforms: vec![] }, vec![b_in], vec![b_p], vec![], OrderingPolicy::Elementwise, BufferLifetime::Transient));
    let n1 = g.add_node(mk_node("pos", GraphOp::Filter { predicate: k_pos, input: b_p, stable: true, uniforms: vec![] }, vec![b_p], vec![b_f], vec![n0], OrderingPolicy::Stable, BufferLifetime::Transient));
    g.add_node(mk_node("rec", GraphOp::Map { kernel: k_rec, input: b_f, uniforms: vec![] }, vec![b_f], vec![b_out], vec![n1], OrderingPolicy::Elementwise, BufferLifetime::Output));

    let mut plan = plan_execution(&g, &mir, &ExecutionLimits::default(), &PlanOptions::default()).expect("ok");
    assert_eq!(synthesize_fused_mir(&g, &mut mir, &mut plan).len(), 1);
    assert!(matches!(plan.stages[0].kind, StageKind::Filter { .. }));

    // Input 1 -> xor1 -> 0 (filtered out, must NOT trap); 4 -> 5 -> 20; 9 -> 8 -> 12.
    let mut inputs = BTreeMap::new();
    inputs.insert(b_in, GraphBufferData { shape: BufferShape::Dense1D(4), values: vec![Value::I32(1), Value::I32(4), Value::I32(-3), Value::I32(9)] });
    let unfused = execute_compute_graph(&g, &mir, inputs.clone(), &[DeviceCapabilities::scalar()]).expect("ok");
    let planned = execute_planned_graph(&g, &mir, &plan, inputs).expect("ok");
    assert_eq!(planned.metrics.fused_mir_invocations, 4);
    assert_eq!(planned.buffers[&b_out].values, unfused.buffers[&b_out].values);
    assert_eq!(planned.buffers[&b_out].values, vec![Value::I32(20), Value::I32(12)]);
}

#[test]
fn vm_executes_fused_reduce_scan_and_preserves_pairwise_and_nan_semantics() {
    let mut mir = Module::new("w3a_fold");
    let k_dbl = mir.add_function(mk_binop_fn("dbl", Type::I32, Type::I32, BinOp::WrapMul, ConstValue::I32(2)));
    let k_fdbl = mir.add_function(mk_binop_fn("fdbl", Type::F32, Type::F32, BinOp::FMul, ConstValue::F32(1.0)));

    // 1. Reduce(Max) SequentialLeft uses fused_mir_fn.
    let mut gr = ComputeGraph::new("w3a_red");
    let ri = add_buf(&mut gr, "i", Type::I32, BufferLifetime::Input);
    let rt = add_buf(&mut gr, "t", Type::I32, BufferLifetime::Transient);
    let ro = add_buf(&mut gr, "o", Type::I32, BufferLifetime::Output);
    gr.mark_input(ri);
    gr.mark_output(ro);
    let rn0 = gr.add_node(mk_node("dbl", GraphOp::Map { kernel: k_dbl, input: ri, uniforms: vec![] }, vec![ri], vec![rt], vec![], OrderingPolicy::Elementwise, BufferLifetime::Transient));
    gr.add_node(mk_node("rmax", GraphOp::Reduce { input: rt, op: ScanReduceOp::Max, identity: BufferValue::I32(-100) }, vec![rt], vec![ro], vec![rn0], OrderingPolicy::Deterministic, BufferLifetime::Output));
    let mut rplan = plan_execution(&gr, &mir, &ExecutionLimits::default(), &PlanOptions { reduction_tree: ReductionTree::SequentialLeft, ..PlanOptions::default() }).expect("ok");
    assert_eq!(synthesize_fused_mir(&gr, &mut mir, &mut rplan).len(), 1);
    let mut r_in = BTreeMap::new();
    r_in.insert(ri, GraphBufferData { shape: BufferShape::Dense1D(4), values: vec![Value::I32(3), Value::I32(9), Value::I32(-2), Value::I32(5)] });
    let r_unfused = execute_compute_graph(&gr, &mir, r_in.clone(), &[DeviceCapabilities::scalar()]).expect("ok");
    let r_planned = execute_planned_graph(&gr, &mir, &rplan, r_in).expect("ok");
    assert_eq!(r_planned.metrics.fused_mir_invocations, 4);
    assert_eq!(r_planned.buffers[&ro].values, r_unfused.buffers[&ro].values);
    assert_eq!(r_planned.buffers[&ro].values, vec![Value::I32(18)]);

    // 2. Reduce(Add) Pairwise skips fused_mir_fn to preserve exact tree rounding.
    let mut gp = ComputeGraph::new("w3a_pair");
    let pi = add_buf(&mut gp, "i", Type::F32, BufferLifetime::Input);
    let pt = add_buf(&mut gp, "t", Type::F32, BufferLifetime::Transient);
    let po = add_buf(&mut gp, "o", Type::F32, BufferLifetime::Output);
    gp.mark_input(pi);
    gp.mark_output(po);
    let pn0 = gp.add_node(mk_node("id", GraphOp::Map { kernel: k_fdbl, input: pi, uniforms: vec![] }, vec![pi], vec![pt], vec![], OrderingPolicy::Elementwise, BufferLifetime::Transient));
    gp.add_node(mk_node("rsum", GraphOp::Reduce { input: pt, op: ScanReduceOp::Add, identity: BufferValue::F32(0.0) }, vec![pt], vec![po], vec![pn0], OrderingPolicy::Deterministic, BufferLifetime::Output));
    let mut pplan = plan_execution(&gp, &mir, &ExecutionLimits::default(), &PlanOptions { reduction_tree: ReductionTree::Pairwise { radix: 2 }, ..PlanOptions::default() }).expect("ok");
    assert_eq!(synthesize_fused_mir(&gp, &mut mir, &mut pplan).len(), 1);
    let mut p_in = BTreeMap::new();
    p_in.insert(pi, GraphBufferData { shape: BufferShape::Dense1D(4), values: vec![Value::F32(1.0e10), Value::F32(-1.0e10), Value::F32(1.0), Value::F32(2.0)] });
    let p_planned = execute_planned_graph(&gp, &mir, &pplan, p_in).expect("ok");
    assert_eq!(p_planned.metrics.fused_mir_invocations, 0);
    assert_eq!(p_planned.buffers[&po].values, vec![Value::F32(3.0)]);

    // 3. Float Min/Max with NaN falls back to match Rust `f32::min` parity.
    let mut gn = ComputeGraph::new("w3a_nan");
    let ni = add_buf(&mut gn, "i", Type::F32, BufferLifetime::Input);
    let nt = add_buf(&mut gn, "t", Type::F32, BufferLifetime::Transient);
    let no = add_buf(&mut gn, "o", Type::F32, BufferLifetime::Output);
    gn.mark_input(ni);
    gn.mark_output(no);
    let nn0 = gn.add_node(mk_node("id", GraphOp::Map { kernel: k_fdbl, input: ni, uniforms: vec![] }, vec![ni], vec![nt], vec![], OrderingPolicy::Elementwise, BufferLifetime::Transient));
    gn.add_node(mk_node("fmin", GraphOp::Reduce { input: nt, op: ScanReduceOp::Min, identity: BufferValue::F32(f32::NAN) }, vec![nt], vec![no], vec![nn0], OrderingPolicy::Deterministic, BufferLifetime::Output));
    let mut nplan = plan_execution(&gn, &mir, &ExecutionLimits::default(), &PlanOptions { reduction_tree: ReductionTree::SequentialLeft, ..PlanOptions::default() }).expect("ok");
    assert_eq!(synthesize_fused_mir(&gn, &mut mir, &mut nplan).len(), 1);
    let mut n_in = BTreeMap::new();
    n_in.insert(ni, GraphBufferData { shape: BufferShape::Dense1D(2), values: vec![Value::F32(4.0), Value::F32(2.0)] });
    let n_unfused = execute_compute_graph(&gn, &mir, n_in.clone(), &[DeviceCapabilities::scalar()]).expect("ok");
    let n_planned = execute_planned_graph(&gn, &mir, &nplan, n_in).expect("ok");
    assert_eq!(n_planned.metrics.fused_mir_invocations, 0);
    assert_eq!(n_planned.buffers[&no].values, n_unfused.buffers[&no].values);
    assert_eq!(n_planned.buffers[&no].values, vec![Value::F32(2.0)]);

    // 4. PrefixScan(Add) inclusive, exclusive, and empty input all use fused_mir_fn.
    for exclusive in [false, true] {
        let mut gs = ComputeGraph::new(if exclusive { "w3a_sc_ex" } else { "w3a_sc_in" });
        let si = add_buf(&mut gs, "i", Type::I32, BufferLifetime::Input);
        let st = add_buf(&mut gs, "t", Type::I32, BufferLifetime::Transient);
        let so = add_buf(&mut gs, "o", Type::I32, BufferLifetime::Output);
        gs.mark_input(si);
        gs.mark_output(so);
        let sn0 = gs.add_node(mk_node("dbl", GraphOp::Map { kernel: k_dbl, input: si, uniforms: vec![] }, vec![si], vec![st], vec![], OrderingPolicy::Elementwise, BufferLifetime::Transient));
        gs.add_node(mk_node("scan", GraphOp::PrefixScan { input: st, op: ScanReduceOp::Add, exclusive, identity: BufferValue::I32(0) }, vec![st], vec![so], vec![sn0], OrderingPolicy::Deterministic, BufferLifetime::Output));
        let mut splan = plan_execution(&gs, &mir, &ExecutionLimits::default(), &PlanOptions::default()).expect("ok");
        assert_eq!(synthesize_fused_mir(&gs, &mut mir, &mut splan).len(), 1);
        let mut s_in = BTreeMap::new();
        s_in.insert(si, GraphBufferData { shape: BufferShape::Dense1D(4), values: vec![Value::I32(1), Value::I32(2), Value::I32(3), Value::I32(4)] });
        let s_unfused = execute_compute_graph(&gs, &mir, s_in.clone(), &[DeviceCapabilities::scalar()]).expect("ok");
        let s_planned = execute_planned_graph(&gs, &mir, &splan, s_in).expect("ok");
        assert_eq!(s_planned.metrics.fused_mir_invocations, 4);
        assert_eq!(s_planned.buffers[&so].values, s_unfused.buffers[&so].values);
        let mut e_in = BTreeMap::new();
        e_in.insert(si, GraphBufferData { shape: BufferShape::Dense1D(0), values: vec![] });
        let e_planned = execute_planned_graph(&gs, &mir, &splan, e_in).expect("ok");
        assert_eq!(e_planned.buffers[&so].values, vec![]);
    }
}

#[test]
fn vm_executes_fused_scatter_and_traps_oob_and_refuses_trapping_producer() {
    let mut mir = Module::new("w3a_scat");
    let k_dbl = mir.add_function(mk_binop_fn("dbl", Type::I32, Type::I32, BinOp::WrapMul, ConstValue::I32(2)));
    let k_div = mir.add_function(mk_recip_fn("div", 10));

    let mut g = ComputeGraph::new("w3a_sc");
    let bi_v = add_buf(&mut g, "v", Type::I32, BufferLifetime::Input);
    let bi_idx = add_buf(&mut g, "idx", Type::I32, BufferLifetime::Input);
    let bt_v = add_buf(&mut g, "tv", Type::I32, BufferLifetime::Transient);
    let bo = add_buf(&mut g, "o", Type::I32, BufferLifetime::Output);
    g.buffers[bo.id.0 as usize].shape = BufferShape::Dense1D(4);
    g.mark_input(bi_v);
    g.mark_input(bi_idx);
    g.mark_output(bo);
    let n0 = g.add_node(mk_node("dbl", GraphOp::Map { kernel: k_dbl, input: bi_v, uniforms: vec![] }, vec![bi_v], vec![bt_v], vec![], OrderingPolicy::Elementwise, BufferLifetime::Transient));
    let n1 = g.add_node(mk_node("scat", GraphOp::Scatter { values: bt_v, indices: bi_idx, target_len: 4, conflict: ScatterConflict::Sum, identity: Some(BufferValue::I32(0)) }, vec![bt_v, bi_idx], vec![bo], vec![n0], OrderingPolicy::Deterministic, BufferLifetime::Output));
    let mut plan = plan_execution(&g, &mir, &ExecutionLimits::default(), &PlanOptions::default()).expect("ok");
    assert_eq!(synthesize_fused_mir(&g, &mut mir, &mut plan).len(), 1);
    assert!(matches!(plan.stages[0].kind, StageKind::Scatter { .. }));

    let mut inputs = BTreeMap::new();
    inputs.insert(bi_v, GraphBufferData { shape: BufferShape::Dense1D(3), values: vec![Value::I32(2), Value::I32(3), Value::I32(5)] });
    inputs.insert(bi_idx, GraphBufferData { shape: BufferShape::Dense1D(3), values: vec![Value::I32(1), Value::I32(1), Value::I32(3)] });
    let unfused = execute_compute_graph(&g, &mir, inputs.clone(), &[DeviceCapabilities::scalar()]).expect("ok");
    let planned = execute_planned_graph(&g, &mir, &plan, inputs).expect("ok");
    assert_eq!(planned.metrics.fused_mir_invocations, 3);
    assert_eq!(planned.buffers[&bo].values, unfused.buffers[&bo].values);
    assert_eq!(planned.buffers[&bo].values, vec![Value::I32(0), Value::I32(10), Value::I32(0), Value::I32(10)]);

    // OOB index fails closed with TrapCode::OutOfBounds attributed to scatter node.
    let mut bad_in = BTreeMap::new();
    bad_in.insert(bi_v, GraphBufferData { shape: BufferShape::Dense1D(1), values: vec![Value::I32(2)] });
    bad_in.insert(bi_idx, GraphBufferData { shape: BufferShape::Dense1D(1), values: vec![Value::I32(9)] });
    match execute_planned_graph(&g, &mir, &plan, bad_in) {
        Err(GraphExecError::Trap { node, element: 0, code: TrapCode::OutOfBounds, .. }) => assert_eq!(node, n1),
        other => panic!("expected OutOfBounds trap at {n1:?}, got {other:?}"),
    }

    // Trapping producer before Scatter refuses fused_mir_fn synthesis.
    let mut gb = ComputeGraph::new("w3a_sc_bad");
    let sv = add_buf(&mut gb, "v", Type::I32, BufferLifetime::Input);
    let si = add_buf(&mut gb, "idx", Type::I32, BufferLifetime::Input);
    let st = add_buf(&mut gb, "tv", Type::I32, BufferLifetime::Transient);
    let so = add_buf(&mut gb, "o", Type::I32, BufferLifetime::Output);
    gb.buffers[so.id.0 as usize].shape = BufferShape::Dense1D(4);
    gb.mark_input(sv);
    gb.mark_input(si);
    gb.mark_output(so);
    let bn0 = gb.add_node(mk_node("div", GraphOp::Map { kernel: k_div, input: sv, uniforms: vec![] }, vec![sv], vec![st], vec![], OrderingPolicy::Elementwise, BufferLifetime::Transient));
    gb.add_node(mk_node("scat", GraphOp::Scatter { values: st, indices: si, target_len: 4, conflict: ScatterConflict::KeepLast, identity: Some(BufferValue::I32(0)) }, vec![st, si], vec![so], vec![bn0], OrderingPolicy::Deterministic, BufferLifetime::Output));
    let mut bplan = plan_execution(&gb, &mir, &ExecutionLimits::default(), &PlanOptions::default()).expect("ok");
    assert!(synthesize_fused_mir(&gb, &mut mir, &mut bplan).is_empty());
}
