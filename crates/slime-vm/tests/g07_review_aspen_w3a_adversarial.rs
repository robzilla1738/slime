//! Blind adversarial review tests for Wave 3A G07 (`slime-vm` fused non-elementwise execution).
//!
//! Written independently before reading `crates/slime-vm/tests/g07_w3a_fused_vm.rs`.

use std::collections::BTreeMap;

use slime_mir::graph::{
    plan_execution, synthesize_fused_mir, BufferDecl, BufferHandle, BufferLayoutKind,
    BufferLifetime, BufferShape, BufferValue, ComputeGraph, DeviceCapabilities, EdgeAccess,
    ExecutionLimits, GraphNode, GraphOp, NodeId, NumericPolicy, OrderingPolicy, PlanOptions,
    PurityContract, ReductionTree, ScanReduceOp, ScatterConflict, StepId, TrapMode, TrapPolicy,
};
use slime_mir::{BinOp, ConstValue, FuncId, Function, Module, Operand, Place, Rvalue, Span, Statement, Terminator, TrapCode, Type};
use slime_vm::compute_graph::{execute_compute_graph, GraphBufferData, GraphExecError, GraphExecResult};
use slime_vm::compute_graph_plan::{execute_planned_graph, PlannedExecResult};
use slime_vm::Value;

fn sp() -> Span {
    Span::synthetic()
}

fn add_buf(g: &mut ComputeGraph, name: &str, ty: Type, shape: BufferShape, lifetime: BufferLifetime) -> BufferHandle {
    let id = g.add_buffer(BufferDecl {
        id: slime_mir::graph::BufferId(0),
        name: name.into(),
        elem_ty: ty,
        shape,
        layout: BufferLayoutKind::Packed,
        lifetime,
        byte_capacity: None,
        span: sp(),
    });
    let h = BufferHandle::new(id, 0);
    if lifetime == BufferLifetime::Input {
        g.mark_input(h);
    } else if lifetime == BufferLifetime::Output {
        g.mark_output(h);
    }
    h
}

fn mk_node(
    name: &str,
    op: GraphOp,
    inputs: Vec<BufferHandle>,
    output: BufferHandle,
    shape: BufferShape,
    lifetime: BufferLifetime,
    trap_mode: TrapMode,
) -> GraphNode {
    GraphNode {
        id: NodeId(0),
        name: name.into(),
        step: StepId(0),
        op,
        inputs: inputs.into_iter().map(|b| EdgeAccess::read(b, sp())).collect(),
        outputs: vec![EdgeAccess::write(output, sp())],
        after: Vec::new(),
        shape,
        layout: BufferLayoutKind::Packed,
        numeric: NumericPolicy::default(),
        ordering: OrderingPolicy::Deterministic,
        traps: TrapPolicy {
            mode: trap_mode,
            ..TrapPolicy::default()
        },
        purity: PurityContract::Pure,
        lifetime,
        span: sp(),
    }
}

fn add_unary_op(m: &mut Module, name: &str, ty: Type, op: BinOp, lhs_const: Option<ConstValue>, rhs_const: Option<ConstValue>) -> FuncId {
    let mut f = Function::new(name, ty.clone(), sp());
    let x = f.add_param("x", ty.clone(), false, sp());
    let out = f.add_local("out", ty, false, sp());
    let bb = f.add_block();
    let lhs = lhs_const.map(Operand::Const).unwrap_or_else(|| Operand::copy_local(x));
    let rhs = rhs_const.map(Operand::Const).unwrap_or_else(|| Operand::copy_local(x));
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(out),
        rvalue: Rvalue::BinaryOp { op, lhs, rhs },
        span: sp(),
    });
    f.block_mut(bb).set_term(Terminator::Return {
        value: Operand::copy_local(out),
        span: sp(),
    });
    m.add_function(f)
}

fn add_nonzero_pred(m: &mut Module, name: &str) -> FuncId {
    let mut f = Function::new(name, Type::Bool, sp());
    let x = f.add_param("x", Type::I32, false, sp());
    let out = f.add_local("out", Type::Bool, false, sp());
    let bb = f.add_block();
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(out),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::Ne,
            lhs: Operand::copy_local(x),
            rhs: Operand::Const(ConstValue::I32(0)),
        },
        span: sp(),
    });
    f.block_mut(bb).set_term(Terminator::Return {
        value: Operand::copy_local(out),
        span: sp(),
    });
    m.add_function(f)
}

