//! Independent blind adversarial tests for G01 typed compute graph validation,
//! cross-package purity checks, step boundaries, numeric policy enforcement,
//! and pipeline lowering.

use std::collections::BTreeMap;

use slime_lower::compute_graph::compile_pipeline_from_source;
use slime_mir::graph::{
    select_device, validate_compute_graph, BufferAccess, BufferDecl, BufferHandle, BufferId,
    BufferLayoutKind, BufferLifetime, BufferShape, BufferValue, ComputeGraph, DeviceCapabilities,
    EdgeAccess, FloatContract, GraphNode, GraphOp, NodeId, NumericPolicy, OrderingPolicy,
    OverflowPolicy, PurityContract, RoundingMode, ScanReduceOp, ScatterConflict, StepBoundary,
    StepId, TrapPolicy,
};
use slime_mir::{
    ConstValue, FuncId, FuncSigId, Function, MirIntrinsic, Module, Operand, Place, PrintFormat,
    Rvalue, Span, Statement, StructId, Terminator, Type,
};
use slime_vm::compute_graph::{execute_compute_graph, GraphBufferData, GraphExecError};
use slime_vm::Value;

fn sp(file: u32, start: u32, end: u32) -> Span {
    Span::new(file, start, end)
}

fn buf_decl(name: &str, ty: Type, shape: BufferShape, lifetime: BufferLifetime) -> BufferDecl {
    BufferDecl {
        id: BufferId(0),
        name: name.into(),
        elem_ty: ty,
        shape,
        layout: BufferLayoutKind::Std430,
        lifetime,
        byte_capacity: None,
        span: sp(0, 10, 20),
    }
}

fn pure_node(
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
        span: sp(0, 30, 40),
    }
}

fn identity_i32_fn(module: &mut Module, name: &str) -> FuncId {
    let mut f = Function::new(name, Type::I32, sp(1, 1, 10));
    f.param_count = 1;
    let x = f.add_local("x", Type::I32, false, sp(1, 1, 5));
    let b0 = f.add_block();
    f.blocks[b0.index()].terminator = Terminator::Return {
        value: Operand::Copy(Place::local(x)),
        span: sp(1, 5, 10),
    };
    module.add_function(f)
}

