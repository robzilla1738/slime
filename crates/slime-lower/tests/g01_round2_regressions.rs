//! Round 2 regression tests for every defect reported in G01 review #430.

use std::collections::BTreeMap;

use slime_gpu::{compile_gpu_module, BackendLimits, CompileOptions};
use slime_lower::compute_graph::{compile_mir_fn_to_gpu, compile_pipeline_from_source};
use slime_mir::graph::{
    select_device, validate_compute_graph, BufferDecl, BufferHandle, BufferId, BufferLayoutKind,
    BufferLifetime, BufferShape, BufferValue, ComputeGraph, DeviceCapabilities, EdgeAccess,
    GraphNode, GraphOp, NodeId, NumericPolicy, OrderingPolicy, OverflowPolicy, PurityContract,
    ScanReduceOp, StepBoundary, StepId, TrapPolicy,
};
use slime_mir::passes::gpu::{check_gpu_roots_for_target, GpuTargetProfile};
use slime_mir::{
    Function, MirIntrinsic, Module, Operand, Place, PrintFormat, Rvalue, Span, Statement,
    Terminator, TrapCode, Type,
};
use slime_vm::compute_graph::{execute_compute_graph, GraphBufferData, GraphExecError};
use slime_vm::gpu_oracle::{run_compute, OracleValue};
use slime_vm::Value;

fn sp(a: u32, b: u32) -> Span {
    Span::new(0, a, b)
}

fn empty_node(
    name: &str,
    step: u32,
    op: GraphOp,
    inputs: Vec<EdgeAccess>,
    outputs: Vec<EdgeAccess>,
    shape: BufferShape,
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
        ordering: OrderingPolicy::Elementwise,
        traps: TrapPolicy::default(),
        purity: PurityContract::Pure,
        lifetime: BufferLifetime::Output,
        span: sp(1, 2),
    }
}

fn run_unary_oracle(
    gpu_module: &slime_gpu::GpuModule,
    entry_name: &str,
    in_vals: Vec<OracleValue>,
) -> Vec<OracleValue> {
    let n = in_vals.len();
    let mut globals = BTreeMap::from([
        (0u32, OracleValue::Array(in_vals)),
        (1u32, OracleValue::Array(vec![OracleValue::Unit; 64.max(n)])),
        (2u32, OracleValue::U32(n as u32)),
    ]);
    let groups = (n.max(1) as u32).div_ceil(64);
    run_compute(gpu_module, entry_name, [groups, 1, 1], &mut globals).expect("oracle run");
    let OracleValue::Array(mut out) = globals.remove(&1).expect("output slot") else {
        panic!("expected array output");
    };
    out.truncate(n);
    out
}

fn vec2u_to_u64(v: &OracleValue) -> u64 {
    match v {
        OracleValue::Vec { bits, .. } => u64::from(bits[0]) | (u64::from(bits[1]) << 32),
        other => panic!("expected vec2<u32>, got {other:?}"),
    }
}

fn u64_to_vec2u(v: u64) -> OracleValue {
    OracleValue::vec_u32(&[v as u32, (v >> 32) as u32])
}

fn run_oracle_f64_bits(src: &str, fn_name: &str, inputs: &[f64]) -> Vec<u64> {
    let (_mir, kernel) = compile_mir_fn_to_gpu(
        "g01_r2",
        src,
        fn_name,
        GpuTargetProfile::portable_emulated_64(),
        64,
    )
    .expect("compile kernel");
    let _bundle = compile_gpu_module(
        &kernel.gpu_module,
        &BackendLimits::default(),
        &CompileOptions::default(),
    )
    .expect("compile all 4 backends");
    let in_vals = inputs.iter().map(|&v| u64_to_vec2u(v.to_bits())).collect();
    run_unary_oracle(&kernel.gpu_module, &kernel.entry_name, in_vals)
        .iter()
        .map(vec2u_to_u64)
        .collect()
}