fn buf_data(values: Vec<Value>) -> GraphBufferData {
    let len = values.len() as u64;
    GraphBufferData {
        shape: BufferShape::Dense1D(len),
        values,
    }
}

fn run_fused_and_unfused(
    g: &ComputeGraph,
    m: &mut Module,
    inputs: BTreeMap<BufferHandle, GraphBufferData>,
    opts: PlanOptions,
    limits: ExecutionLimits,
) -> (Result<GraphExecResult, GraphExecError>, Result<PlannedExecResult, GraphExecError>) {
    let dev = DeviceCapabilities::scalar();
    let unfused = execute_compute_graph(g, m, inputs.clone(), std::slice::from_ref(&dev));
    let mut plan = plan_execution(g, m, &limits, &opts).expect("plan_execution");
    let _ = synthesize_fused_mir(g, m, &mut plan);
    let fused = execute_planned_graph(g, m, &plan, inputs);
    (unfused, fused)
}

#[test]
fn filter_fused_empty_all_pass_all_drop_and_post_map_short_circuit() {
    let mut m = Module::new("w3a_adv_filter");
    let identity_i32 = add_unary_op(&mut m, "id_i32", Type::I32, BinOp::WrapAdd, None, Some(ConstValue::I32(0)));
    let nz = add_nonzero_pred(&mut m, "nz");
    let div100 = add_unary_op(&mut m, "div100", Type::I32, BinOp::CheckedDiv, Some(ConstValue::I32(100)), None);

    let mut g = ComputeGraph::new("filter_sc");
    let h_in = add_buf(&mut g, "in", Type::I32, BufferShape::Dynamic1D { max_len: Some(16) }, BufferLifetime::Input);
    let h_p = add_buf(&mut g, "p", Type::I32, BufferShape::Dynamic1D { max_len: Some(16) }, BufferLifetime::Transient);
    let h_f = add_buf(&mut g, "f", Type::I32, BufferShape::Dynamic1D { max_len: Some(16) }, BufferLifetime::Transient);
    let h_out = add_buf(&mut g, "out", Type::I32, BufferShape::Dynamic1D { max_len: Some(16) }, BufferLifetime::Output);
    g.add_node(mk_node("prod", GraphOp::Map { kernel: identity_i32, input: h_in, uniforms: vec![] }, vec![h_in], h_p, BufferShape::Dynamic1D { max_len: Some(16) }, BufferLifetime::Transient, TrapMode::PropagateExact));
    g.add_node(mk_node("filt", GraphOp::Filter { predicate: nz, input: h_p, stable: true, uniforms: vec![] }, vec![h_p], h_f, BufferShape::Dynamic1D { max_len: Some(16) }, BufferLifetime::Transient, TrapMode::PropagateExact));
    // Short-circuited on x == 0! Must NOT trap on dropped zeros.
    g.add_node(mk_node("post", GraphOp::Map { kernel: div100, input: h_f, uniforms: vec![] }, vec![h_f], h_out, BufferShape::Dynamic1D { max_len: Some(16) }, BufferLifetime::Output, TrapMode::PropagateExact));

    for case in [
        vec![],
        vec![1i32, 2, 5],
        vec![0i32, 0, 0],
        vec![0i32, 2, 0, 5, 4, 0, 10],
    ] {
        let vals: Vec<Value> = case.iter().copied().map(Value::I32).collect();
        let mut inputs = BTreeMap::new();
        inputs.insert(h_in, buf_data(vals));
        let (unfused, fused) = run_fused_and_unfused(&g, &mut m, inputs, PlanOptions::default(), ExecutionLimits::default());
        let u = unfused.expect("unfused filter");
        let f = fused.expect("fused filter");
        assert_eq!(f.buffers[&h_out].values, u.buffers[&h_out].values, "mismatch for case {case:?}");
        assert_eq!(f.metrics.fused_mir_invocations, case.len() as u64, "fused_mir_fn must run for case {case:?}");
    }
}

