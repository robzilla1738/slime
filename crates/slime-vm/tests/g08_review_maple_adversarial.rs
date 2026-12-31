//! Blind adversarial review tests for G08 placement, replay, drift, and cache invariants.
#![allow(clippy::expect_used)]

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use slime_mir::graph::placement::{
    all_cores_device, bind_size, simd_device, AccessPattern, Burst, Candidate, Cost, EnergyMeta,
    KernelFeatures, Live, Profile, RooflineModel, Route,
};
use slime_mir::graph::{
    BufferDecl, BufferHandle, BufferId, BufferLayoutKind, BufferLifetime, BufferShape,
    ComputeGraph, DeviceCapabilities, DeviceKind, EdgeAccess, FloatContract, GraphNode, GraphOp,
    NodeId, NumericPolicy, OrderingPolicy, OverflowPolicy, PurityContract, RoundingMode, StepId,
    TrapPolicy,
};
use slime_mir::types::{FuncId, Type};
use slime_mir::{Function, Module, Operand, Place, Span, Terminator};
use slime_vm::compute_placement::{
    Calibration, CalibrationCache, CpuWorkerPool, DispatchError, Mode, Placement, PlacementError,
    Reason, Replay,
};

fn make_pure_unary_module(ty: Type) -> (Module, FuncId) {
    let mut module = Module::new("adv_mod");
    let span = Span::synthetic();
    let mut func = Function::new("k_pure", ty.clone(), span);
    let x = func.add_param("x", ty, false, span);
    let bb = func.add_block();
    func.block_mut(bb).set_term(Terminator::Return {
        value: Operand::Copy(Place::local(x)),
        span,
    });
    let id = module.add_function(func);
    (module, id)
}

fn make_map_graph(
    elem_ty: Type,
    shape: BufferShape,
    layout: BufferLayoutKind,
    in_cap: Option<u64>,
    out_cap: Option<u64>,
    numeric: NumericPolicy,
) -> (Module, ComputeGraph) {
    let (module, fid) = make_pure_unary_module(elem_ty.clone());
    let span = Span::synthetic();
    let mut graph = ComputeGraph::new("adv_map");
    let in_id = graph.add_buffer(BufferDecl {
        id: BufferId(0),
        name: "input".into(),
        elem_ty: elem_ty.clone(),
        shape: shape.clone(),
        layout: layout.clone(),
        lifetime: BufferLifetime::Input,
        byte_capacity: in_cap,
        span,
    });
    let out_id = graph.add_buffer(BufferDecl {
        id: BufferId(0),
        name: "output".into(),
        elem_ty,
        shape: shape.clone(),
        layout: layout.clone(),
        lifetime: BufferLifetime::Output,
        byte_capacity: out_cap,
        span,
    });
    let in_h = BufferHandle::new(in_id, 0);
    let out_h = BufferHandle::new(out_id, 1);
    graph.mark_input(in_h);
    graph.mark_output(out_h);
    graph.add_node(GraphNode {
        id: NodeId(0),
        name: "map_node".into(),
        step: StepId(0),
        op: GraphOp::Map {
            kernel: fid,
            input: in_h,
            uniforms: Vec::new(),
        },
        inputs: vec![EdgeAccess::read(in_h, span)],
        outputs: vec![EdgeAccess::write(out_h, span)],
        after: Vec::new(),
        shape,
        layout,
        numeric,
        ordering: OrderingPolicy::Elementwise,
        traps: TrapPolicy::default(),
        purity: PurityContract::Pure,
        lifetime: BufferLifetime::Output,
        span,
    });
    (module, graph)
}

fn exact_f32_numeric() -> NumericPolicy {
    NumericPolicy {
        float_contract: FloatContract::Exact,
        rounding: RoundingMode::NearestEven,
        overflow: OverflowPolicy::Wrapping,
        allow_emulated_64: true,
        require_native_64: false,
    }
}

fn strict_f64_numeric() -> NumericPolicy {
    NumericPolicy {
        float_contract: FloatContract::StrictIeee,
        rounding: RoundingMode::NearestEven,
        overflow: OverflowPolicy::CheckedTrap,
        allow_emulated_64: false,
        require_native_64: true,
    }
}