#[test]
fn round2_purity_catches_local_funcref_intrinsic_and_table_mutations() {
    // 1. Indirect call through a local FuncRef reaching Statement::Print in `evil_pkg`.
    let mut m = Module::new("purity_funcref");
    let mut bad_print = Function::new("bad_print", Type::Unit, sp(10, 20));
    let b0 = bad_print.add_block();
    bad_print.block_mut(b0).push(Statement::Print {
        value: Some(Operand::Const(slime_mir::ConstValue::U32(1))),
        format: PrintFormat::Unsigned,
        newline: false,
        span: sp(12, 18),
    });
    bad_print.block_mut(b0).set_term(Terminator::Return {
        value: Operand::Const(slime_mir::ConstValue::Unit),
        span: sp(18, 20),
    });
    let bad_id = m.add_function(bad_print);

    let mut caller = Function::new("caller", Type::I32, sp(30, 50));
    let x = caller.add_local("x", Type::I32, false, sp(30, 31));
    caller.param_count = 1;
    let fn_local = caller.add_local("f", Type::Func(slime_mir::FuncSigId(0)), false, sp(32, 33));
    let ret_tmp = caller.add_local("u", Type::Unit, false, sp(39, 40));
    let cb0 = caller.add_block();
    let cb1 = caller.add_block();
    caller.block_mut(cb0).push(Statement::Assign {
        place: Place::local(fn_local),
        rvalue: Rvalue::Use(Operand::FuncRef(bad_id)),
        span: sp(32, 38),
    });
    caller.block_mut(cb0).set_term(Terminator::Call {
        callee: Operand::Copy(Place::local(fn_local)),
        args: vec![],
        dst: Some(Place::local(ret_tmp)),
        next: cb1,
        span: sp(39, 42),
    });
    caller.block_mut(cb1).set_term(Terminator::Return {
        value: Operand::Copy(Place::local(x)),
        span: sp(43, 45),
    });
    let caller_id = m.add_function(caller);

    let mut g = ComputeGraph::new("g_indirect");
    g.fn_packages.insert(bad_id, "evil_pkg".into());
    let b_in = BufferHandle::new(
        g.add_buffer(BufferDecl {
            id: BufferId(0),
            name: "in".into(),
            elem_ty: Type::I32,
            shape: BufferShape::Dense1D(4),
            layout: BufferLayoutKind::Std430,
            lifetime: BufferLifetime::Input,
            byte_capacity: None,
            span: sp(1, 2),
        }),
        0,
    );
    let b_out = BufferHandle::new(
        g.add_buffer(BufferDecl {
            id: BufferId(0),
            name: "out".into(),
            elem_ty: Type::I32,
            shape: BufferShape::Dense1D(4),
            layout: BufferLayoutKind::Std430,
            lifetime: BufferLifetime::Output,
            byte_capacity: None,
            span: sp(2, 3),
        }),
        0,
    );
    g.mark_input(b_in);
    g.add_node(empty_node(
        "n",
        0,
        GraphOp::Map {
            kernel: caller_id,
            input: b_in,
            uniforms: vec![],
        },
        vec![EdgeAccess::read(b_in, sp(1, 2))],
        vec![EdgeAccess::write(b_out, sp(2, 3))],
        BufferShape::Dense1D(4),
    ));

    // Must fail with E_GRAPH_EFFECT before device selection (even with empty candidates!).
    let errs = select_device(&g, &m, &[]).expect_err("must reject local FuncRef effect");
    assert!(
        errs.iter()
            .any(|e| e.code == "E_GRAPH_EFFECT" && e.origin_package.as_deref() == Some("evil_pkg")),
        "expected E_GRAPH_EFFECT from evil_pkg, got {errs:?}"
    );
    assert!(
        check_gpu_roots_for_target(
            &m,
            &[(caller_id, slime_mir::GpuStage::Compute)],
            GpuTargetProfile::portable_emulated_64(),
        )
        .is_err(),
        "GPU checker must reject hidden Print via local FuncRef"
    );

    // 2. MirIntrinsic::SharedNew and Statement::ColumnsClear bypasses must fail with E_GRAPH_EFFECT.
    let mut m2 = Module::new("purity_intrinsic");
    let mut intr_fn = Function::new("intr", Type::I32, sp(1, 5));
    intr_fn.intrinsic = Some(MirIntrinsic::SharedNew {
        inner_ty: Type::I32,
        shared_struct: slime_mir::StructId(0),
    });
    let ib0 = intr_fn.add_block();
    intr_fn.block_mut(ib0).set_term(Terminator::Return {
        value: Operand::Const(slime_mir::ConstValue::I32(0)),
        span: sp(1, 5),
    });
    let intr_id = m2.add_function(intr_fn);

    let mut cols_fn = Function::new("cols_clear", Type::I32, sp(6, 10));
    let cl = cols_fn.add_local("c", Type::I32, true, sp(6, 7));
    let cb = cols_fn.add_block();
    cols_fn.block_mut(cb).push(Statement::ColumnsClear {
        columns: Place::local(cl),
        span: sp(7, 9),
    });
    cols_fn.block_mut(cb).set_term(Terminator::Return {
        value: Operand::Const(slime_mir::ConstValue::I32(0)),
        span: sp(9, 10),
    });
    let cols_id = m2.add_function(cols_fn);

    for (label, fid) in [("intrinsic", intr_id), ("columns_clear", cols_id)] {
        let mut g2 = ComputeGraph::new(label);
        let bi = BufferHandle::new(
            g2.add_buffer(BufferDecl {
                id: BufferId(0),
                name: "i".into(),
                elem_ty: Type::I32,
                shape: BufferShape::Dense1D(2),
                layout: BufferLayoutKind::Std430,
                lifetime: BufferLifetime::Input,
                byte_capacity: None,
                span: sp(1, 2),
            }),
            0,
        );
        let bo = BufferHandle::new(
            g2.add_buffer(BufferDecl {
                id: BufferId(0),
                name: "o".into(),
                elem_ty: Type::I32,
                shape: BufferShape::Dense1D(2),
                layout: BufferLayoutKind::Std430,
                lifetime: BufferLifetime::Output,
                byte_capacity: None,
                span: sp(2, 3),
            }),
            0,
        );
        g2.mark_input(bi);
        g2.add_node(empty_node(
            label,
            0,
            GraphOp::Map {
                kernel: fid,
                input: bi,
                uniforms: vec![],
            },
            vec![EdgeAccess::read(bi, sp(1, 2))],
            vec![EdgeAccess::write(bo, sp(2, 3))],
            BufferShape::Dense1D(2),
        ));
        let e = select_device(&g2, &m2, &[]).expect_err(label);
        assert!(
            e.iter().any(|d| d.code == "E_GRAPH_EFFECT"),
            "{label}: got {e:?}"
        );
    }
}

