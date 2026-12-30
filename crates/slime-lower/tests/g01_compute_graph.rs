//! G01 comprehensive verification for typed compute graph validation,
//! device selection, and deterministic scalar execution across all 7 operators.

use std::collections::BTreeMap;

use slime_lower::{compile_source, lower_to_mir};
use slime_mir::graph::{
    select_device, validate_compute_graph, BufferDecl, BufferHandle, BufferId, BufferLayoutKind,
    BufferLifetime, BufferShape, BufferValue, ComputeGraph, DeviceCapabilities, DeviceKind,
    EdgeAccess, FloatContract, GraphNode, GraphOp, NodeId, NumericPolicy, OrderingPolicy,
    OverflowPolicy, PurityContract, RoundingMode, ScanReduceOp, ScatterConflict, StepBoundary,
    StepId, TrapPolicy,
};
use slime_mir::{Span, TrapCode, Type};
use slime_vm::compute_graph::{execute_compute_graph, GraphBufferData, GraphExecError};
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

fn make_buf(g: &mut ComputeGraph, name: &str, ty: Type, shape: BufferShape, lt: BufferLifetime) -> BufferHandle {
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
fn scalar_executor_matches_reference_across_empty_odd_nonmultiple_duplicate_oversized() {
    let src = r#"
fn double_plus(x: i32, k: i32) -> i32 { x * 2 + k }
fn pair_sum(a: i32, b: i32) -> i32 { a + b }
fn is_even_pos(x: i32) -> bool { x > 0 && (x % 2) == 0 }
fn combine_max(a: i32, b: i32) -> i32 { if a > b { a } else { b } }
fn vs(p: vec2) -> vec4 { vec4(p.x, p.y, 0.0, 1.0) }
fn fs(v: vec4) -> vec4 { vec4(0.25, 0.5, 0.75, v.w) }
"#;
    let (hir, check) = compile_source(src).expect("check");
    let mir = lower_to_mir("ops", &hir, &check).expect("mir");
    let f_map = find_fn(&mir, "double_plus");
    let f_zip = find_fn(&mir, "pair_sum");
    let f_flt = find_fn(&mir, "is_even_pos");
    let f_max = find_fn(&mir, "combine_max");
    let f_vs = find_fn(&mir, "vs");
    let f_fs = find_fn(&mir, "fs");

    // Empty (0), single odd (1), small odd (3), boundary+odd (65), non-multiple (67),
    // duplicate-heavy, and oversized (257 > chunk 64).
    let inputs_cases: Vec<Vec<i32>> = vec![
        vec![],
        vec![7],
        vec![2, 2, 5],
        (0..65).map(|i| (i % 7) - 2).collect(),
        (0..67).map(|i| (i * 3) % 11).collect(),
        vec![4, 4, 4, 2, 2, -1, 6, 4],
        (0..257).map(|i| (i % 13) - 3).collect(),
    ];

    for xs in inputs_cases {
        let n = xs.len() as u64;
        let shape = BufferShape::Dense1D(n);
        let mut g = ComputeGraph::new("all_ops");
        g.max_chunk_elements = Some(64);
        let b_in = make_buf(&mut g, "in", Type::I32, shape.clone(), BufferLifetime::Input);
        let b_map = make_buf(&mut g, "mapped", Type::I32, shape.clone(), BufferLifetime::Output);
        let b_zip = make_buf(&mut g, "zipped", Type::I32, shape.clone(), BufferLifetime::Output);
        let b_flt = make_buf(
            &mut g,
            "filtered",
            Type::I32,
            BufferShape::Dynamic1D { max_len: Some(n) },
            BufferLifetime::Output,
        );
        let b_scan_inc = make_buf(&mut g, "scan_inc", Type::I32, shape.clone(), BufferLifetime::Output);
        let b_scan_exc = make_buf(&mut g, "scan_exc", Type::I32, shape.clone(), BufferLifetime::Output);
        let b_red = make_buf(&mut g, "reduced", Type::I32, BufferShape::Scalar, BufferLifetime::Output);
        let b_red_c = make_buf(&mut g, "reduced_max", Type::I32, BufferShape::Scalar, BufferLifetime::Output);
        let b_idx = make_buf(&mut g, "idx", Type::U32, shape.clone(), BufferLifetime::Input);
        let tlen = 8u64;
        let b_scat_sum = make_buf(&mut g, "scat_sum", Type::I32, BufferShape::Dense1D(tlen), BufferLifetime::Output);
        let b_scat_first = make_buf(&mut g, "scat_first", Type::I32, BufferShape::Dense1D(tlen), BufferLifetime::Output);
        let b_scat_last = make_buf(&mut g, "scat_last", Type::I32, BufferShape::Dense1D(tlen), BufferLifetime::Output);
        let b_verts = make_buf(&mut g, "verts", Type::Vec2, BufferShape::Dense1D(2), BufferLifetime::Input);
        let b_frame = make_buf(
            &mut g,
            "frame",
            Type::Vec4,
            BufferShape::RenderTarget { width: 4, height: 4 },
            BufferLifetime::Output,
        );

        g.mark_input(b_in);
        g.mark_input(b_idx);
        g.mark_input(b_verts);
        for out in [b_map, b_zip, b_flt, b_scan_inc, b_scan_exc, b_red, b_red_c, b_scat_sum, b_scat_first, b_scat_last, b_frame] {
            g.mark_output(out);
        }

        g.add_node(make_node(
            "map",
            0,
            GraphOp::Map {
                kernel: f_map,
                input: b_in,
                uniforms: vec![BufferValue::I32(1)],
            },
            vec![EdgeAccess::read(b_in, sp(1, 2))],
            vec![EdgeAccess::write(b_map, sp(2, 3))],
            shape.clone(),
            OrderingPolicy::Elementwise,
        ));
        g.add_node(make_node(
            "zip",
            0,
            GraphOp::Zip {
                kernel: f_zip,
                inputs: vec![b_in, b_map],
                uniforms: vec![],
            },
            vec![EdgeAccess::read(b_in, sp(3, 4)), EdgeAccess::read(b_map, sp(4, 5))],
            vec![EdgeAccess::write(b_zip, sp(5, 6))],
            shape.clone(),
            OrderingPolicy::Elementwise,
        ));
        g.add_node(make_node(
            "filter",
            0,
            GraphOp::Filter {
                predicate: f_flt,
                input: b_in,
                stable: true,
                uniforms: vec![],
            },
            vec![EdgeAccess::read(b_in, sp(6, 7))],
            vec![EdgeAccess::write(b_flt, sp(7, 8))],
            BufferShape::Dynamic1D { max_len: Some(n) },
            OrderingPolicy::Stable,
        ));
        g.add_node(make_node(
            "scan_inc",
            0,
            GraphOp::PrefixScan {
                input: b_in,
                op: ScanReduceOp::Add,
                exclusive: false,
                identity: BufferValue::I32(0),
            },
            vec![EdgeAccess::read(b_in, sp(8, 9))],
            vec![EdgeAccess::write(b_scan_inc, sp(9, 10))],
            shape.clone(),
            OrderingPolicy::Associative,
        ));
        g.add_node(make_node(
            "scan_exc",
            0,
            GraphOp::PrefixScan {
                input: b_in,
                op: ScanReduceOp::Add,
                exclusive: true,
                identity: BufferValue::I32(0),
            },
            vec![EdgeAccess::read(b_in, sp(10, 11))],
            vec![EdgeAccess::write(b_scan_exc, sp(11, 12))],
            shape.clone(),
            OrderingPolicy::Associative,
        ));
        g.add_node(make_node(
            "reduce_sum",
            0,
            GraphOp::Reduce {
                input: b_in,
                op: ScanReduceOp::Add,
                identity: BufferValue::I32(0),
            },
            vec![EdgeAccess::read(b_in, sp(12, 13))],
            vec![EdgeAccess::write(b_red, sp(13, 14))],
            BufferShape::Scalar,
            OrderingPolicy::Deterministic,
        ));
        g.add_node(make_node(
            "reduce_custom",
            0,
            GraphOp::Reduce {
                input: b_in,
                op: ScanReduceOp::Custom(f_max),
                identity: BufferValue::I32(i32::MIN),
            },
            vec![EdgeAccess::read(b_in, sp(14, 15))],
            vec![EdgeAccess::write(b_red_c, sp(15, 16))],
            BufferShape::Scalar,
            OrderingPolicy::Deterministic,
        ));
        for (label, conflict, dst) in [
            ("scat_sum", ScatterConflict::Sum, b_scat_sum),
            ("scat_first", ScatterConflict::KeepFirst, b_scat_first),
            ("scat_last", ScatterConflict::KeepLast, b_scat_last),
        ] {
            g.add_node(make_node(
                label,
                0,
                GraphOp::Scatter {
                    values: b_in,
                    indices: b_idx,
                    target_len: tlen,
                    conflict,
                    identity: Some(BufferValue::I32(0)),
                },
                vec![EdgeAccess::read(b_in, sp(16, 17)), EdgeAccess::read(b_idx, sp(17, 18))],
                vec![EdgeAccess::write(dst, sp(18, 19))],
                BufferShape::Dense1D(tlen),
                OrderingPolicy::ConflictResolved(conflict),
            ));
        }
        let mut render = make_node(
            "render",
            0,
            GraphOp::RenderConsumer {
                vertex: f_vs,
                fragment: f_fs,
                vertices: b_verts,
                uniforms: vec![],
                width: 4,
                height: 4,
            },
            vec![EdgeAccess::read(b_verts, sp(19, 20))],
            vec![EdgeAccess::write(b_frame, sp(20, 21))],
            BufferShape::RenderTarget { width: 4, height: 4 },
            OrderingPolicy::Deterministic,
        );
        render.purity = PurityContract::GpuDraw;
        g.add_node(render);

        let idxs: Vec<u32> = (0..xs.len()).map(|i| (i % 5) as u32).collect();
        let data = BTreeMap::from([
            (
                b_in,
                GraphBufferData {
                    shape: shape.clone(),
                    values: xs.iter().copied().map(Value::I32).collect(),
                },
            ),
            (
                b_idx,
                GraphBufferData {
                    shape: shape.clone(),
                    values: idxs.iter().copied().map(Value::U32).collect(),
                },
            ),
            (
                b_verts,
                GraphBufferData {
                    shape: BufferShape::Dense1D(2),
                    values: vec![Value::Vec2([0.0, 0.0]), Value::Vec2([1.0, -1.0])],
                },
            ),
        ]);

        let res = execute_compute_graph(&g, &mir, data, &[DeviceCapabilities::scalar()])
            .expect("execute graph");
        assert_eq!(res.device, DeviceKind::Scalar);
        if n > 64 {
            assert!(res.stats.chunks_dispatched > 1, "oversized input must chunk");
        }

        // Independent Rust reference checks.
        let exp_map: Vec<Value> = xs.iter().map(|&x| Value::I32(x * 2 + 1)).collect();
        let exp_zip: Vec<Value> = xs.iter().map(|&x| Value::I32(x + (x * 2 + 1))).collect();
        let exp_flt: Vec<Value> = xs.iter().copied().filter(|&x| x > 0 && x % 2 == 0).map(Value::I32).collect();
        let mut acc = 0i32;
        let mut exp_inc = Vec::new();
        let mut exp_exc = Vec::new();
        for &x in &xs {
            exp_exc.push(Value::I32(acc));
            acc += x;
            exp_inc.push(Value::I32(acc));
        }
        let exp_max = xs.iter().copied().fold(i32::MIN, i32::max);
        let mut exp_sum = vec![0i32; tlen as usize];
        let mut exp_first = vec![0i32; tlen as usize];
        let mut exp_last = vec![0i32; tlen as usize];
        let mut seen = vec![false; tlen as usize];
        for (&x, &ix) in xs.iter().zip(&idxs) {
            let k = ix as usize;
            exp_sum[k] += x;
            if !seen[k] {
                exp_first[k] = x;
                seen[k] = true;
            }
            exp_last[k] = x;
        }

        assert_eq!(res.buffers[&b_map].values, exp_map);
        assert_eq!(res.buffers[&b_zip].values, exp_zip);
        assert_eq!(res.buffers[&b_flt].values, exp_flt);
        assert_eq!(res.buffers[&b_scan_inc].values, exp_inc);
        assert_eq!(res.buffers[&b_scan_exc].values, exp_exc);
        assert_eq!(res.buffers[&b_red].values, vec![Value::I32(acc)]);
        assert_eq!(res.buffers[&b_red_c].values, vec![Value::I32(exp_max)]);
        assert_eq!(res.buffers[&b_scat_sum].values, exp_sum.into_iter().map(Value::I32).collect::<Vec<_>>());
        assert_eq!(res.buffers[&b_scat_first].values, exp_first.into_iter().map(Value::I32).collect::<Vec<_>>());
        assert_eq!(res.buffers[&b_scat_last].values, exp_last.into_iter().map(Value::I32).collect::<Vec<_>>());
        let frame = res.frames.values().next().expect("rendered frame");
        assert_eq!(frame.width, 4);
        assert_eq!(frame.height, 4);
        assert!(frame.pixels.contains(&[0.25, 0.5, 0.75, 1.0]));
    }
}

#[test]
fn rejects_cycles_races_aliasing_numeric_and_cross_package_effects_with_spans() {
    let src = r#"
fn pure_inc(x: i32) -> i32 { x + 1 }
fn hidden_pkg_io(x: i32) -> i32 uses { Fs } {
    println("leak")
    x
}
fn caller_cb(x: i32) -> i32 uses { Fs } {
    hidden_pkg_io(x)
}
fn bad_f64(x: f64) -> f64 { x * 2.0 }
"#;
    let (hir, check) = compile_source(src).expect("check");
    let mir = lower_to_mir("rej", &hir, &check).expect("mir");
    let f_pure = find_fn(&mir, "pure_inc");
    let f_caller = find_fn(&mir, "caller_cb");
    let f_hidden = find_fn(&mir, "hidden_pkg_io");
    let f_f64 = find_fn(&mir, "bad_f64");

    // 1. Cycle without step boundary -> E_GRAPH_CYCLE
    {
        let mut g = ComputeGraph::new("cycle");
        let a = make_buf(&mut g, "a", Type::I32, BufferShape::Dense1D(4), BufferLifetime::StepState);
        let b = BufferHandle::new(a.id, 1);
        g.add_node(make_node(
            "n0", 0, GraphOp::Map { kernel: f_pure, input: b, uniforms: vec![] },
            vec![EdgeAccess::read(b, sp(10, 15))],
            vec![EdgeAccess::write(a, sp(20, 25))],
            BufferShape::Dense1D(4), OrderingPolicy::Elementwise,
        ));
        g.add_node(make_node(
            "n1", 0, GraphOp::Map { kernel: f_pure, input: a, uniforms: vec![] },
            vec![EdgeAccess::read(a, sp(30, 35))],
            vec![EdgeAccess::write(b, sp(40, 45))],
            BufferShape::Dense1D(4), OrderingPolicy::Elementwise,
        ));
        let errs = validate_compute_graph(&g, &mir).expect_err("must reject cycle");
        assert!(errs.iter().any(|e| e.code == "E_GRAPH_CYCLE" && e.span.start > 0), "{errs:?}");
    }

    // Passing control: explicit step boundary breaks the cycle across step 0 -> step 1
    // using ping-pong buffers (`state` and `scratch`) so no dispatch aliases its own buffer!
    {
        let mut g = ComputeGraph::new("stepped");
        let state = make_buf(&mut g, "state", Type::I32, BufferShape::Dense1D(3), BufferLifetime::StepState);
        let scratch = make_buf(&mut g, "scratch", Type::I32, BufferShape::Dense1D(3), BufferLifetime::StepState);
        let state_v1 = BufferHandle::new(state.id, 1);
        let scratch_v1 = BufferHandle::new(scratch.id, 1);
        g.mark_input(state);
        g.mark_output(scratch_v1);
        g.add_node(make_node(
            "step0", 0, GraphOp::Map { kernel: f_pure, input: state, uniforms: vec![] },
            vec![EdgeAccess::read(state, sp(1, 2))],
            vec![EdgeAccess::write(scratch, sp(2, 3))],
            BufferShape::Dense1D(3), OrderingPolicy::Elementwise,
        ));
        g.step_boundaries.push(StepBoundary {
            from_step: StepId(0), to_step: StepId(1), carried: vec![(scratch, state_v1)], span: sp(3, 4),
        });
        g.add_node(make_node(
            "step1", 1, GraphOp::Map { kernel: f_pure, input: state_v1, uniforms: vec![] },
            vec![EdgeAccess::read(state_v1, sp(4, 5))],
            vec![EdgeAccess::write(scratch_v1, sp(5, 6))],
            BufferShape::Dense1D(3), OrderingPolicy::Elementwise,
        ));
        let res = execute_compute_graph(
            &g, &mir,
            BTreeMap::from([(state, GraphBufferData { shape: BufferShape::Dense1D(3), values: vec![Value::I32(1), Value::I32(2), Value::I32(3)] })]),
            &[DeviceCapabilities::scalar()],
        ).expect("stepped graph runs");
        assert_eq!(res.buffers[&scratch_v1].values, vec![Value::I32(3), Value::I32(4), Value::I32(5)]);
        assert_eq!(res.stats.step_boundaries_crossed, 1);
    }

    // 2. Unordered race within one step -> E_GRAPH_RACE
    {
        let mut g = ComputeGraph::new("race");
        let buf = make_buf(&mut g, "buf", Type::I32, BufferShape::Dense1D(4), BufferLifetime::Persistent);
        let v1 = BufferHandle::new(buf.id, 1);
        let v2 = BufferHandle::new(buf.id, 2);
        g.mark_input(buf);
        g.add_node(make_node(
            "w1", 0, GraphOp::Map { kernel: f_pure, input: buf, uniforms: vec![] },
            vec![EdgeAccess::read(buf, sp(1, 2))],
            vec![EdgeAccess::write(v1, sp(10, 20))],
            BufferShape::Dense1D(4), OrderingPolicy::Elementwise,
        ));
        g.add_node(make_node(
            "w2", 0, GraphOp::Map { kernel: f_pure, input: buf, uniforms: vec![] },
            vec![EdgeAccess::read(buf, sp(2, 3))],
            vec![EdgeAccess::write(v2, sp(30, 40))],
            BufferShape::Dense1D(4), OrderingPolicy::Elementwise,
        ));
        let errs = validate_compute_graph(&g, &mir).expect_err("must reject race");
        assert!(errs.iter().any(|e| e.code == "E_GRAPH_RACE" && e.span == sp(30, 40)), "{errs:?}");
    }

    // 3. Intra-node alias -> E_GRAPH_ALIAS; disjoint columns pass!
    {
        let mut g = ComputeGraph::new("alias");
        let buf = make_buf(&mut g, "buf", Type::I32, BufferShape::Dense1D(4), BufferLifetime::Persistent);
        let v1 = BufferHandle::new(buf.id, 1);
        g.mark_input(buf);
        g.add_node(make_node(
            "aliased", 0, GraphOp::Map { kernel: f_pure, input: buf, uniforms: vec![] },
            vec![EdgeAccess::read(buf, sp(5, 9))],
            vec![EdgeAccess::write(v1, sp(15, 19))],
            BufferShape::Dense1D(4), OrderingPolicy::Elementwise,
        ));
        let errs = validate_compute_graph(&g, &mir).expect_err("must reject alias");
        assert!(errs.iter().any(|e| e.code == "E_GRAPH_ALIAS" && e.span == sp(15, 19)), "{errs:?}");

        // Disjoint SoA column projections must pass.
        g.nodes[0].inputs[0] = EdgeAccess::read(buf, sp(5, 9)).with_column(0);
        g.nodes[0].outputs[0] = EdgeAccess::write(v1, sp(15, 19)).with_column(1);
        validate_compute_graph(&g, &mir).expect("disjoint columns are legal");
    }

    // 4. Unsupported numeric semantics on target -> E_GRAPH_NUMERIC naming missing feature
    {
        let mut g = ComputeGraph::new("numeric");
        let inp = make_buf(&mut g, "inp", Type::F64, BufferShape::Dense1D(4), BufferLifetime::Input);
        let out = make_buf(&mut g, "out", Type::F64, BufferShape::Dense1D(4), BufferLifetime::Output);
        g.mark_input(inp);
        let mut node = make_node(
            "strict_f64", 0, GraphOp::Map { kernel: f_f64, input: inp, uniforms: vec![] },
            vec![EdgeAccess::read(inp, sp(1, 2))],
            vec![EdgeAccess::write(out, sp(2, 3))],
            BufferShape::Dense1D(4), OrderingPolicy::Elementwise,
        );
        node.numeric = NumericPolicy {
            float_contract: FloatContract::Exact,
            rounding: RoundingMode::NearestEven,
            overflow: OverflowPolicy::CheckedTrap,
            allow_emulated_64: false,
            require_native_64: true,
        };
        g.add_node(node);
        let errs = select_device(&g, &mir, &[DeviceCapabilities::webgpu_baseline()])
            .expect_err("webgpu lacks native f64, exact rounding, checked overflow");
        assert!(errs.iter().any(|e| e.code == "E_GRAPH_NUMERIC" && e.missing_feature == Some("native_f64")), "{errs:?}");
        assert!(errs.iter().any(|e| e.code == "E_GRAPH_NUMERIC" && e.missing_feature == Some("exact_rounding")), "{errs:?}");
        assert!(errs.iter().any(|e| e.code == "E_GRAPH_NUMERIC" && e.missing_feature == Some("checked_overflow")), "{errs:?}");
    }

    // 5. Effect hidden in a callback from another package fails BEFORE device selection!
    {
        let mut g = ComputeGraph::new("cross_pkg_effect");
        let inp = make_buf(&mut g, "inp", Type::I32, BufferShape::Dense1D(4), BufferLifetime::Input);
        let out = make_buf(&mut g, "out", Type::I32, BufferShape::Dense1D(4), BufferLifetime::Output);
        g.mark_input(inp);
        g.fn_packages.insert(f_hidden, "other_pkg".into());
        g.add_node(make_node(
            "hidden", 0, GraphOp::Map { kernel: f_caller, input: inp, uniforms: vec![] },
            vec![EdgeAccess::read(inp, sp(1, 2))],
            vec![EdgeAccess::write(out, sp(2, 3))],
            BufferShape::Dense1D(4), OrderingPolicy::Elementwise,
        ));
        // Pass EMPTY candidate device list to prove effect rejection happens before device selection!
        let errs = select_device(&g, &mir, &[]).expect_err("must fail before device selection");
        assert!(
            errs.iter().any(|e| e.code == "E_GRAPH_EFFECT" && e.origin_package.as_deref() == Some("other_pkg")),
            "expected cross-pkg E_GRAPH_EFFECT, got {errs:?}"
        );
        assert!(errs.iter().all(|e| e.code != "E_GRAPH_DEVICE"), "{errs:?}");
    }

    // 6. Scatter ErrorOnDuplicate traps cleanly.
    {
        let mut g = ComputeGraph::new("scat_err");
        let vals = make_buf(&mut g, "v", Type::I32, BufferShape::Dense1D(3), BufferLifetime::Input);
        let idxs = make_buf(&mut g, "ix", Type::U32, BufferShape::Dense1D(3), BufferLifetime::Input);
        let out = make_buf(&mut g, "o", Type::I32, BufferShape::Dense1D(4), BufferLifetime::Output);
        g.mark_input(vals);
        g.mark_input(idxs);
        g.add_node(make_node(
            "dup_scat", 0,
            GraphOp::Scatter {
                values: vals, indices: idxs, target_len: 4,
                conflict: ScatterConflict::ErrorOnDuplicate, identity: Some(BufferValue::I32(0)),
            },
            vec![EdgeAccess::read(vals, sp(1, 2)), EdgeAccess::read(idxs, sp(2, 3))],
            vec![EdgeAccess::write(out, sp(3, 4))],
            BufferShape::Dense1D(4), OrderingPolicy::ConflictResolved(ScatterConflict::ErrorOnDuplicate),
        ));
        let err = execute_compute_graph(
            &g, &mir,
            BTreeMap::from([
                (vals, GraphBufferData { shape: BufferShape::Dense1D(3), values: vec![Value::I32(10), Value::I32(20), Value::I32(30)] }),
                (idxs, GraphBufferData { shape: BufferShape::Dense1D(3), values: vec![Value::U32(1), Value::U32(2), Value::U32(1)] }),
            ]),
            &[DeviceCapabilities::scalar()],
        ).expect_err("duplicate index must trap");
        assert!(matches!(err, GraphExecError::ScatterConflict { index: 1, .. }), "{err:?}");
    }

    // 7. Oversized buffer capacity rejected -> E_GRAPH_CAPACITY
    {
        let mut g = ComputeGraph::new("cap");
        let id = g.add_buffer(BufferDecl {
            id: BufferId(0),
            name: "tiny".into(),
            elem_ty: Type::I32,
            shape: BufferShape::Dense1D(16),
            layout: BufferLayoutKind::Std430,
            lifetime: BufferLifetime::Output,
            byte_capacity: Some(32),
            span: sp(1, 2),
        });
        let inp = make_buf(&mut g, "inp", Type::I32, BufferShape::Dense1D(16), BufferLifetime::Input);
        g.mark_input(inp);
        let out = BufferHandle::new(id, 0);
        g.add_node(make_node(
            "too_big", 0, GraphOp::Map { kernel: f_pure, input: inp, uniforms: vec![] },
            vec![EdgeAccess::read(inp, sp(1, 2))],
            vec![EdgeAccess::write(out, sp(2, 3))],
            BufferShape::Dense1D(16), OrderingPolicy::Elementwise,
        ));
        let errs = validate_compute_graph(&g, &mir).expect_err("must reject capacity overflow");
        assert!(errs.iter().any(|e| e.code == "E_GRAPH_CAPACITY"), "{errs:?}");
    }

    // 8. Transient buffer escaping final output rejected -> E_GRAPH_LIFETIME
    {
        let mut g = ComputeGraph::new("lifetime");
        let inp = make_buf(&mut g, "inp", Type::I32, BufferShape::Dense1D(2), BufferLifetime::Input);
        let tmp = make_buf(&mut g, "tmp", Type::I32, BufferShape::Dense1D(2), BufferLifetime::Transient);
        g.mark_input(inp);
        g.mark_output(tmp);
        g.add_node(make_node(
            "leak_tmp", 0, GraphOp::Map { kernel: f_pure, input: inp, uniforms: vec![] },
            vec![EdgeAccess::read(inp, sp(1, 2))],
            vec![EdgeAccess::write(tmp, sp(2, 3))],
            BufferShape::Dense1D(2), OrderingPolicy::Elementwise,
        ));
        let errs = validate_compute_graph(&g, &mir).expect_err("must reject escaped transient");
        assert!(errs.iter().any(|e| e.code == "E_GRAPH_LIFETIME"), "{errs:?}");
    }

    // Verify trap code enum stayed used for exactness assertions.
    let _ = TrapCode::OutOfBounds;
}