fn cost_with(compute_ns: u64) -> Cost {
    Cost {
        compute_ns,
        ..Cost::default()
    }
}

fn profile(elements: u64) -> Profile {
    Profile {
        compiler: 101,
        kernel: 202,
        machine: 303,
        elements,
    }
}

fn metal_f32_device() -> DeviceCapabilities {
    DeviceCapabilities {
        kind: DeviceKind::Metal,
        name: "test-metal".into(),
        native_f64: false,
        native_i64: true,
        exact_rounding: true,
        checked_overflow: false,
        supports_render: true,
        max_buffer_bytes: 1024 * 1024,
        max_dispatch_elements: 1024 * 1024,
        max_workgroup_size_x: 256,
    }
}

#[test]
fn forced_illegal_and_mismatched_routes_never_fallback_to_cpu() {
    let (mir, graph) = make_map_graph(
        Type::F64,
        BufferShape::Dense1D(64),
        BufferLayoutKind::Packed,
        Some(64 * 8),
        Some(64 * 8),
        strict_f64_numeric(),
    );
    let prof = profile(64);
    let candidates = vec![
        Candidate {
            route: Route::Scalar,
            device: DeviceCapabilities::scalar(),
            estimate: cost_with(10_000),
        },
        Candidate {
            route: Route::Gpu(0),
            device: metal_f32_device(),
            estimate: cost_with(10), // deceptively cheapest
        },
    ];
    let mut placement = Placement::new(&graph, &mir, prof, candidates).expect("valid placement");
    let burst = Burst {
        calls: 8,
        reuse_inputs: true,
    };

    let ran = AtomicUsize::new(0);
    let err = placement
        .run(burst, Mode::Force(Route::Gpu(0)), |_, _| -> Result<(u32, Cost), &'static str> {
            ran.fetch_add(1, Ordering::SeqCst);
            Ok((1, cost_with(10)))
        })
        .expect_err("forced illegal GPU route must fail");
    assert!(matches!(err, DispatchError::Placement(PlacementError::Illegal(Route::Gpu(0), _))));
    assert_eq!(ran.load(Ordering::SeqCst), 0, "callback must not run on illegal route");

    // Unknown route fails explicitly without fallback.
    assert!(matches!(
        placement.choose(burst, Mode::Force(Route::Gpu(9))),
        Err(PlacementError::Unknown(Route::Gpu(9)))
    ));

    // Auto picks legal Scalar and reports rejected GPU in explain() and to_json().
    let decision = placement.choose(burst, Mode::Auto).expect("auto selects scalar");
    assert_eq!(decision.route, Route::Scalar);
    let explain = decision.explain();
    assert!(explain.contains("selected=scalar"));
    assert!(explain.contains("rejected=gpu:0 status=illegal"));
    let json = decision.to_json();
    assert!(json.contains("\"route\":\"gpu:0\",\"selected\":false,\"legal\":false"));

    // Route-family mismatch (GPU route with CPU device) and zero limits must fail.
    let (mir32, g32) = make_map_graph(
        Type::F32,
        BufferShape::Dense1D(16),
        BufferLayoutKind::Std430,
        Some(64),
        Some(64),
        exact_f32_numeric(),
    );
    let mut zero_dispatch = metal_f32_device();
    zero_dispatch.max_dispatch_elements = 0;
    let mut zero_wg = metal_f32_device();
    zero_wg.max_workgroup_size_x = 0;
    let mut zero_buf = metal_f32_device();
    zero_buf.max_buffer_bytes = 0;
    let bad_candidates = vec![
        Candidate {
            route: Route::Gpu(0),
            device: simd_device("wrong-family"),
            estimate: cost_with(1),
        },
        Candidate {
            route: Route::Gpu(1),
            device: zero_dispatch,
            estimate: cost_with(1),
        },
        Candidate {
            route: Route::Gpu(2),
            device: zero_wg,
            estimate: cost_with(1),
        },
        Candidate {
            route: Route::Gpu(3),
            device: zero_buf,
            estimate: cost_with(1),
        },
        Candidate {
            route: Route::Scalar,
            device: metal_f32_device(),
            estimate: cost_with(1),
        },
    ];
    let bad_placement = Placement::new(&g32, &mir32, profile(16), bad_candidates).expect("constructed");
    match bad_placement.choose(burst, Mode::Auto) {
        Err(PlacementError::NoRoute(map)) => assert_eq!(map.len(), 5),
        other => panic!("expected NoRoute with 5 rejected candidates, got {other:?}"),
    }
}