#[test]
fn round2_step_boundary_columns_shape_and_capacity_overflow() {
    let m = Module::new("graph_checks");
    let mk_buf = |g: &mut ComputeGraph, name: &str, shape: BufferShape, lifetime: BufferLifetime| -> BufferId {
        g.add_buffer(BufferDecl {
            id: BufferId(0),
            name: name.into(),
            elem_ty: Type::I32,
            shape,
            layout: BufferLayoutKind::Std430,
            lifetime,
            byte_capacity: Some(1024),
            span: sp(1, 2),
        })
    };

    // Step 0 reading StepBoundary(0->1) dst must fail with E_GRAPH_CYCLE.
    let mut g_early = ComputeGraph::new("early_read");
    let s = mk_buf(&mut g_early, "s", BufferShape::Dense1D(4), BufferLifetime::StepState);
    let s0 = BufferHandle::new(s, 0);
    let s1 = BufferHandle::new(s, 1);
    let out = BufferHandle::new(
        mk_buf(&mut g_early, "out", BufferShape::Dense1D(4), BufferLifetime::Output),
        0,
    );
    g_early.mark_input(s0);
    g_early.step_boundaries.push(StepBoundary {
        from_step: StepId(0),
        to_step: StepId(1),
        carried: vec![(s0, s1)],
        span: sp(1, 2),
    });
    g_early.add_node(empty_node(
        "bad_read",
        0,
        GraphOp::Map {
            kernel: slime_mir::FuncId(0),
            input: s1,
            uniforms: vec![],
        },
        vec![EdgeAccess::read(s1, sp(1, 2))],
        vec![EdgeAccess::write(out, sp(2, 3))],
        BufferShape::Dense1D(4),
    ));
    let errs = validate_compute_graph(&g_early, &m).expect_err("step 0 reading step 1 boundary dst");
    assert!(errs.iter().any(|e| e.code == "E_GRAPH_CYCLE"), "{errs:?}");

    // Same BufferHandle produced by both StepBoundary and GraphNode must fail with E_GRAPH_VERSION.
    let mut g_dup = ComputeGraph::new("dup_sb_node");
    let d = mk_buf(&mut g_dup, "d", BufferShape::Dense1D(4), BufferLifetime::StepState);
    let d0 = BufferHandle::new(d, 0);
    let d1 = BufferHandle::new(d, 1);
    g_dup.mark_input(d0);
    g_dup.step_boundaries.push(StepBoundary {
        from_step: StepId(0),
        to_step: StepId(1),
        carried: vec![(d0, d1)],
        span: sp(1, 2),
    });
    g_dup.add_node(empty_node(
        "dup_prod",
        1,
        GraphOp::Map {
            kernel: slime_mir::FuncId(0),
            input: d0,
            uniforms: vec![],
        },
        vec![EdgeAccess::read(d0, sp(1, 2))],
        vec![EdgeAccess::write(d1, sp(2, 3))],
        BufferShape::Dense1D(4),
    ));
    let errs = validate_compute_graph(&g_dup, &m).expect_err("duplicate StepBoundary + node producer");
    assert!(errs.iter().any(|e| e.code == "E_GRAPH_VERSION"), "{errs:?}");

    // Disjoint same-version SoA columns (`read(h, col=0)` + `write(h, col=1)`) must succeed.
    let mut g_col = ComputeGraph::new("disjoint_cols");
    let cid = mk_buf(&mut g_col, "cols", BufferShape::Dense1D(4), BufferLifetime::StepState);
    let ch = BufferHandle::new(cid, 0);
    g_col.mark_input(ch);
    let mut re = EdgeAccess::read(ch, sp(1, 2));
    re.column = Some(0);
    let mut we = EdgeAccess::write(ch, sp(2, 3));
    we.column = Some(1);
    g_col.add_node(empty_node(
        "col_update",
        0,
        GraphOp::Map {
            kernel: slime_mir::FuncId(0),
            input: ch,
            uniforms: vec![],
        },
        vec![re],
        vec![we],
        BufferShape::Dense1D(4),
    ));
    validate_compute_graph(&g_col, &m).expect("disjoint SoA columns must pass");

    // Shape max_len check and u64 byte-size overflow check.
    assert!(!BufferShape::Dynamic1D { max_len: Some(4) }.compatible_with(&BufferShape::Dense1D(1000)));
    assert!(BufferShape::Dynamic1D { max_len: Some(10) }.compatible_with(&BufferShape::Dense1D(10)));

    let mut g_ov = ComputeGraph::new("u64_overflow");
    let big_in = BufferHandle::new(
        g_ov.add_buffer(BufferDecl {
            id: BufferId(0),
            name: "big_in".into(),
            elem_ty: Type::I32,
            shape: BufferShape::Dense1D(u64::MAX / 2),
            layout: BufferLayoutKind::Std430,
            lifetime: BufferLifetime::Input,
            byte_capacity: None,
            span: sp(1, 2),
        }),
        0,
    );
    let big_out = BufferHandle::new(
        g_ov.add_buffer(BufferDecl {
            id: BufferId(0),
            name: "big_out".into(),
            elem_ty: Type::I32,
            shape: BufferShape::Dense1D(u64::MAX / 2),
            layout: BufferLayoutKind::Std430,
            lifetime: BufferLifetime::Output,
            byte_capacity: None,
            span: sp(2, 3),
        }),
        0,
    );
    g_ov.mark_input(big_in);
    g_ov.add_node(empty_node(
        "big_map",
        0,
        GraphOp::Map {
            kernel: slime_mir::FuncId(0),
            input: big_in,
            uniforms: vec![],
        },
        vec![EdgeAccess::read(big_in, sp(1, 2))],
        vec![EdgeAccess::write(big_out, sp(2, 3))],
        BufferShape::Dense1D(u64::MAX / 2),
    ));
    let errs = select_device(&g_ov, &m, &[DeviceCapabilities::scalar()]).expect_err("u64 byte overflow");
    assert!(errs.iter().any(|e| e.code == "E_GRAPH_CAPACITY"), "{errs:?}");
}