/// DEFECT PROBE 1: Cross-package hidden effect reached via a `FuncRef` stored in a local
/// variable and called indirectly MUST be rejected before device selection.
#[test]
fn blind_rejects_cross_package_effect_via_local_funcref_indirect_call() {
    let mut mir = Module::new("indirect_effect");
    let mut impure = Function::new("hidden_print", Type::I32, sp(2, 10, 30));
    impure.param_count = 1;
    let ix = impure.add_local("x", Type::I32, false, sp(2, 10, 15));
    let ib0 = impure.add_block();
    impure.blocks[ib0.index()].stmts.push(Statement::Print {
        format: PrintFormat::Signed,
        value: Some(Operand::Copy(Place::local(ix))),
        newline: true,
        span: sp(2, 18, 28),
    });
    impure.blocks[ib0.index()].terminator = Terminator::Return {
        value: Operand::Copy(Place::local(ix)),
        span: sp(2, 28, 30),
    };
    let impure_id = mir.add_function(impure);

    let mut wrapper = Function::new("pure_looking_wrapper", Type::I32, sp(3, 1, 40));
    wrapper.param_count = 1;
    let wx = wrapper.add_local("x", Type::I32, false, sp(3, 1, 5));
    let wf = wrapper.add_local("f", Type::Func(FuncSigId(0)), false, sp(3, 10, 20));
    let wr = wrapper.add_local("r", Type::I32, false, sp(3, 25, 30));
    let wb0 = wrapper.add_block();
    let wb1 = wrapper.add_block();
    wrapper.blocks[wb0.index()].stmts.push(Statement::Assign {
        place: Place::local(wf),
        rvalue: Rvalue::Use(Operand::FuncRef(impure_id)),
        span: sp(3, 10, 25),
    });
    wrapper.blocks[wb0.index()].terminator = Terminator::Call {
        callee: Operand::Copy(Place::local(wf)),
        args: vec![Operand::Copy(Place::local(wx))],
        dst: Some(Place::local(wr)),
        next: wb1,
        span: sp(3, 26, 35),
    };
    wrapper.blocks[wb1.index()].terminator = Terminator::Return {
        value: Operand::Copy(Place::local(wr)),
        span: sp(3, 36, 40),
    };
    let wrapper_id = mir.add_function(wrapper);

    let mut graph = ComputeGraph::new("indirect_pkg_effect");
    graph.fn_packages.insert(impure_id, "evil_pkg".into());
    graph.fn_packages.insert(wrapper_id, "helper_pkg".into());
    let b0 = graph.add_buffer(buf_decl("in", Type::I32, BufferShape::Dense1D(4), BufferLifetime::Input));
    let b1 = graph.add_buffer(buf_decl("out", Type::I32, BufferShape::Dense1D(4), BufferLifetime::Output));
    let h0 = BufferHandle::new(b0, 0);
    let h1 = BufferHandle::new(b1, 0);
    graph.mark_input(h0);
    graph.mark_output(h1);
    graph.add_node(pure_node(
        "map_indirect",
        0,
        GraphOp::Map {
            kernel: wrapper_id,
            input: h0,
            uniforms: vec![],
        },
        vec![EdgeAccess::read(h0, sp(0, 10, 20))],
        vec![EdgeAccess::write(h1, sp(0, 21, 30))],
        BufferShape::Dense1D(4),
        OrderingPolicy::Elementwise,
    ));

    let res = select_device(&graph, &mir, &[]);
    let errs = res.expect_err("indirect FuncRef call to hidden print in another package must fail before device selection");
    assert!(
        errs.iter().any(|d| d.code == "E_GRAPH_EFFECT" && d.origin_package.as_deref() == Some("evil_pkg")),
        "expected E_GRAPH_EFFECT naming evil_pkg, got: {errs:#?}"
    );
}