#[test]
fn vec3_std430_stride16_and_overflow_capacities_rejected() {
    let n = 16u64;
    // Undersized external input: 12 * 16 = 192 B (wrong packed stride for Std430 Vec3).
    let (mir_in, g_in) = make_map_graph(
        Type::Vec3,
        BufferShape::Dense1D(n),
        BufferLayoutKind::Std430,
        Some(12 * n),
        Some(16 * n),
        exact_f32_numeric(),
    );
    let cands = vec![
        Candidate {
            route: Route::Scalar,
            device: DeviceCapabilities::scalar(),
            estimate: cost_with(500),
        },
        Candidate {
            route: Route::Gpu(0),
            device: metal_f32_device(),
            estimate: cost_with(5),
        },
    ];
    let p_in = Placement::new(&g_in, &mir_in, profile(n), cands.clone()).expect("placement");
    let gpu_err = p_in
        .choose(Burst { calls: 1, reuse_inputs: true }, Mode::Force(Route::Gpu(0)))
        .expect_err("GPU must reject 12*N input capacity under Std430 Vec3 stride 16");
    match gpu_err {
        PlacementError::Illegal(Route::Gpu(0), diags) => {
            assert!(diags.iter().any(|d| d.code == "E_GRAPH_CAPACITY"), "got {diags:?}");
        }
        other => panic!("expected E_GRAPH_CAPACITY on GPU input, got {other:?}"),
    }
    // Scalar uses ABI layout (Vec3 stride 12), so 192 B is legal on CPU.
    let cpu_ok = p_in
        .choose(Burst { calls: 1, reuse_inputs: true }, Mode::Auto)
        .expect("CPU ABI stride 12 accepts 192 B");
    assert_eq!(cpu_ok.route, Route::Scalar);
    assert!(cpu_ok.explain().contains("E_GRAPH_CAPACITY"));

    // Undersized output under Std140 Vec3.
    let (mir_out, g_out) = make_map_graph(
        Type::Vec3,
        BufferShape::Dense1D(n),
        BufferLayoutKind::Std140,
        Some(16 * n),
        Some(12 * n),
        exact_f32_numeric(),
    );
    let p_out = Placement::new(&g_out, &mir_out, profile(n), cands.clone()).expect("placement");
    assert!(matches!(
        p_out.choose(Burst { calls: 1, reuse_inputs: true }, Mode::Force(Route::Gpu(0))),
        Err(PlacementError::Illegal(Route::Gpu(0), ref diags))
            if diags.iter().any(|d| d.code == "E_GRAPH_CAPACITY")
    ));

    // Exact 16 * N capacity passes on GPU.
    let (mir_ok, g_ok) = make_map_graph(
        Type::Vec3,
        BufferShape::Dense1D(n),
        BufferLayoutKind::Std430,
        Some(16 * n),
        Some(16 * n),
        exact_f32_numeric(),
    );
    let p_ok = Placement::new(&g_ok, &mir_ok, profile(n), cands).expect("placement");
    assert_eq!(
        p_ok.choose(Burst { calls: 1, reuse_inputs: true }, Mode::Force(Route::Gpu(0)))
            .expect("16*N fits Std430 Vec3")
            .route,
        Route::Gpu(0)
    );

    // Overflowing count * stride must be rejected with E_GRAPH_CAPACITY (never wrap or panic).
    let huge = u64::MAX / 4; // huge * 16 overflows u64
    let mut big_dev = metal_f32_device();
    big_dev.max_buffer_bytes = u64::MAX;
    big_dev.max_dispatch_elements = u64::MAX;
    let cand_big = Candidate {
        route: Route::Gpu(0),
        device: big_dev,
        estimate: cost_with(1),
    };
    let (mir_ov, g_ov) = make_map_graph(
        Type::Vec3,
        BufferShape::Dense1D(huge),
        BufferLayoutKind::Std430,
        Some(u64::MAX),
        Some(u64::MAX),
        exact_f32_numeric(),
    );
    let err = cand_big.plan(&g_ov, &mir_ov).expect_err("overflow must be rejected");
    assert!(err.iter().any(|d| d.code == "E_GRAPH_CAPACITY"), "got {err:?}");

    // Dynamic bound exceeded is rejected cleanly by bind_size.
    let (_mir_dyn, g_dyn) = make_map_graph(
        Type::F32,
        BufferShape::Dynamic1D { max_len: Some(32) },
        BufferLayoutKind::Std430,
        Some(1024),
        Some(1024),
        exact_f32_numeric(),
    );
    let dyn_err = bind_size(&g_dyn, 33).expect_err("elements > max_len must fail");
    assert_eq!(dyn_err.code, "E_GRAPH_SHAPE");
}