#[test]
fn round2_executor_overflow_policy_and_lowered_f32_pipeline() {
    let m = Module::new("ov");
    let run_red = |ty: Type, vals: Vec<Value>, id: BufferValue, policy: OverflowPolicy| {
        let mut g = ComputeGraph::new("red");
        let bi = BufferHandle::new(
            g.add_buffer(BufferDecl {
                id: BufferId(0),
                name: "in".into(),
                elem_ty: ty.clone(),
                shape: BufferShape::Dense1D(vals.len() as u64),
                layout: BufferLayoutKind::Std430,
                lifetime: BufferLifetime::Input,
                byte_capacity: None,
                span: sp(1, 2),
            }),
            0,
        );
        let bo = BufferHandle::new(
            g.add_buffer(BufferDecl {
                id: BufferId(0),
                name: "out".into(),
                elem_ty: ty,
                shape: BufferShape::Scalar,
                layout: BufferLayoutKind::Packed,
                lifetime: BufferLifetime::Output,
                byte_capacity: None,
                span: sp(2, 3),
            }),
            0,
        );
        g.mark_input(bi);
        let mut n = empty_node(
            "reduce",
            0,
            GraphOp::Reduce {
                input: bi,
                op: ScanReduceOp::Add,
                identity: id,
            },
            vec![EdgeAccess::read(bi, sp(1, 2))],
            vec![EdgeAccess::write(bo, sp(2, 3))],
            BufferShape::Scalar,
        );
        n.numeric.overflow = policy;
        g.add_node(n);
        let res = execute_compute_graph(
            &g,
            &m,
            BTreeMap::from([(
                bi,
                GraphBufferData {
                    values: vals,
                    shape: BufferShape::Dense1D(2),
                },
            )]),
            &[DeviceCapabilities::scalar()],
        );
        res.map(|r| r.buffers[&bo].values[0].clone())
    };

    match run_red(
        Type::I64,
        vec![Value::I64(i64::MAX), Value::I64(1)],
        BufferValue::I64(0),
        OverflowPolicy::CheckedTrap,
    ) {
        Err(GraphExecError::Trap {
            code: TrapCode::IntegerOverflow,
            ..
        }) => {}
        other => panic!("expected i64 CheckedTrap overflow, got {other:?}"),
    }
    assert_eq!(
        run_red(
            Type::I32,
            vec![Value::I32(i32::MAX), Value::I32(1)],
            BufferValue::I32(0),
            OverflowPolicy::Wrapping,
        )
        .expect("wrap"),
        Value::I32(i32::MIN)
    );
    assert_eq!(
        run_red(
            Type::I32,
            vec![Value::I32(i32::MAX), Value::I32(5)],
            BufferValue::I32(0),
            OverflowPolicy::Saturating,
        )
        .expect("sat"),
        Value::I32(i32::MAX)
    );

    // Lowered f32 map -> prefix_scan -> reduce pipeline must execute without TypeMismatch.
    let src = r#"
fn map(xs: gpu_buf<f32>, f: fn(f32) -> f32) -> gpu_buf<f32> from xs { xs }
fn scan(xs: gpu_buf<f32>) -> gpu_buf<f32> { xs }
fn reduce(xs: gpu_buf<f32>) -> f32 { 0.0f32 }
fn double_f(x: f32) -> f32 { x * 2.0f32 }
fn pipe(xs: gpu_buf<f32>) {
    let a = map(xs, double_f)
    let b = scan(a)
    let _c = reduce(b)
}
"#;
    let compiled = compile_pipeline_from_source("f32_pipe", src, "pipe", &BTreeMap::new())
        .expect("compile f32 pipeline");
    let inp = *compiled.graph.external_inputs.iter().next().expect("input handle");
    let out_h = compiled.graph.nodes.last().expect("reduce node").outputs[0].buffer;
    let exec = execute_compute_graph(
        &compiled.graph,
        &compiled.mir,
        BTreeMap::from([(
            inp,
            GraphBufferData {
                values: vec![Value::F32(1.0), Value::F32(2.0), Value::F32(3.0)],
                shape: BufferShape::Dense1D(3),
            },
        )]),
        &[DeviceCapabilities::scalar()],
    )
    .expect("execute lowered f32 pipeline");
    // [1, 2, 3] -> double -> [2, 4, 6] -> inclusive scan -> [2, 6, 12] -> reduce -> 20.
    assert_eq!(exec.buffers[&out_h].values, vec![Value::F32(20.0)]);
}