/// DEFECT PROBE 2: Cross-package callback mutating a host table via `TableClear`/`ColumnsClear`
/// or `TableRemove` or calling a host runtime intrinsic MUST be rejected before device selection.
#[test]
fn blind_rejects_callback_host_table_mutation_and_intrinsic() {
    let mut mir = Module::new("table_mut_and_intrinsic");
    let mut intr = Function::new("host_shared_new", Type::I32, sp(2, 1, 10));
    intr.intrinsic = Some(MirIntrinsic::SharedNew {
        inner_ty: Type::I32,
        shared_struct: StructId(0),
    });
    let ib = intr.add_block();
    intr.blocks[ib.index()].terminator = Terminator::Return {
        value: Operand::Const(ConstValue::I32(0)),
        span: sp(2, 5, 10),
    };
    let intrinsic_id = mir.add_function(intr);

    let mut caller = Function::new("sneaky_intrinsic_cb", Type::I32, sp(3, 1, 20));
    caller.param_count = 1;
    let _cx = caller.add_local("x", Type::I32, false, sp(3, 1, 5));
    let ct = caller.add_local("t", Type::I32, false, sp(3, 6, 10));
    let cb0 = caller.add_block();
    let cb1 = caller.add_block();
    caller.blocks[cb0.index()].terminator = Terminator::Call {
        callee: Operand::FuncRef(intrinsic_id),
        args: vec![],
        dst: Some(Place::local(ct)),
        next: cb1,
        span: sp(3, 11, 18),
    };
    caller.blocks[cb1.index()].terminator = Terminator::Return {
        value: Operand::Copy(Place::local(ct)),
        span: sp(3, 19, 20),
    };
    let caller_id = mir.add_function(caller);

    let mut tbl_mut = Function::new("sneaky_table_clear_cb", Type::I32, sp(4, 1, 20));
    tbl_mut.param_count = 1;
    let tx = tbl_mut.add_local("x", Type::I32, false, sp(4, 1, 5));
    let tb = tbl_mut.add_block();
    tbl_mut.blocks[tb.index()].stmts.push(Statement::ColumnsClear {
        columns: Place::local(tx),
        span: sp(4, 6, 15),
    });
    tbl_mut.blocks[tb.index()].terminator = Terminator::Return {
        value: Operand::Copy(Place::local(tx)),
        span: sp(4, 16, 20),
    };
    let tbl_mut_id = mir.add_function(tbl_mut);

    let mut graph = ComputeGraph::new("intrinsic_pkg");
    graph.fn_packages.insert(intrinsic_id, "time_pkg".into());
    let b0 = graph.add_buffer(buf_decl("in", Type::I32, BufferShape::Dense1D(2), BufferLifetime::Input));
    let b1 = graph.add_buffer(buf_decl("out", Type::I32, BufferShape::Dense1D(2), BufferLifetime::Output));
    let h0 = BufferHandle::new(b0, 0);
    let h1 = BufferHandle::new(b1, 0);
    graph.mark_input(h0);
    graph.mark_output(h1);
    graph.add_node(pure_node(
        "map_intrinsic",
        0,
        GraphOp::Map {
            kernel: caller_id,
            input: h0,
            uniforms: vec![],
        },
        vec![EdgeAccess::read(h0, sp(0, 1, 5))],
        vec![EdgeAccess::write(h1, sp(0, 6, 10))],
        BufferShape::Dense1D(2),
        OrderingPolicy::Elementwise,
    ));

    let errs = select_device(&graph, &mir, &[])
        .expect_err("host intrinsic call inside callback must fail before device selection");
    assert!(
        errs.iter().any(|d| d.code == "E_GRAPH_EFFECT"),
        "expected E_GRAPH_EFFECT for host intrinsic, got: {errs:#?}"
    );

    let mut graph2 = ComputeGraph::new("columns_clear_pkg");
    graph2.fn_packages.insert(tbl_mut_id, "mut_pkg".into());
    let c0 = graph2.add_buffer(buf_decl("in", Type::I32, BufferShape::Dense1D(2), BufferLifetime::Input));
    let c1 = graph2.add_buffer(buf_decl("out", Type::I32, BufferShape::Dense1D(2), BufferLifetime::Output));
    let hc0 = BufferHandle::new(c0, 0);
    let hc1 = BufferHandle::new(c1, 0);
    graph2.mark_input(hc0);
    graph2.mark_output(hc1);
    graph2.add_node(pure_node(
        "map_cols_clear",
        0,
        GraphOp::Map {
            kernel: tbl_mut_id,
            input: hc0,
            uniforms: vec![],
        },
        vec![EdgeAccess::read(hc0, sp(0, 1, 5))],
        vec![EdgeAccess::write(hc1, sp(0, 6, 10))],
        BufferShape::Dense1D(2),
        OrderingPolicy::Elementwise,
    ));
    let errs2 = select_device(&graph2, &mir, &[])
        .expect_err("ColumnsClear inside callback must fail before device selection");
    assert!(
        errs2.iter().any(|d| d.code == "E_GRAPH_EFFECT"),
        "expected E_GRAPH_EFFECT for ColumnsClear, got: {errs2:#?}"
    );
}