#[test]
fn tampered_replay_tokens_and_non_canonical_routes_rejected() {
    let valid = Replay {
        schema: 1,
        profile: profile(1024),
        burst: Burst {
            calls: 8,
            reuse_inputs: true,
        },
        route: Route::Gpu(0),
    };
    let tok = valid.format_token();
    assert_eq!(Replay::parse_token(&tok).expect("round-trip"), valid);

    let bad_tokens = [
        "",
        "slime-placement-v2;schema=1;compiler=101;kernel=202;machine=303;elements=1024;calls=8;reuse=1;route=gpu:0",
        "slime-placement-v1;schema=1;compiler=101;kernel=202;machine=303;elements=1024;calls=8;reuse=1",
        "slime-placement-v1;schema=1;schema=1;compiler=101;kernel=202;machine=303;elements=1024;calls=8;reuse=1;route=gpu:0",
        "slime-placement-v1;schema=1;compiler=101;kernel=202;machine=303;elements=1024;calls=8;reuse=1;route=gpu:0;extra=1",
        "slime-placement-v1;schema=1;compiler=101;kernel=202;machine=303;elements=1024;calls=8;reuse=1;route=gpu:0;",
        "slime-placement-v1;schema=1;compiler=101;kernel=202;machine=303;elements=1024;calls=8;reuse=2;route=gpu:0",
        "slime-placement-v1;schema=1;compiler=101;kernel=202;machine=303;elements=1024;calls=8;reuse=1;route=gpu:-1",
        "slime-placement-v1;schema=1;compiler=101;kernel=202;machine=303;elements=1024;calls=8;reuse=1;route=tpu:0",
        "slime-placement-v1;schema=1;compiler=101;kernel=202;machine=303;elements=1024;calls=8;reuse=1;route=gpu:999999999999999",
    ];
    for bad in bad_tokens {
        assert!(
            Replay::parse_token(bad).is_err(),
            "tampered token must be rejected: {bad}"
        );
    }

    // Check canonical route labels strictly reject non-canonical numeric formatting.
    assert_eq!(Route::parse_label("gpu:+0"), None, "gpu:+0 is not canonical");
    assert_eq!(Route::parse_label("gpu:00"), None, "gpu:00 is not canonical");

    // Stale replay token (wrong schema/profile/burst) rejected by choose().
    let (mir, graph) = make_map_graph(
        Type::F32,
        BufferShape::Dense1D(1024),
        BufferLayoutKind::Std430,
        Some(4096),
        Some(4096),
        exact_f32_numeric(),
    );
    let placement = Placement::new(
        &graph,
        &mir,
        profile(1024),
        vec![Candidate {
            route: Route::Scalar,
            device: DeviceCapabilities::scalar(),
            estimate: cost_with(100),
        }],
    )
    .expect("placement");
    let burst = Burst { calls: 8, reuse_inputs: true };
    let base = Replay {
        schema: 1,
        profile: profile(1024),
        burst,
        route: Route::Scalar,
    };
    let mut wrong_schema = base;
    wrong_schema.schema = 2;
    let mut wrong_compiler = base;
    wrong_compiler.profile.compiler += 1;
    let mut wrong_kernel = base;
    wrong_kernel.profile.kernel += 1;
    let mut wrong_machine = base;
    wrong_machine.profile.machine += 1;
    let mut wrong_elements = base;
    wrong_elements.profile.elements = 2048;
    let mut wrong_calls = base;
    wrong_calls.burst.calls = 1;
    let mut wrong_reuse = base;
    wrong_reuse.burst.reuse_inputs = false;
    for stale in [
        wrong_schema,
        wrong_compiler,
        wrong_kernel,
        wrong_machine,
        wrong_elements,
        wrong_calls,
        wrong_reuse,
    ] {
        assert_eq!(
            placement.choose(burst, Mode::Replay(stale)),
            Err(PlacementError::StaleProfile),
            "expected StaleProfile for {stale:?}"
        );
    }
}