#[test]
fn reduce_fused_seq_left_vs_pairwise_and_float_minmax_nan_neg_zero() {
    // 1. Non-associative f64 Reduce(Add): SequentialLeft vs Pairwise{radix:2}
    let mut m = Module::new("w3a_adv_reduce");
    let id_f64 = add_unary_op(&mut m, "id_f64", Type::F64, BinOp::FAdd, None, Some(ConstValue::F64(0.0)));
    let mut g = ComputeGraph::new("red_f64");
    let h_in = add_buf(&mut g, "in", Type::F64, BufferShape::Dynamic1D { max_len: Some(16) }, BufferLifetime::Input);
    let h_p = add_buf(&mut g, "p", Type::F64, BufferShape::Dynamic1D { max_len: Some(16) }, BufferLifetime::Transient);
    let h_out = add_buf(&mut g, "out", Type::F64, BufferShape::Scalar, BufferLifetime::Output);
    g.add_node(mk_node("prod", GraphOp::Map { kernel: id_f64, input: h_in, uniforms: vec![] }, vec![h_in], h_p, BufferShape::Dynamic1D { max_len: Some(16) }, BufferLifetime::Transient, TrapMode::PropagateExact));
    g.add_node(mk_node("red", GraphOp::Reduce { input: h_p, op: ScanReduceOp::Add, identity: BufferValue::F64(0.0) }, vec![h_p], h_out, BufferShape::Scalar, BufferLifetime::Output, TrapMode::PropagateExact));

    let tricky = vec![Value::F64(1.0), Value::F64(1e16), Value::F64(-1e16), Value::F64(1.0)];
    let mut inputs = BTreeMap::new();
    inputs.insert(h_in, buf_data(tricky));
    let (u_seq, f_seq) = run_fused_and_unfused(&g, &mut m, inputs.clone(), PlanOptions { reduction_tree: ReductionTree::SequentialLeft, ..PlanOptions::default() }, ExecutionLimits::default());
    let u_seq_v = u_seq.expect("u_seq").buffers[&h_out].values[0].clone();
    let f_seq_r = f_seq.expect("f_seq");
    assert_eq!(f_seq_r.buffers[&h_out].values[0], u_seq_v);
    assert_eq!(u_seq_v, Value::F64(1.0));
    assert_eq!(f_seq_r.metrics.fused_mir_invocations, 4);

    let (_, f_pw) = run_fused_and_unfused(&g, &mut m, inputs, PlanOptions { reduction_tree: ReductionTree::Pairwise { radix: 2 }, ..PlanOptions::default() }, ExecutionLimits::default());
    let f_pw_r = f_pw.expect("f_pw");
    assert_eq!(f_pw_r.buffers[&h_out].values[0], Value::F64(0.0), "Pairwise(2) rounding must not be flattened to SequentialLeft");
    assert_eq!(f_pw_r.metrics.fused_mir_invocations, 0);

    // Empty Reduce(Add, identity=7.5)
    let mut empty_in = BTreeMap::new();
    empty_in.insert(h_in, buf_data(vec![]));
    let mut g_empty = ComputeGraph::new("red_empty");
    let he_in = add_buf(&mut g_empty, "in", Type::F64, BufferShape::Dynamic1D { max_len: Some(16) }, BufferLifetime::Input);
    let he_out = add_buf(&mut g_empty, "out", Type::F64, BufferShape::Scalar, BufferLifetime::Output);
    g_empty.add_node(mk_node("red", GraphOp::Reduce { input: he_in, op: ScanReduceOp::Add, identity: BufferValue::F64(7.5) }, vec![he_in], he_out, BufferShape::Scalar, BufferLifetime::Output, TrapMode::PropagateExact));
    let mut e_map = BTreeMap::new();
    e_map.insert(he_in, buf_data(vec![]));
    let (ue, fe) = run_fused_and_unfused(&g_empty, &mut m, e_map, PlanOptions::default(), ExecutionLimits::default());
    assert_eq!(fe.expect("fe").buffers[&he_out].values, ue.expect("ue").buffers[&he_out].values);

    // 2. Float Min/Max with NaN and -0.0 must fall back cleanly and match unfused bit-for-bit.
    for (op, init) in [(ScanReduceOp::Min, f64::INFINITY), (ScanReduceOp::Max, f64::NEG_INFINITY)] {
        let mut gm = ComputeGraph::new("red_minmax");
        let hi = add_buf(&mut gm, "in", Type::F64, BufferShape::Dynamic1D { max_len: Some(16) }, BufferLifetime::Input);
        let hp = add_buf(&mut gm, "p", Type::F64, BufferShape::Dynamic1D { max_len: Some(16) }, BufferLifetime::Transient);
        let ho = add_buf(&mut gm, "out", Type::F64, BufferShape::Scalar, BufferLifetime::Output);
        gm.add_node(mk_node("prod", GraphOp::Map { kernel: id_f64, input: hi, uniforms: vec![] }, vec![hi], hp, BufferShape::Dynamic1D { max_len: Some(16) }, BufferLifetime::Transient, TrapMode::PropagateExact));
        gm.add_node(mk_node("mm", GraphOp::Reduce { input: hp, op, identity: BufferValue::F64(init) }, vec![hp], ho, BufferShape::Scalar, BufferLifetime::Output, TrapMode::PropagateExact));
        for vals in [
            vec![Value::F64(f64::NAN), Value::F64(-0.0), Value::F64(0.0), Value::F64(1.5)],
            vec![Value::F64(0.0), Value::F64(-0.0)],
        ] {
            let mut mp = BTreeMap::new();
            mp.insert(hi, buf_data(vals));
            let (u, f) = run_fused_and_unfused(&gm, &mut m, mp, PlanOptions::default(), ExecutionLimits::default());
            let Value::F64(uv) = u.expect("u mm").buffers[&ho].values[0] else { panic!("expected f64"); };
            let fr = f.expect("f mm");
            let Value::F64(fv) = fr.buffers[&ho].values[0] else { panic!("expected f64"); };
            assert_eq!(fv.to_bits(), uv.to_bits(), "bit mismatch for {op:?}: {fv} vs {uv}");
            assert_eq!(fr.metrics.fused_mir_invocations, 0, "float {op:?} must not use fused NaN-divergent path");
        }
    }
}