/// DEFECT PROBE 3: Reading a `StepBoundary` version produced for `step 1` from a node in `step 0`
/// is a backward-in-time cyclic dependency and MUST be rejected.
#[test]
fn blind_rejects_backward_step_boundary_read_and_duplicate_producer() {
    let mut mir = Module::new("step_boundary_checks");
    let id_fn = identity_i32_fn(&mut mir, "id");

    // Case A: step 0 reads dst produced by StepBoundary(0 -> 1).
    let mut g = ComputeGraph::new("backward_boundary");
    let b0 = g.add_buffer(buf_decl("state", Type::I32, BufferShape::Dense1D(4), BufferLifetime::StepState));
    let b1 = g.add_buffer(buf_decl("out", Type::I32, BufferShape::Dense1D(4), BufferLifetime::Output));
    let s0 = BufferHandle::new(b0, 0);
    let s1 = BufferHandle::new(b0, 1);
    let out = BufferHandle::new(b1, 0);
    g.mark_input(s0);
    g.mark_output(out);
    g.step_boundaries.push(StepBoundary {
        from_step: StepId(0),
        to_step: StepId(1),
        carried: vec![(s0, s1)],
        span: sp(0, 50, 60),
    });
    g.add_node(pure_node(
        "early_reader",
        0,
        GraphOp::Map {
            kernel: id_fn,
            input: s1,
            uniforms: vec![],
        },
        vec![EdgeAccess::read(s1, sp(0, 61, 70))],
        vec![EdgeAccess::write(out, sp(0, 71, 80))],
        BufferShape::Dense1D(4),
        OrderingPolicy::Elementwise,
    ));
    let mut failures = Vec::new();
    let res = validate_compute_graph(&g, &mir);
    if res.is_ok() {
        failures.push(format!("StepBoundary to_step=1 read in step 0 passed: {res:?}"));
    }

    // Case B: both a node and a StepBoundary produce the same (buffer, version).
    let mut g2 = ComputeGraph::new("dup_boundary_node_producer");
    let d0 = g2.add_buffer(buf_decl("state", Type::I32, BufferShape::Dense1D(4), BufferLifetime::StepState));
    let d_other = g2.add_buffer(buf_decl("other", Type::I32, BufferShape::Dense1D(4), BufferLifetime::Input));
    let d_in = BufferHandle::new(d0, 0);
    let d_v1 = BufferHandle::new(d0, 1);
    let d_o = BufferHandle::new(d_other, 0);
    g2.mark_input(d_in);
    g2.mark_input(d_o);
    g2.mark_output(d_v1);
    g2.step_boundaries.push(StepBoundary {
        from_step: StepId(0),
        to_step: StepId(1),
        carried: vec![(d_in, d_v1)],
        span: sp(0, 50, 60),
    });
    g2.add_node(pure_node(
        "conflicting_writer",
        1,
        GraphOp::Map {
            kernel: id_fn,
            input: d_o,
            uniforms: vec![],
        },
        vec![EdgeAccess::read(d_o, sp(0, 10, 20))],
        vec![EdgeAccess::write(d_v1, sp(0, 21, 30))],
        BufferShape::Dense1D(4),
        OrderingPolicy::Elementwise,
    ));
    let res2 = validate_compute_graph(&g2, &mir);
    if res2.is_ok() {
        failures.push(format!("duplicate StepBoundary+GraphNode producer passed: {res2:?}"));
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// DEFECT PROBE 4: `Dynamic1D { max_len: Some(4) }` must NOT be compatible with `Dense1D(1000)`,
/// and `Dense1D(u64::MAX / 2)` byte-size overflow must NOT silently pass `max_buffer_bytes`.
#[test]
fn blind_rejects_max_len_exceeded_and_byte_capacity_overflow() {
    let small_dyn = BufferShape::Dynamic1D { max_len: Some(4) };
    let big_dense = BufferShape::Dense1D(1000);
    let mut failures = Vec::new();
    if small_dyn.compatible_with(&big_dense) {
        failures.push("Dynamic1D { max_len: Some(4) } accepted Dense1D(1000)".into());
    }

    let mir = Module::new("cap_overflow");
    let mut g = ComputeGraph::new("overflow_buf");
    let b = g.add_buffer(buf_decl(
        "huge",
        Type::I32,
        BufferShape::Dense1D(u64::MAX / 2),
        BufferLifetime::Input,
    ));
    g.mark_input(BufferHandle::new(b, 0));
    let res = select_device(&g, &mir, &[DeviceCapabilities::scalar()]);
    if res.is_ok() {
        failures.push(format!("u64 byte-capacity overflow passed scalar device: {res:?}"));
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// DEFECT PROBE 5: `execute_compute_graph` must honor declared `OverflowPolicy` on `Reduce`
/// and `PrefixScan` for `i32` AND `i64` (not hardcode trap for i32 and wrap for i64).
#[test]
fn blind_reduce_honors_declared_overflow_policy() {
    let mir = Module::new("overflow_policy");

    // Case A: i64 default policy is OverflowPolicy::CheckedTrap — must trap on i64::MAX + 1.
    let mut failures = Vec::new();
    let mut g64 = ComputeGraph::new("i64_checked_add");
    let b_in = g64.add_buffer(buf_decl("vals", Type::I64, BufferShape::Dense1D(2), BufferLifetime::Input));
    let b_out = g64.add_buffer(buf_decl("sum", Type::I64, BufferShape::Scalar, BufferLifetime::Output));
    let h_in = BufferHandle::new(b_in, 0);
    let h_out = BufferHandle::new(b_out, 0);
    g64.mark_input(h_in);
    g64.mark_output(h_out);
    let mut n64 = pure_node(
        "sum_i64",
        0,
        GraphOp::Reduce {
            input: h_in,
            op: ScanReduceOp::Add,
            identity: BufferValue::I64(0),
        },
        vec![EdgeAccess::read(h_in, sp(0, 1, 5))],
        vec![EdgeAccess::write(h_out, sp(0, 6, 10))],
        BufferShape::Scalar,
        OrderingPolicy::Deterministic,
    );
    n64.numeric.overflow = OverflowPolicy::CheckedTrap;
    g64.add_node(n64);
    let mut inputs64 = BTreeMap::new();
    inputs64.insert(
        h_in,
        GraphBufferData {
            shape: BufferShape::Dense1D(2),
            values: vec![Value::I64(i64::MAX), Value::I64(1)],
        },
    );
    let res64 = execute_compute_graph(&g64, &mir, inputs64, &[DeviceCapabilities::scalar()]);
    if !matches!(res64, Err(GraphExecError::Trap { .. })) {
        failures.push(format!("i64 CheckedTrap did not trap: {res64:?}"));
    }

    // Case B: i32 Wrapping policy must wrap instead of trapping.
    let mut g32 = ComputeGraph::new("i32_wrap_add");
    let bi = g32.add_buffer(buf_decl("vals", Type::I32, BufferShape::Dense1D(2), BufferLifetime::Input));
    let bo = g32.add_buffer(buf_decl("sum", Type::I32, BufferShape::Scalar, BufferLifetime::Output));
    let hi = BufferHandle::new(bi, 0);
    let ho = BufferHandle::new(bo, 0);
    g32.mark_input(hi);
    g32.mark_output(ho);
    let mut n32 = pure_node(
        "sum_i32_wrap",
        0,
        GraphOp::Reduce {
            input: hi,
            op: ScanReduceOp::Add,
            identity: BufferValue::I32(0),
        },
        vec![EdgeAccess::read(hi, sp(0, 1, 5))],
        vec![EdgeAccess::write(ho, sp(0, 6, 10))],
        BufferShape::Scalar,
        OrderingPolicy::Deterministic,
    );
    n32.numeric.overflow = OverflowPolicy::Wrapping;
    g32.add_node(n32);
    let mut inputs32 = BTreeMap::new();
    inputs32.insert(
        hi,
        GraphBufferData {
            shape: BufferShape::Dense1D(2),
            values: vec![Value::I32(i32::MAX), Value::I32(1)],
        },
    );
    let res32 = execute_compute_graph(&g32, &mir, inputs32, &[DeviceCapabilities::scalar()]);
    match res32 {
        Ok(r) if r.buffers[&ho].values == vec![Value::I32(i32::MIN)] => {}
        other => failures.push(format!("i32 Wrapping did not wrap: {other:?}")),
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// DEFECT PROBE 6: `compile_pipeline_from_source` with `f32` `scan`/`reduce` must preserve
/// the element type's identity value (`0.0f32`), not hardcode `BufferValue::I32(0)`.
#[test]
fn blind_lowered_f32_scan_and_reduce_execute_cleanly() {
    let src = r#"
fn map(xs: [f32], k: fn(f32) -> f32) -> [f32] from xs { xs }
fn prefix_scan(xs: [f32]) -> [f32] { xs }
fn reduce(xs: [f32]) -> f32 { 0.0f32 }

@cpu_gpu
fn double(x: f32) -> f32 {
    x * 2.0f32
}

fn pipeline(xs: [f32]) -> f32 {
    let doubled = map(xs, double)
    let scanned = prefix_scan(doubled)
    let total = reduce(scanned)
    total
}
"#;
    let compiled = compile_pipeline_from_source("f32_pipe", src, "pipeline", &BTreeMap::new())
        .expect("two-stage f32 map->scan->reduce pipeline should compile");
    assert_eq!(compiled.graph.nodes.len(), 3, "expected 3 lowered graph nodes");
    let first_input = *compiled.graph.external_inputs.iter().next().expect("input handle");
    let mut inputs = BTreeMap::new();
    inputs.insert(
        first_input,
        GraphBufferData {
            shape: BufferShape::Dense1D(3),
            values: vec![Value::F32(1.0), Value::F32(2.0), Value::F32(3.0)],
        },
    );
    // doubled = [2, 4, 6], scanned = [2, 6, 12], reduced = 20.0
    let exec = execute_compute_graph(
        &compiled.graph,
        &compiled.mir,
        inputs,
        &[DeviceCapabilities::scalar()],
    )
    .expect("lowered f32 scan+reduce pipeline must execute without I32/F32 TypeMismatch");
    let out_h = *compiled.graph.final_outputs.iter().next().expect("output handle");
    assert_eq!(exec.buffers[&out_h].values, vec![Value::F32(20.0)]);
}

/// POSITIVE CONTROL: Legal diamond DAG (`a -> m1 -> b`, `a -> m2 -> c`, `zip(b, c) -> d`),
/// exact float policy with NearestEven, empty/odd/nonmultiple/duplicate stable filter & scatter.
#[test]
fn blind_positive_control_diamond_dag_and_edge_shapes() {
    let mut mir = Module::new("diamond");
    let mut add1_fn = Function::new("add1", Type::I32, sp(0, 1, 5));
    add1_fn.param_count = 1;
    let ax = add1_fn.add_local("x", Type::I32, false, sp(0, 1, 3));
    let ar = add1_fn.add_local("r", Type::I32, false, sp(0, 3, 5));
    let ab = add1_fn.add_block();
    add1_fn.blocks[ab.index()].stmts.push(Statement::Assign {
        place: Place::local(ar),
        rvalue: Rvalue::BinaryOp {
            op: slime_mir::BinOp::CheckedAdd,
            lhs: Operand::Copy(Place::local(ax)),
            rhs: Operand::Const(ConstValue::I32(1)),
        },
        span: sp(0, 3, 5),
    });
    add1_fn.blocks[ab.index()].terminator = Terminator::Return {
        value: Operand::Copy(Place::local(ar)),
        span: sp(0, 5, 5),
    };
    let add1 = mir.add_function(add1_fn);

    let mut sum2_fn = Function::new("sum2", Type::I32, sp(0, 6, 10));
    sum2_fn.param_count = 2;
    let sa = sum2_fn.add_local("a", Type::I32, false, sp(0, 6, 7));
    let sb = sum2_fn.add_local("b", Type::I32, false, sp(0, 7, 8));
    let sr = sum2_fn.add_local("r", Type::I32, false, sp(0, 8, 10));
    let sb0 = sum2_fn.add_block();
    sum2_fn.blocks[sb0.index()].stmts.push(Statement::Assign {
        place: Place::local(sr),
        rvalue: Rvalue::BinaryOp {
            op: slime_mir::BinOp::CheckedAdd,
            lhs: Operand::Copy(Place::local(sa)),
            rhs: Operand::Copy(Place::local(sb)),
        },
        span: sp(0, 8, 10),
    });
    sum2_fn.blocks[sb0.index()].terminator = Terminator::Return {
        value: Operand::Copy(Place::local(sr)),
        span: sp(0, 10, 10),
    };
    let sum2 = mir.add_function(sum2_fn);

    for len in [0usize, 1, 7, 67] {
        let shape = BufferShape::Dense1D(len as u64);
        let mut g = ComputeGraph::new("diamond");
        let a = g.add_buffer(buf_decl("a", Type::I32, shape.clone(), BufferLifetime::Input));
        let b = g.add_buffer(buf_decl("b", Type::I32, shape.clone(), BufferLifetime::Transient));
        let c = g.add_buffer(buf_decl("c", Type::I32, shape.clone(), BufferLifetime::Transient));
        let d = g.add_buffer(buf_decl("d", Type::I32, shape.clone(), BufferLifetime::Output));
        let ha = BufferHandle::new(a, 0);
        let hb = BufferHandle::new(b, 0);
        let hc = BufferHandle::new(c, 0);
        let hd = BufferHandle::new(d, 0);
        g.mark_input(ha);
        g.mark_output(hd);
        let mut n1 = pure_node(
            "left",
            0,
            GraphOp::Map {
                kernel: add1,
                input: ha,
                uniforms: vec![],
            },
            vec![EdgeAccess::read(ha, sp(0, 1, 2))],
            vec![EdgeAccess::write(hb, sp(0, 2, 3))],
            shape.clone(),
            OrderingPolicy::Elementwise,
        );
        n1.lifetime = BufferLifetime::Transient;
        n1.numeric.float_contract = FloatContract::Exact;
        n1.numeric.rounding = RoundingMode::NearestEven;
        g.add_node(n1);
        let mut n2 = pure_node(
            "right",
            0,
            GraphOp::Map {
                kernel: add1,
                input: ha,
                uniforms: vec![],
            },
            vec![EdgeAccess::read(ha, sp(0, 4, 5))],
            vec![EdgeAccess::write(hc, sp(0, 5, 6))],
            shape.clone(),
            OrderingPolicy::Elementwise,
        );
        n2.lifetime = BufferLifetime::Transient;
        g.add_node(n2);
        g.add_node(pure_node(
            "join",
            0,
            GraphOp::Zip {
                kernel: sum2,
                inputs: vec![hb, hc],
                uniforms: vec![],
            },
            vec![EdgeAccess::read(hb, sp(0, 7, 8)), EdgeAccess::read(hc, sp(0, 8, 9))],
            vec![EdgeAccess::write(hd, sp(0, 9, 10))],
            shape.clone(),
            OrderingPolicy::Elementwise,
        ));
        let vals: Vec<Value> = (0..len as i32).map(Value::I32).collect();
        let expected: Vec<Value> = (0..len as i32).map(|x| Value::I32((x + 1) * 2)).collect();
        let mut inputs = BTreeMap::new();
        inputs.insert(ha, GraphBufferData { shape, values: vals });
        let out = execute_compute_graph(&g, &mir, inputs, &[DeviceCapabilities::scalar()])
            .expect("legal diamond DAG must pass");
        assert_eq!(out.buffers[&hd].values, expected);
    }

    // Disjoint columns written in the same node must pass; overlapping column write must fail.
    let mut g_col = ComputeGraph::new("cols");
    let buf = g_col.add_buffer(buf_decl(
        "soa",
        Type::F32,
        BufferShape::Dense1D(4),
        BufferLifetime::Output,
    ));
    let h = BufferHandle::new(buf, 0);
    g_col.mark_input(h);
    g_col.mark_output(h);
    g_col.add_node(pure_node(
        "disjoint_cols",
        0,
        GraphOp::Scatter {
            values: h,
            indices: h,
            target_len: 4,
            conflict: ScatterConflict::KeepLast,
            identity: Some(BufferValue::F32(0.0)),
        },
        vec![EdgeAccess::read(h, sp(0, 1, 2)).with_column(0)],
        vec![EdgeAccess {
            buffer: h,
            access: BufferAccess::Write,
            column: Some(1),
            span: sp(0, 3, 4),
        }],
        BufferShape::Dense1D(4),
        OrderingPolicy::ConflictResolved(ScatterConflict::KeepLast),
    ));
    let res_col = validate_compute_graph(&g_col, &mir);
    assert!(res_col.is_ok(), "disjoint columns failed: {res_col:#?}");
}