#[test]
fn round2_bool_struct_sat_ops_and_emulated_64_edge_cases() {
    // 7. bool inside struct passes check, lowers, compiles to all 4 backends, and matches CPU.
    let bool_src = r#"
@copy
struct Flagged { ok: bool, value: i32 }
fn flip_flag(f: Flagged) -> Flagged {
    Flagged { ok: !f.ok, value: f.value + 1i32 }
}
"#;
    let (_mir, kernel) = compile_mir_fn_to_gpu(
        "bool_struct",
        bool_src,
        "flip_flag",
        GpuTargetProfile::portable_emulated_64(),
        64,
    )
    .expect("compile bool struct");
    let _bundle = compile_gpu_module(
        &kernel.gpu_module,
        &BackendLimits::default(),
        &CompileOptions::default(),
    )
    .expect("naga must accept bool struct storage IO");
    let io_sid = slime_gpu::GpuStructId(
        kernel
            .gpu_module
            .structs
            .iter()
            .position(|s| s.name.contains("Flagged") && s.name.ends_with("_io"))
            .expect("flagged io struct") as u32,
    );
    let out = run_unary_oracle(
        &kernel.gpu_module,
        &kernel.entry_name,
        vec![
            OracleValue::Struct {
                id: io_sid,
                fields: vec![OracleValue::U32(0), OracleValue::I32(10)],
            },
            OracleValue::Struct {
                id: io_sid,
                fields: vec![OracleValue::U32(1), OracleValue::I32(20)],
            },
        ],
    );
    assert_eq!(
        out[0],
        OracleValue::Struct {
            id: io_sid,
            fields: vec![OracleValue::U32(1), OracleValue::I32(11)],
        }
    );
    assert_eq!(
        out[1],
        OracleValue::Struct {
            id: io_sid,
            fields: vec![OracleValue::U32(0), OracleValue::I32(21)],
        }
    );

    // 8. Saturating i32/u32/i64/u64 ops.
    let sat_src = r#"
fn k_i32_sa(x: i32) -> i32 { x.saturating_add(10i32) }
fn k_i32_ss(x: i32) -> i32 { x.saturating_sub(10i32) }
fn k_i32_sm(x: i32) -> i32 { x.saturating_mul(10i32) }
fn k_u32_sa(x: u32) -> u32 { x.saturating_add(10u32) }
fn k_u32_ss(x: u32) -> u32 { x.saturating_sub(10u32) }
fn k_u32_sm(x: u32) -> u32 { x.saturating_mul(10u32) }
fn k_i64_sa(x: i64) -> i64 { x.saturating_add(10i64) }
fn k_u64_ss(x: u64) -> u64 { x.saturating_sub(10u64) }
"#;
    let check_i32 = |fn_name: &str, xs: &[i32], f: fn(i32) -> i32| {
        let (_, k) = compile_mir_fn_to_gpu(
            "sat",
            sat_src,
            fn_name,
            GpuTargetProfile::portable_emulated_64(),
            64,
        )
        .expect(fn_name);
        let _ = compile_gpu_module(&k.gpu_module, &BackendLimits::default(), &CompileOptions::default())
            .expect(fn_name);
        let out = run_unary_oracle(
            &k.gpu_module,
            &k.entry_name,
            xs.iter().map(|&v| OracleValue::I32(v)).collect(),
        );
        for (&x, got) in xs.iter().zip(out) {
            assert_eq!(got, OracleValue::I32(f(x)), "{fn_name}({x})");
        }
    };
    check_i32("k_i32_sa", &[i32::MAX, i32::MAX - 3, 5], |x| x.saturating_add(10));
    check_i32("k_i32_ss", &[i32::MIN, i32::MIN + 3, 5], |x| x.saturating_sub(10));
    check_i32("k_i32_sm", &[i32::MAX, i32::MIN, 5], |x| x.saturating_mul(10));
    let check_u32 = |fn_name: &str, xs: &[u32], f: fn(u32) -> u32| {
        let (_, k) = compile_mir_fn_to_gpu(
            "sat",
            sat_src,
            fn_name,
            GpuTargetProfile::portable_emulated_64(),
            64,
        )
        .expect(fn_name);
        let _ = compile_gpu_module(&k.gpu_module, &BackendLimits::default(), &CompileOptions::default())
            .expect(fn_name);
        let out = run_unary_oracle(
            &k.gpu_module,
            &k.entry_name,
            xs.iter().map(|&v| OracleValue::U32(v)).collect(),
        );
        for (&x, got) in xs.iter().zip(out) {
            assert_eq!(got, OracleValue::U32(f(x)), "{fn_name}({x})");
        }
    };
    check_u32("k_u32_sa", &[u32::MAX, 5], |x| x.saturating_add(10));
    check_u32("k_u32_ss", &[0, 5, 20], |x| x.saturating_sub(10));
    check_u32("k_u32_sm", &[u32::MAX / 2, 5], |x| x.saturating_mul(10));

    let (_, ki64) = compile_mir_fn_to_gpu(
        "sat",
        sat_src,
        "k_i64_sa",
        GpuTargetProfile::portable_emulated_64(),
        64,
    )
    .expect("k_i64_sa");
    let _ = compile_gpu_module(&ki64.gpu_module, &BackendLimits::default(), &CompileOptions::default())
        .expect("k_i64_sa");
    let out_i64 = run_unary_oracle(&ki64.gpu_module, &ki64.entry_name, vec![u64_to_vec2u(i64::MAX as u64)]);
    assert_eq!(vec2u_to_u64(&out_i64[0]), i64::MAX as u64);

    let (_, ku64) = compile_mir_fn_to_gpu(
        "sat",
        sat_src,
        "k_u64_ss",
        GpuTargetProfile::portable_emulated_64(),
        64,
    )
    .expect("k_u64_ss");
    let out_u64 = run_unary_oracle(&ku64.gpu_module, &ku64.entry_name, vec![u64_to_vec2u(3)]);
    assert_eq!(vec2u_to_u64(&out_u64[0]), 0);

    // 9. f64_sqrt across extreme normal & subnormal range.
    let sqrt_src = "fn k_sqrt(x: f64) -> f64 { x.sqrt() }";
    let sqrt_xs = [1e-100_f64, 1e100_f64, 5e-324_f64, 2.0_f64];
    let got_sqrt = run_oracle_f64_bits(sqrt_src, "k_sqrt", &sqrt_xs);
    for (&x, &gb) in sqrt_xs.iter().zip(&got_sqrt) {
        let got = f64::from_bits(gb);
        let exp = x.sqrt();
        assert!(
            got.is_finite() && (got - exp).abs() <= 1e-14 * exp.abs().max(f64::MIN_POSITIVE),
            "f64_sqrt({x}): got={got:e} exp={exp:e}"
        );
    }

    // 10. Subnormal mul/div, -x / +Inf signed zero, f64_to_i64 NaN/range saturation, f64_to_u32.
    let md_src = r#"
fn k_mul1(x: f64) -> f64 { x * 1.0 }
fn k_div1(x: f64) -> f64 { x / 1.0 }
fn k_div_inf(x: f64) -> f64 { x / (1.0 / 0.0) }
fn k_to_i64(x: f64) -> i64 { x.to_i64() }
fn k_to_u32(x: f64) -> u32 { x.to_u32() }
fn k_min_zero(x: f64) -> f64 { x.min(0.0) }
"#;
    assert_eq!(run_oracle_f64_bits(md_src, "k_mul1", &[5e-324])[0], 1u64);
    assert_eq!(run_oracle_f64_bits(md_src, "k_div1", &[5e-324])[0], 1u64);
    assert_eq!(run_oracle_f64_bits(md_src, "k_div_inf", &[-1.0])[0], (-0.0_f64).to_bits());
    assert_eq!(run_oracle_f64_bits(md_src, "k_min_zero", &[-0.0])[0], (-0.0_f64).to_bits());

    let (_, ki) = compile_mir_fn_to_gpu(
        "conv",
        md_src,
        "k_to_i64",
        GpuTargetProfile::portable_emulated_64(),
        64,
    )
    .expect("k_to_i64");
    let c_out = run_unary_oracle(
        &ki.gpu_module,
        &ki.entry_name,
        [f64::NAN, 1e30, -1e30]
            .iter()
            .map(|&v| u64_to_vec2u(v.to_bits()))
            .collect(),
    );
    assert_eq!(vec2u_to_u64(&c_out[0]), 0);
    assert_eq!(vec2u_to_u64(&c_out[1]), i64::MAX as u64);
    assert_eq!(vec2u_to_u64(&c_out[2]), i64::MIN as u64);

    let (_, ku) = compile_mir_fn_to_gpu(
        "conv",
        md_src,
        "k_to_u32",
        GpuTargetProfile::portable_emulated_64(),
        64,
    )
    .expect("k_to_u32");
    let ku_out = run_unary_oracle(
        &ku.gpu_module,
        &ku.entry_name,
        vec![u64_to_vec2u(3_000_000_000.0_f64.to_bits())],
    );
    assert_eq!(ku_out[0], OracleValue::U32(3_000_000_000));

    // 11. u64_to_f32 exact single rounding & f64_to_f32 subnormal preservation.
    let c2_src = r#"
fn k_u64_f32(x: u64) -> f32 { x.to_f32() }
fn k_f64_f32(x: f64) -> f32 { x.to_f32() }
"#;
    let (_, ku2f) = compile_mir_fn_to_gpu(
        "c2",
        c2_src,
        "k_u64_f32",
        GpuTargetProfile::portable_emulated_64(),
        64,
    )
    .expect("k_u64_f32");
    let _ = compile_gpu_module(&ku2f.gpu_module, &BackendLimits::default(), &CompileOptions::default())
        .expect("k_u64_f32");
    let o1 = run_unary_oracle(&ku2f.gpu_module, &ku2f.entry_name, vec![u64_to_vec2u(0x0100_0001_8000_0001_u64)]);
    match o1[0] {
        OracleValue::F32(f) => assert_eq!(f.to_bits(), 0x5b80_0001, "u64_to_f32 double rounding!"),
        ref other => panic!("expected F32, got {other:?}"),
    }

    let (_, kf2f) = compile_mir_fn_to_gpu(
        "c2",
        c2_src,
        "k_f64_f32",
        GpuTargetProfile::portable_emulated_64(),
        64,
    )
    .expect("k_f64_f32");
    let _ = compile_gpu_module(&kf2f.gpu_module, &BackendLimits::default(), &CompileOptions::default())
        .expect("k_f64_f32");
    let o2 = run_unary_oracle(&kf2f.gpu_module, &kf2f.entry_name, vec![u64_to_vec2u(1e-40_f64.to_bits())]);
    match o2[0] {
        OracleValue::F32(f) => assert_eq!(f.to_bits(), 0x0001_16c2, "f64_to_f32 flushed subnormal!"),
        ref other => panic!("expected F32, got {other:?}"),
    }
}