#[test]
fn prefix_scan_fused_boundaries_multitile_and_exclusive_last_overflow() {
    let mut m = Module::new("w3a_adv_scan");
    let id_i32 = add_unary_op(&mut m, "id_i32", Type::I32, BinOp::WrapAdd, None, Some(ConstValue::I32(0)));
    let limits = ExecutionLimits {
        max_dispatch_elements: 3,
        ..ExecutionLimits::default()
    };

    for exclusive in [false, true] {
        let mut g = ComputeGraph::new("scan_i32");
        let h_in = add_buf(&mut g, "in", Type::I32, BufferShape::Dynamic1D { max_len: Some(16) }, BufferLifetime::Input);
        let h_p = add_buf(&mut g, "p", Type::I32, BufferShape::Dynamic1D { max_len: Some(16) }, BufferLifetime::Transient);
        let h_out = add_buf(&mut g, "out", Type::I32, BufferShape::Dynamic1D { max_len: Some(16) }, BufferLifetime::Output);
        g.add_node(mk_node("prod", GraphOp::Map { kernel: id_i32, input: h_in, uniforms: vec![] }, vec![h_in], h_p, BufferShape::Dynamic1D { max_len: Some(16) }, BufferLifetime::Transient, TrapMode::PropagateExact));
        g.add_node(mk_node("scan", GraphOp::PrefixScan { input: h_p, op: ScanReduceOp::Add, exclusive, identity: BufferValue::I32(10) }, vec![h_p], h_out, BufferShape::Dynamic1D { max_len: Some(16) }, BufferLifetime::Output, TrapMode::PropagateExact));

        for case in [vec![], vec![5i32], vec![1i32, 2, 3, 4, 5, 6, 7, 8]] {
            let mut mp = BTreeMap::new();
            mp.insert(h_in, buf_data(case.iter().copied().map(Value::I32).collect()));
            let (u, f) = run_fused_and_unfused(&g, &mut m, mp, PlanOptions::default(), limits);
            let fr = f.expect("fused scan");
            assert_eq!(fr.buffers[&h_out].values, u.expect("unfused scan").buffers[&h_out].values, "scan mismatch exclusive={exclusive} case={case:?}");
            assert_eq!(fr.metrics.fused_mir_invocations, case.len() as u64);
        }
    }

    // Exclusive scan overflow on the last element: fused and unfused must agree on trap!
    let mut g_ov = ComputeGraph::new("scan_ov");
    let h_in = add_buf(&mut g_ov, "in", Type::I32, BufferShape::Dynamic1D { max_len: Some(16) }, BufferLifetime::Input);
    let h_p = add_buf(&mut g_ov, "p", Type::I32, BufferShape::Dynamic1D { max_len: Some(16) }, BufferLifetime::Transient);
    let h_out = add_buf(&mut g_ov, "out", Type::I32, BufferShape::Dynamic1D { max_len: Some(16) }, BufferLifetime::Output);
    g_ov.add_node(mk_node("prod", GraphOp::Map { kernel: id_i32, input: h_in, uniforms: vec![] }, vec![h_in], h_p, BufferShape::Dynamic1D { max_len: Some(16) }, BufferLifetime::Transient, TrapMode::PropagateExact));
    g_ov.add_node(mk_node("scan", GraphOp::PrefixScan { input: h_p, op: ScanReduceOp::Add, exclusive: true, identity: BufferValue::I32(0) }, vec![h_p], h_out, BufferShape::Dynamic1D { max_len: Some(16) }, BufferLifetime::Output, TrapMode::PropagateExact));
    let mut mp_ov = BTreeMap::new();
    mp_ov.insert(h_in, buf_data(vec![Value::I32(i32::MAX), Value::I32(1)]));
    let (u_ov, f_ov) = run_fused_and_unfused(&g_ov, &mut m, mp_ov, PlanOptions::default(), ExecutionLimits::default());
    assert!(matches!(u_ov, Err(GraphExecError::Trap { code: TrapCode::IntegerOverflow, element: 1, .. })), "unfused={u_ov:?}");
    assert!(matches!(f_ov, Err(GraphExecError::Trap { code: TrapCode::IntegerOverflow, element: 1, .. })), "fused={f_ov:?}");
}