#[test]
fn once_only_dispatch_on_backend_error_and_offline_isolation() {
    let (mir, graph) = make_map_graph(
        Type::F32,
        BufferShape::Dense1D(64),
        BufferLayoutKind::Std430,
        Some(256),
        Some(256),
        exact_f32_numeric(),
    );
    let prof = profile(64);
    let energy_meta = EnergyMeta {
        calibration_id: "cal-1".into(),
        domain: "package".into(),
        resolution_nj: 1,
    };
    let make_placement = || {
        let mut p = Placement::new(
            &graph,
            &mir,
            prof,
            vec![
                Candidate {
                    route: Route::Scalar,
                    device: DeviceCapabilities::scalar(),
                    estimate: Cost {
                        compute_ns: 1000,
                        energy_nj: Some(900),
                        ..Cost::default()
                    },
                },
                Candidate {
                    route: Route::Simd,
                    device: simd_device("simd"),
                    estimate: Cost {
                        compute_ns: 1000,
                        energy_nj: Some(100),
                        ..Cost::default()
                    },
                },
            ],
        )
        .expect("placement");
        p.set_energy_meta(Route::Scalar, energy_meta.clone())
            .expect("set scalar meta");
        p.set_energy_meta(Route::Simd, energy_meta.clone())
            .expect("set simd meta");
        p
    };

    let mut p = make_placement();
    let burst = Burst { calls: 1, reuse_inputs: true };
    let modes = [
        Mode::Auto,
        Mode::Force(Route::Scalar),
        Mode::Offline,
        Mode::Replay(Replay {
            schema: 1,
            profile: prof,
            burst,
            route: Route::Simd,
        }),
    ];
    for mode in modes {
        let calls = AtomicUsize::new(0);
        let res = p.run(burst, mode, |_, _| -> Result<((), Cost), &'static str> {
            calls.fetch_add(1, Ordering::SeqCst);
            Err("device fault")
        });
        assert!(matches!(res, Err(DispatchError::Backend("device fault"))));
        assert_eq!(calls.load(Ordering::SeqCst), 1, "must dispatch once for {mode:?}");
        assert_eq!(p.history().count(), 0, "error must not pollute history");
    }

    // Fresh Offline chooses Simd on exact time tie because initial energy is 100 < 900.
    let offline_before = p.choose(burst, Mode::Offline).expect("offline before");
    assert_eq!(offline_before.route, Route::Simd);
    assert_eq!(offline_before.reason, Reason::Frozen);

    // Run Auto once recording energy_nj: None on Simd (history diverges from initial).
    p.run(burst, Mode::Force(Route::Simd), |_, _| -> Result<((), Cost), &'static str> {
        Ok(((), Cost { compute_ns: 1000, energy_nj: None, ..Cost::default() }))
    })
    .expect("force simd ok");

    // Offline must still rely purely on frozen initial costs and ignore mutated history.
    let offline_after = p.choose(burst, Mode::Offline).expect("offline after");
    assert_eq!(
        offline_after.route, offline_before.route,
        "Mode::Offline leaked mutated history energy into tie-breaking"
    );
}

#[test]
fn calibration_cache_invalidation_and_strict_parsing() {
    let p1 = Profile {
        compiler: 1,
        kernel: 10,
        machine: 100,
        elements: 1024,
    };
    let p2_other_machine = Profile { machine: 101, ..p1 };
    let p3_other_compiler = Profile { compiler: 2, ..p1 };
    let p4_other_kernel = Profile { kernel: 11, ..p1 };

    let mk_cal = |profile: Profile, route: Route, compute_ns: u64| Calibration {
        schema: 1,
        profile,
        route,
        cost: cost_with(compute_ns),
        samples: 3,
        resets: 0,
    };

    let mut cache = CalibrationCache::new();
    cache.insert(mk_cal(p1, Route::Simd, 100)).expect("insert p1");
    cache
        .insert(mk_cal(p2_other_machine, Route::Simd, 200))
        .expect("insert p2");
    cache
        .insert(mk_cal(p3_other_compiler, Route::Simd, 300))
        .expect("insert p3");
    cache
        .insert(mk_cal(p4_other_kernel, Route::Simd, 400))
        .expect("insert p4");

    // Unknown field must be rejected rather than silently ignored.
    let line_with_extra = format!("{};extra=42", mk_cal(p1, Route::Simd, 100).format_line());
    assert!(
        Calibration::parse_line(&line_with_extra).is_err(),
        "unknown calibration key should be rejected: {line_with_extra}"
    );

    // Zero samples or bad schema rejected.
    let mut bad = mk_cal(p1, Route::Simd, 100);
    bad.samples = 0;
    assert_eq!(cache.insert(bad), Err(PlacementError::StaleProfile));
    bad.samples = 1;
    bad.schema = 99;
    assert_eq!(cache.insert(bad), Err(PlacementError::StaleProfile));

    let text = cache.to_text();
    let round = CalibrationCache::from_text(&text).expect("round-trip");
    assert_eq!(round, cache);
    assert!(CalibrationCache::from_text("wrong-header\n").is_err());

    // Nearest size never crosses compiler/kernel/machine boundaries.
    let probe = Profile { elements: 1000, ..p1 };
    assert_eq!(
        cache
            .nearest_size(probe, Route::Simd)
            .expect("nearest")
            .profile,
        p1
    );

    cache.invalidate_machine(100);
    assert!(cache.get(p1, Route::Simd).is_none());
    assert!(cache.get(p2_other_machine, Route::Simd).is_some());
    assert!(cache.nearest_size(probe, Route::Simd).is_none());

    cache.invalidate_compiler(2);
    assert!(cache.get(p3_other_compiler, Route::Simd).is_none());
    cache.invalidate_kernel(11);
    assert!(cache.get(p4_other_kernel, Route::Simd).is_none());
    assert_eq!(cache.len(), 1);
}