#[test]
fn scatter_fused_parity_duplicate_oob_trapping_producer_and_bad_ext_len() {
    let mut m = Module::new("w3a_adv_scatter");
    let mul2 = add_unary_op(&mut m, "mul2", Type::I32, BinOp::WrapMul, None, Some(ConstValue::I32(2)));
    let div10 = add_unary_op(&mut m, "div10", Type::I32, BinOp::CheckedDiv, Some(ConstValue::I32(10)), None);

    // 1. Non-trapping producer + duplicate indices + OOB + mismatched external_inputs length.
    let mut g = ComputeGraph::new("scatter_ok");
    let h_in = add_buf(&mut g, "in", Type::I32, BufferShape::Dynamic1D { max_len: Some(16) }, BufferLifetime::Input);
    let h_v = add_buf(&mut g, "v", Type::I32, BufferShape::Dynamic1D { max_len: Some(16) }, BufferLifetime::Transient);
    let h_idx = add_buf(&mut g, "idx", Type::U32, BufferShape::Dynamic1D { max_len: Some(16) }, BufferLifetime::Input);
    let h_out = add_buf(&mut g, "out", Type::I32, BufferShape::Dense1D(4), BufferLifetime::Output);
    g.add_node(mk_node("prod", GraphOp::Map { kernel: mul2, input: h_in, uniforms: vec![] }, vec![h_in], h_v, BufferShape::Dynamic1D { max_len: Some(16) }, BufferLifetime::Transient, TrapMode::PropagateExact));
    let s_nid = g.add_node(mk_node("sc", GraphOp::Scatter { values: h_v, indices: h_idx, target_len: 4, conflict: ScatterConflict::Sum, identity: Some(BufferValue::I32(0)) }, vec![h_v, h_idx], h_out, BufferShape::Dense1D(4), BufferLifetime::Output, TrapMode::PropagateExact));

    let mut mp = BTreeMap::new();
    mp.insert(h_in, buf_data(vec![Value::I32(5), Value::I32(10), Value::I32(15)]));
    mp.insert(h_idx, buf_data(vec![Value::U32(1), Value::U32(1), Value::U32(3)]));
    let (u, f) = run_fused_and_unfused(&g, &mut m, mp, PlanOptions::default(), ExecutionLimits::default());
    let fr = f.expect("fused scatter");
    assert_eq!(fr.buffers[&h_out].values, u.expect("unfused scatter").buffers[&h_out].values);
    assert_eq!(fr.buffers[&h_out].values, vec![Value::I32(0), Value::I32(30), Value::I32(0), Value::I32(30)]);
    assert_eq!(fr.metrics.fused_mir_invocations, 3);

    // OOB index attributed to scatter_node.
    let mut mp_oob = BTreeMap::new();
    mp_oob.insert(h_in, buf_data(vec![Value::I32(5), Value::I32(10)]));
    mp_oob.insert(h_idx, buf_data(vec![Value::U32(1), Value::U32(99)]));
    let (_, f_oob) = run_fused_and_unfused(&g, &mut m, mp_oob, PlanOptions::default(), ExecutionLimits::default());
    assert!(matches!(f_oob, Err(GraphExecError::Trap { node, code: TrapCode::OutOfBounds, element: 1, .. }) if node == s_nid), "got {f_oob:?}");

    // Mismatched external_inputs length fails closed with ShapeMismatch (no panic/truncation).
    let mut mp_bad = BTreeMap::new();
    mp_bad.insert(h_in, buf_data(vec![Value::I32(5), Value::I32(10), Value::I32(15)]));
    mp_bad.insert(h_idx, buf_data(vec![Value::U32(1), Value::U32(2)]));
    let (_, f_bad) = run_fused_and_unfused(&g, &mut m, mp_bad, PlanOptions::default(), ExecutionLimits::default());
    assert!(matches!(f_bad, Err(GraphExecError::ShapeMismatch { .. })), "expected ShapeMismatch, got {f_bad:?}");

    // 2. Trapping producer MUST refuse fused Scatter path and keep exact trap parity.
    let mut gt = ComputeGraph::new("scatter_trap");
    let ht_in = add_buf(&mut gt, "in", Type::I32, BufferShape::Dynamic1D { max_len: Some(16) }, BufferLifetime::Input);
    let ht_v = add_buf(&mut gt, "v", Type::I32, BufferShape::Dynamic1D { max_len: Some(16) }, BufferLifetime::Transient);
    let ht_idx = add_buf(&mut gt, "idx", Type::U32, BufferShape::Dynamic1D { max_len: Some(16) }, BufferLifetime::Input);
    let ht_out = add_buf(&mut gt, "out", Type::I32, BufferShape::Dense1D(4), BufferLifetime::Output);
    let p_nid = gt.add_node(mk_node("divp", GraphOp::Map { kernel: div10, input: ht_in, uniforms: vec![] }, vec![ht_in], ht_v, BufferShape::Dynamic1D { max_len: Some(16) }, BufferLifetime::Transient, TrapMode::PropagateExact));
    gt.add_node(mk_node("sc", GraphOp::Scatter { values: ht_v, indices: ht_idx, target_len: 4, conflict: ScatterConflict::Sum, identity: Some(BufferValue::I32(0)) }, vec![ht_v, ht_idx], ht_out, BufferShape::Dense1D(4), BufferLifetime::Output, TrapMode::PropagateExact));

    let mut mp_t = BTreeMap::new();
    mp_t.insert(ht_in, buf_data(vec![Value::I32(2), Value::I32(0)]));
    mp_t.insert(ht_idx, buf_data(vec![Value::U32(0), Value::U32(99)]));
    let (_, f_t) = run_fused_and_unfused(&gt, &mut m, mp_t, PlanOptions::default(), ExecutionLimits::default());
    assert!(matches!(f_t, Err(GraphExecError::Trap { node, code: TrapCode::DivideByZero, element: 1, .. }) if node == p_nid), "expected producer DivideByZero at elem 1, got {f_t:?}");
}