#[test]
fn drift_two_sample_filter_vs_single_spike_and_saturation() {
    let (mir, graph) = make_map_graph(
        Type::F32,
        BufferShape::Dense1D(64),
        BufferLayoutKind::Std430,
        Some(256),
        Some(256),
        exact_f32_numeric(),
    );
    let prof = profile(64);
    let mut p = Placement::new(
        &graph,
        &mir,
        prof,
        vec![
            Candidate {
                route: Route::Scalar,
                device: DeviceCapabilities::scalar(),
                estimate: cost_with(1_000_000),
            },
            Candidate {
                route: Route::Simd,
                device: simd_device("simd"),
                estimate: cost_with(1_000_000),
            },
        ],
    )
    .expect("placement");
    let burst = Burst { calls: 1, reuse_inputs: true };

    // Use Force(Scalar) and report explicit compute_ns >= elapsed so extra=0.
    let record_ns = |pl: &mut Placement, ns: u64| {
        pl.run(burst, Mode::Force(Route::Scalar), |_, _| -> Result<((), Cost), ()> {
            Ok(((), cost_with(ns)))
        })
        .expect("record sample");
    };
    let hist = |pl: &Placement| {
        pl.history()
            .find(|h| h.route == Route::Scalar)
            .expect("scalar history")
    };

    record_ns(&mut p, 10_000_000);
    assert_eq!(hist(&p).samples, 1);
    assert_eq!(hist(&p).resets, 0);
    let baseline = hist(&p).cost.compute_ns;

    // Single upward spike (>2x) must NOT reset or move history.
    record_ns(&mut p, 50_000_000);
    assert_eq!(hist(&p).resets, 0);
    assert_eq!(hist(&p).samples, 1);
    assert_eq!(hist(&p).cost.compute_ns, baseline);

    // Return to baseline clears drift streak.
    record_ns(&mut p, 10_000_000);
    assert_eq!(hist(&p).resets, 0);
    assert_eq!(hist(&p).samples, 2);

    // Another single spike still does not reset.
    record_ns(&mut p, 50_000_000);
    assert_eq!(hist(&p).resets, 0);

    // Sustained 2nd consecutive shift confirms drift and resets.
    record_ns(&mut p, 50_000_000);
    assert_eq!(hist(&p).resets, 1);
    assert_eq!(hist(&p).samples, 1);
    assert!(hist(&p).cost.compute_ns >= 50_000_000);

    // Opposite-direction single outliers (spike high, then dip low) should be checked.
    let prev_resets = hist(&p).resets;
    record_ns(&mut p, 200_000_000); // >2x up
    record_ns(&mut p, 10_000_000); // >2x down
    assert_eq!(
        hist(&p).resets,
        prev_resets,
        "opposite-direction spikes (up then down) must not count as a sustained drift reset"
    );

    // Saturating Cost::price must never overflow or panic.
    let max_cost = Cost {
        setup_ns: u64::MAX,
        compile_ns: u64::MAX,
        pack_ns: u64::MAX,
        upload_ns: u64::MAX,
        compute_ns: u64::MAX,
        download_ns: u64::MAX,
        sync_ns: u64::MAX,
        energy_nj: Some(u64::MAX),
    };
    let price = max_cost.price(Burst { calls: u32::MAX, reuse_inputs: false }, Live::default());
    let max_u64 = u128::from(u64::MAX);
    let max_u32 = u128::from(u32::MAX);
    assert_eq!(price.total_ns, (2 + 5 * max_u32) * max_u64);
    assert_eq!(price.total_nj, Some(max_u32 * max_u64));

    // RooflineModel handles empty samples safely and separates sync from compute.
    let empty_model = RooflineModel::fit(&[]);
    assert!(empty_model.predict_ns(1024, KernelFeatures::default()) >= 1);
    let feat = KernelFeatures {
        ops_per_element: 1,
        loads_per_element: 1,
        pattern: AccessPattern::Elementwise,
        ..KernelFeatures::default()
    };
    let decomp = RooflineModel::fit_decomposed(&[(16, feat, 10, 500), (1024, feat, 1000, 500)]);
    let expected = (500.0_f64 + 1000.0 + (4096.0 - 1024.0) * (990.0 / 1008.0)).round() as u64;
    assert_eq!(decomp.predict_ns(4096, feat), expected);

    // CpuWorkerPool partitions work disjointly across persistent workers and handles empty slices.
    let pool = CpuWorkerPool::new(4);
    let hits = Arc::new(std::sync::Mutex::new(vec![0usize; 4]));
    let hits_c = Arc::clone(&hits);
    let _ = pool.execute_all(move |id, total| {
        assert_eq!(total, 4);
        hits_c.lock().expect("lock hits")[id] += 1;
    });
    assert_eq!(*hits.lock().expect("lock hits"), vec![1, 1, 1, 1]);
    let mut empty: [u32; 0] = [];
    pool.parallel_for_chunks(&mut empty, &|base, slice| {
        assert_eq!(base, 0);
        assert!(slice.is_empty());
    });
    let _ = all_cores_device("cores", 4);
}
