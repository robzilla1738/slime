//! Horizon pricing, validation, persistence, drift, hysteresis, replay, and single-dispatch controls for G08.

use std::collections::BTreeMap;

use slime_mir::graph::placement::*;
use slime_mir::graph::{
    BufferDecl, BufferHandle, BufferId, BufferLayoutKind, BufferLifetime, BufferShape,
    BufferValue, ComputeGraph, DeviceCapabilities, EdgeAccess, FloatContract, GraphNode, GraphOp,
    NodeId, NumericPolicy, OrderingPolicy, OverflowPolicy, PurityContract, ScanReduceOp, StepId,
    TrapPolicy,
};
use slime_mir::{Module, Span, Type};
use slime_vm::compute_placement::{
    Calibration, CalibrationCache, CpuWorkerPool, DispatchError, Mode, Placement, PlacementError,
    Reason, Replay,
};

const KEY: Profile = Profile {
    compiler: 4,
    kernel: 7,
    machine: 11,
    elements: 100_003,
};
const CPU: Route = Route::Scalar;
const SIMD: Route = Route::Simd;
const CORES: Route = Route::AllCores;
const GPU: Route = Route::Gpu(0);

fn sp() -> Span {
    Span::synthetic()
}

fn routes() -> Vec<Candidate> {
    vec![
        Candidate {
            route: CPU,
            device: DeviceCapabilities::scalar(),
            estimate: Cost {
                compute_ns: 400,
                ..Cost::default()
            },
        },
        Candidate {
            route: GPU,
            device: DeviceCapabilities::metal_apple(),
            estimate: Cost {
                compile_ns: 10_000,
                upload_ns: 20_000,
                compute_ns: 80,
                download_ns: 10,
                sync_ns: 10,
                ..Cost::default()
            },
        },
    ]
}

fn checked_reduce_graph(
    elem_ty: Type,
    shape: BufferShape,
    numeric: NumericPolicy,
    input_capacity: Option<u64>,
    layout: BufferLayoutKind,
) -> ComputeGraph {
    let mut g = ComputeGraph::new("checked_reduce");
    let b_in = BufferHandle::new(
        g.add_buffer(BufferDecl {
            id: BufferId(0),
            name: "in".into(),
            elem_ty: elem_ty.clone(),
            shape: shape.clone(),
            layout: layout.clone(),
            lifetime: BufferLifetime::Input,
            byte_capacity: input_capacity,
            span: sp(),
        }),
        0,
    );
    let b_out = BufferHandle::new(
        g.add_buffer(BufferDecl {
            id: BufferId(1),
            name: "out".into(),
            elem_ty: elem_ty.clone(),
            shape: BufferShape::Scalar,
            layout: BufferLayoutKind::Packed,
            lifetime: BufferLifetime::Output,
            byte_capacity: None,
            span: sp(),
        }),
        0,
    );
    g.mark_input(b_in);
    g.mark_output(b_out);
    let identity = match elem_ty {
        Type::F64 => BufferValue::F64(0.0),
        Type::F32 => BufferValue::F32(0.0),
        _ => BufferValue::I32(0),
    };
    g.add_node(GraphNode {
        id: NodeId(0),
        name: "sum".into(),
        step: StepId(0),
        op: GraphOp::Reduce {
            input: b_in,
            op: ScanReduceOp::Add,
            identity,
        },
        inputs: vec![EdgeAccess::read(b_in, sp())],
        outputs: vec![EdgeAccess::write(b_out, sp())],
        after: vec![],
        shape: BufferShape::Scalar,
        layout,
        numeric,
        ordering: OrderingPolicy::Deterministic,
        traps: TrapPolicy::default(),
        purity: PurityContract::Pure,
        lifetime: BufferLifetime::Output,
        span: sp(),
    });
    g
}

#[test]
fn fixed_setup_and_retained_upload_change_the_break_even_horizon() {
    let mut placement = Placement::new(
        &ComputeGraph::new("prices"),
        &Module::new("model"),
        KEY,
        routes(),
    )
    .expect("legal CPU and GPU");
    for calls in [1, 8, 38] {
        let burst = Burst {
            calls,
            reuse_inputs: true,
        };
        let choice = placement.choose(burst, Mode::Auto).expect("scalar");
        assert_eq!(choice.route, CPU);
        assert_eq!(choice.total_ns, 400 * u128::from(calls));
    }
    let long = Burst {
        calls: 1_000,
        reuse_inputs: true,
    };
    let winner = placement.choose(long, Mode::Auto).expect("amortized Metal");
    assert_eq!(winner.route, GPU);
    assert_eq!(winner.total_ns, 130_000);
    assert_eq!(
        placement
            .choose(
                Burst {
                    reuse_inputs: false,
                    ..long
                },
                Mode::Auto
            )
            .expect("changing inputs")
            .route,
        CPU
    );
    let mut calls = 0;
    let failure = placement.run(long, Mode::Force(GPU), |route, _plan| {
        calls += 1;
        assert_eq!(route, GPU);
        Err::<((), Cost), _>("device lost")
    });
    assert!(matches!(
        failure,
        Err(DispatchError::Backend("device lost"))
    ));
    assert_eq!(calls, 1);
}

#[test]
fn checked_graph_rejects_numeric_shape_stride_capacity_and_illegal_forced_routes() {
    let mir = Module::new("m");

    // 1. Numeric rejection: native f64 + checked overflow legal on CPU, illegal on Metal.
    let g_f64 = checked_reduce_graph(
        Type::F64,
        BufferShape::Dynamic1D {
            max_len: Some(1_024),
        },
        NumericPolicy {
            float_contract: FloatContract::Exact,
            overflow: OverflowPolicy::CheckedTrap,
            require_native_64: true,
            allow_emulated_64: false,
            ..NumericPolicy::default()
        },
        None,
        BufferLayoutKind::Std430,
    );
    let p_f64 = Placement::new(
        &g_f64,
        &mir,
        Profile {
            elements: 512,
            ..KEY
        },
        vec![
            Candidate {
                route: CPU,
                device: DeviceCapabilities::scalar(),
                estimate: Cost {
                    compute_ns: 500,
                    ..Cost::default()
                },
            },
            Candidate {
                route: GPU,
                device: DeviceCapabilities::metal_apple(),
                estimate: Cost {
                    compute_ns: 10,
                    ..Cost::default()
                },
            },
        ],
    )
    .expect("construct placement with illegal GPU alternative");

    let burst = Burst {
        calls: 10,
        reuse_inputs: true,
    };
    let dec = p_f64.choose(burst, Mode::Auto).expect("CPU legal");
    assert_eq!(dec.route, CPU);
    let explained = dec.explain();
    assert!(explained.contains("rejected=gpu:0 status=illegal"));
    assert!(explained.contains("E_GRAPH_NUMERIC"));
    assert!(dec.to_json().contains("\"legal\":false"));

    // Forcing illegal GPU fails explicitly and never runs execute().
    let forced_err = p_f64.choose(burst, Mode::Force(GPU)).expect_err("GPU illegal");
    assert!(matches!(forced_err, PlacementError::Illegal(GPU, _)));

    // 2. Dynamic shape upper-bound rejection.
    let shape_err = Placement::new(
        &g_f64,
        &mir,
        Profile {
            elements: 2_048,
            ..KEY
        },
        routes(),
    );
    assert!(matches!(
        shape_err,
        Err(PlacementError::Graph(ref d)) if d.iter().any(|e| e.code == "E_GRAPH_SHAPE")
    ));

    // 3. Input buffer capacity too small for bound elements (caught even though output is scalar).
    let g_cap = checked_reduce_graph(
        Type::F32,
        BufferShape::Dynamic1D { max_len: None },
        NumericPolicy {
            overflow: OverflowPolicy::Wrapping,
            ..NumericPolicy::default()
        },
        Some(128),
        BufferLayoutKind::Std430,
    );
    let p_cap = Placement::new(
        &g_cap,
        &mir,
        Profile {
            elements: 64, // 64 * 4 = 256 > 128
            ..KEY
        },
        routes(),
    )
    .expect("placement captures per-route capacity failure");
    let no_route = p_cap.choose(burst, Mode::Auto).expect_err("no legal route");
    assert!(matches!(
        no_route,
        PlacementError::NoRoute(ref m)
            if m.values().all(|ds| ds.iter().any(|d| d.code == "E_GRAPH_CAPACITY"))
    ));

    // 4. Device buffer limit & zero dispatch limits & route family mismatch.
    let g_ok = checked_reduce_graph(
        Type::F32,
        BufferShape::Dense1D(128),
        NumericPolicy {
            overflow: OverflowPolicy::Wrapping,
            ..NumericPolicy::default()
        },
        Some(512),
        BufferLayoutKind::Std430,
    );
    let mut tiny_gpu = DeviceCapabilities::metal_apple();
    tiny_gpu.max_buffer_bytes = 256;
    let mut zero_cpu = DeviceCapabilities::scalar();
    zero_cpu.max_dispatch_elements = 0;
    let p_bad_devs = Placement::new(
        &g_ok,
        &mir,
        Profile {
            elements: 128,
            ..KEY
        },
        vec![
            Candidate {
                route: CPU,
                device: zero_cpu,
                estimate: Cost::default(),
            },
            Candidate {
                route: SIMD,
                device: DeviceCapabilities::metal_apple(),
                estimate: Cost::default(),
            },
            Candidate {
                route: GPU,
                device: tiny_gpu,
                estimate: Cost::default(),
            },
        ],
    )
    .expect("build");
    let nr = p_bad_devs.choose(burst, Mode::Auto).expect_err("all illegal");
    match nr {
        PlacementError::NoRoute(map) => {
            assert!(map[&CPU].iter().any(|d| d.code == "E_GRAPH_DEVICE"));
            assert!(map[&SIMD].iter().any(|d| d.code == "E_GRAPH_DEVICE"));
            assert!(map[&GPU].iter().any(|d| d.code == "E_GRAPH_CAPACITY"));
        }
        other => panic!("expected NoRoute, got {other:?}"),
    }

    // 5. KernelFeatures extracted from checked graph stay hardware-independent.
    let feats = KernelFeatures::from_graph(&g_ok, &mir);
    assert_eq!(feats.pattern, AccessPattern::ReductionOrScan);
    assert_eq!(feats.input_bytes_per_element, 4);
    assert_eq!(feats.output_bytes_per_element, 4);
    assert!(!feats.vectorizable);

    // 6. Vec3 Std430 byte-stride (size 12, align 16 -> stride 16) rejects 12 * N capacity on GPU
    //    while remaining legal on CPU Packed/Abi (stride 12).
    let g_vec3 = checked_reduce_graph(
        Type::Vec3,
        BufferShape::Dense1D(10),
        NumericPolicy {
            overflow: OverflowPolicy::Wrapping,
            ..NumericPolicy::default()
        },
        Some(120),
        BufferLayoutKind::Std430,
    );
    let p_vec3 = Placement::new(
        &g_vec3,
        &mir,
        Profile {
            elements: 10,
            ..KEY
        },
        routes(),
    )
    .expect("vec3 placement");
    let vdec = p_vec3.choose(burst, Mode::Auto).expect("cpu stride 12 fits 120B");
    assert_eq!(vdec.route, CPU);
    assert!(matches!(
        p_vec3.choose(burst, Mode::Force(GPU)),
        Err(PlacementError::Illegal(GPU, ref d)) if d.iter().any(|e| e.code == "E_GRAPH_CAPACITY")
    ));

    // 7. Tiled buffer zero dimensions rejected at graph validation.
    let g_bad_tile = checked_reduce_graph(
        Type::F32,
        BufferShape::Dense1D(16),
        NumericPolicy::default(),
        None,
        BufferLayoutKind::Tiled {
            tile_x: 0,
            tile_y: 8,
        },
    );
    let tile_err = Placement::new(
        &g_bad_tile,
        &mir,
        Profile {
            elements: 16,
            ..KEY
        },
        routes(),
    );
    assert!(matches!(
        tile_err,
        Err(PlacementError::Graph(ref d)) if d.iter().any(|e| e.code == "E_GRAPH_SHAPE")
    ));

    // 7. Saturated Cost::price never panics on u64::MAX estimates.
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
    let priced = max_cost.price(
        Burst {
            calls: u32::MAX,
            reuse_inputs: false,
        },
        Live::default(),
    );
    let max_u64 = u128::from(u64::MAX);
    let max_u32 = u128::from(u32::MAX);
    assert_eq!(priced.total_ns, (2 + 5 * max_u32) * max_u64);
    assert_eq!(priced.total_nj, Some(max_u32 * max_u64));
}

#[test]
fn replay_tokens_calibration_cache_noise_resistance_drift_and_hysteresis() {
    let mir = Module::new("m");
    let g = ComputeGraph::new("g");
    let mut p = Placement::new(
        &g,
        &mir,
        KEY,
        vec![
            Candidate {
                route: CPU,
                device: DeviceCapabilities::scalar(),
                estimate: Cost {
                    compute_ns: 1_000,
                    ..Cost::default()
                },
            },
            Candidate {
                route: SIMD,
                device: simd_device("simd"),
                estimate: Cost {
                    compute_ns: 980, // 2% faster than CPU
                    ..Cost::default()
                },
            },
            Candidate {
                route: CORES,
                device: all_cores_device("cores", 4),
                estimate: Cost {
                    setup_ns: 50_000,
                    compute_ns: 400,
                    ..Cost::default()
                },
            },
        ],
    )
    .expect("placement");

    let burst = Burst {
        calls: 10,
        reuse_inputs: true,
    };

    // Offline mode ignores live state and never updates history.
    p.update(
        CORES,
        Live {
            prepared: true,
            resident: true,
            contention_ns: 0,
        },
    )
    .expect("update");
    let off = p.choose(burst, Mode::Offline).expect("offline");
    assert_eq!(off.route, SIMD);
    assert_eq!(off.reason, Reason::Frozen);
    assert_eq!(p.history().count(), 0);

    // Replay token exact round-trip and strict rejection of stale/malformed tokens.
    let tok_str = off.replay.format_token();
    let parsed = Replay::parse_token(&tok_str).expect("parse token");
    assert_eq!(parsed, off.replay);
    assert!(matches!(
        p.choose(burst, Mode::Replay(parsed)),
        Ok(d) if d.route == SIMD && d.reason == Reason::Replay
    ));
    let mut stale = parsed;
    stale.profile.machine += 1;
    assert_eq!(
        p.choose(burst, Mode::Replay(stale)),
        Err(PlacementError::StaleProfile)
    );
    let mut stale_burst = parsed;
    stale_burst.burst.reuse_inputs = !stale_burst.burst.reuse_inputs;
    assert_eq!(
        p.choose(burst, Mode::Replay(stale_burst)),
        Err(PlacementError::StaleProfile)
    );
    assert!(matches!(
        Replay::parse_token("bad;schema=1"),
        Err(PlacementError::InvalidToken(_))
    ));
    assert!(matches!(
        Replay::parse_token(&format!("{tok_str};extra=1")),
        Err(PlacementError::InvalidToken(_))
    ));
    assert!(matches!(
        Replay::parse_token(&tok_str.replace("calls=10", "calls=10;calls=10")),
        Err(PlacementError::InvalidToken(_))
    ));

    // Empty burst rejected.
    assert_eq!(
        p.choose(
            Burst {
                calls: 0,
                reuse_inputs: true
            },
            Mode::Auto
        ),
        Err(PlacementError::EmptyBurst)
    );

    // Seed CPU history via Force(CPU) -> Auto picks CPU as previous incumbent.
    let mut p2 = Placement::new(
        &g,
        &mir,
        KEY,
        vec![
            Candidate {
                route: CPU,
                device: DeviceCapabilities::scalar(),
                estimate: Cost {
                    compute_ns: 1_000,
                    ..Cost::default()
                },
            },
            Candidate {
                route: SIMD,
                device: simd_device("simd"),
                estimate: Cost {
                    compute_ns: 1_020,
                    ..Cost::default()
                },
            },
        ],
    )
    .expect("p2");

    // Record CPU at 1_000 ns (1st Auto call sets previous = CPU).
    let (_, d1) = p2
        .run(burst, Mode::Auto, |r, _| {
            assert_eq!(r, CPU);
            Ok::<_, ()>(((), Cost { compute_ns: 1_000, ..Cost::default() }))
        })
        .expect("run 1");
    assert_eq!(d1.route, CPU);
    // Wait: wall-clock elapsed might add a few hundred ns to CPU in debug; restore clean deterministic
    // calibrations to verify hysteresis & drift mathematics exactly.
    p2.restore(Calibration {
        schema: 1,
        profile: KEY,
        route: CPU,
        cost: Cost {
            compute_ns: 1_000_000,
            ..Cost::default()
        },
        samples: 4,
        resets: 0,
    })
    .expect("restore cpu");
    p2.restore(Calibration {
        schema: 1,
        profile: KEY,
        route: SIMD,
        cost: Cost {
            compute_ns: 980_000, // 2% faster -> within 3% hysteresis
            ..Cost::default()
        },
        samples: 4,
        resets: 0,
    })
    .expect("restore simd");
    let dh = p2.choose(burst, Mode::Auto).expect("hysteresis");
    assert_eq!(dh.route, CPU);
    assert_eq!(dh.reason, Reason::Hysteresis);

    // A 5% faster SIMD breaks hysteresis and switches cleanly.
    p2.restore(Calibration {
        schema: 1,
        profile: KEY,
        route: SIMD,
        cost: Cost {
            compute_ns: 950_000,
            ..Cost::default()
        },
        samples: 4,
        resets: 0,
    })
    .expect("restore simd faster");
    let ds = p2.choose(burst, Mode::Auto).expect("switch");
    assert_eq!(ds.route, SIMD);
    assert_eq!(ds.reason, Reason::Cheapest);

    // Single transient 4x spike on CPU must NOT reset calibrated history (noise rejection).
    let _ = p2
        .run(burst, Mode::Force(CPU), |_, _| {
            Ok::<_, ()>((
                (),
                Cost {
                    compute_ns: 4_000_000,
                    ..Cost::default()
                },
            ))
        })
        .expect("spike");
    let cpu_cal_after_spike = p2.history().find(|c| c.route == CPU).expect("cpu cal");
    assert_eq!(cpu_cal_after_spike.resets, 0);
    assert_eq!(cpu_cal_after_spike.samples, 4);

    // Second consecutive 4x sample confirms sustained drift -> resets history (resets == 1).
    let _ = p2
        .run(burst, Mode::Force(CPU), |_, _| {
            Ok::<_, ()>((
                (),
                Cost {
                    compute_ns: 4_000_000,
                    ..Cost::default()
                },
            ))
        })
        .expect("sustained drift");
    let cpu_cal_after_drift = p2.history().find(|c| c.route == CPU).expect("cpu cal");
    assert_eq!(cpu_cal_after_drift.resets, 1);
    assert_eq!(cpu_cal_after_drift.samples, 1);
    assert!(cpu_cal_after_drift.cost.compute_ns >= 4_000_000);

    // Unknown keys in Calibration::parse_line must be rejected strictly.
    let sample_line = p2.history().next().expect("cal").format_line();
    assert!(matches!(
        Calibration::parse_line(&format!("{sample_line};extra=42")),
        Err(PlacementError::InvalidToken(_))
    ));
    // Non-canonical GPU route labels must be rejected.
    assert_eq!(Route::parse_label("gpu:0"), Some(Route::Gpu(0)));
    assert_eq!(Route::parse_label("gpu:12"), Some(Route::Gpu(12)));
    assert_eq!(Route::parse_label("gpu:+0"), None);
    assert_eq!(Route::parse_label("gpu:00"), None);
    assert_eq!(Route::parse_label("gpu:01"), None);
    assert_eq!(Route::parse_label("gpu:-1"), None);

    // Alternating spike (+4x then -5x) must NOT confirm directional drift.
    let _ = p2
        .run(burst, Mode::Force(CPU), |_, _| {
            Ok::<_, ()>((
                (),
                Cost {
                    compute_ns: 20_000_000,
                    ..Cost::default()
                },
            ))
        })
        .expect("upward spike");
    let _ = p2
        .run(burst, Mode::Force(CPU), |_, _| {
            Ok::<_, ()>((
                (),
                Cost {
                    compute_ns: 1_000_000,
                    ..Cost::default()
                },
            ))
        })
        .expect("opposite dip");
    let cpu_after_osc = p2.history().find(|c| c.route == CPU).expect("cpu cal");
    assert_eq!(cpu_after_osc.resets, 1);

    // CalibrationCache serialization, stale-key refusal, and selective invalidation.
    let mut cache = CalibrationCache::new();
    p2.save_into_cache(&mut cache);
    assert_eq!(cache.len(), 2);
    let text = cache.to_text();
    let reloaded = CalibrationCache::from_text(&text).expect("reload cache");
    assert_eq!(reloaded, cache);
    assert!(CalibrationCache::from_text("wrong-header\n").is_err());

    let mut wrong_profile = p2.history().next().expect("cal");
    wrong_profile.profile.compiler += 1;
    assert_eq!(p2.restore(wrong_profile), Err(PlacementError::StaleProfile));

    let mut p3 = Placement::new(
        &g,
        &mir,
        KEY,
        vec![
            Candidate {
                route: CPU,
                device: DeviceCapabilities::scalar(),
                estimate: Cost::default(),
            },
            Candidate {
                route: SIMD,
                device: simd_device("simd"),
                estimate: Cost::default(),
            },
        ],
    )
    .expect("p3");
    assert_eq!(p3.restore_from_cache(&reloaded), 2);
    assert_eq!(
        reloaded.nearest_size(
            Profile {
                elements: 100_000,
                ..KEY
            },
            SIMD
        )
        .map(|c| c.profile.elements),
        Some(KEY.elements)
    );
    let mut inv = reloaded;
    inv.invalidate_kernel(KEY.kernel);
    assert!(inv.is_empty());
}

#[test]
fn calibrated_energy_breaks_time_ties_and_rejects_mismatched_domains() {
    let mir = Module::new("m");
    let g = ComputeGraph::new("g");
    let mut p = Placement::new(
        &g,
        &mir,
        KEY,
        vec![
            Candidate {
                route: CPU,
                device: DeviceCapabilities::scalar(),
                estimate: Cost {
                    compute_ns: 1_000,
                    energy_nj: Some(9_000),
                    ..Cost::default()
                },
            },
            Candidate {
                route: SIMD,
                device: simd_device("simd"),
                estimate: Cost {
                    compute_ns: 1_000,
                    energy_nj: Some(3_000),
                    ..Cost::default()
                },
            },
        ],
    )
    .expect("p");
    let burst = Burst {
        calls: 4,
        reuse_inputs: true,
    };

    // Invalid meter metadata rejected.
    assert_eq!(
        p.set_energy_meta(
            CPU,
            EnergyMeta {
                calibration_id: " ".into(),
                domain: "pkg".into(),
                resolution_nj: 10,
            }
        ),
        Err(PlacementError::InvalidEnergyMeta)
    );

    // Matching domain/calibration picks lower-energy SIMD.
    let meta = EnergyMeta {
        calibration_id: "cal-v1".into(),
        domain: "apple-soc".into(),
        resolution_nj: 500,
    };
    p.set_energy_meta(CPU, meta.clone()).expect("meta cpu");
    p.set_energy_meta(SIMD, meta.clone()).expect("meta simd");
    assert_eq!(p.choose(burst, Mode::Auto).expect("energy pick").route, SIMD);

    // Mismatched domains refuse raw joule comparison -> deterministic route order picks CPU.
    p.set_energy_meta(
        SIMD,
        EnergyMeta {
            domain: "gpu-rail".into(),
            ..meta
        },
    )
    .expect("mismatch meta");
    assert_eq!(p.choose(burst, Mode::Auto).expect("fallback order").route, CPU);

    // Mode::Offline must read initial energy_nj, never mutated history energy_nj.
    let mut p_off = Placement::new(
        &g,
        &mir,
        KEY,
        vec![
            Candidate {
                route: CPU,
                device: DeviceCapabilities::scalar(),
                estimate: Cost {
                    compute_ns: 1_000,
                    energy_nj: Some(900),
                    ..Cost::default()
                },
            },
            Candidate {
                route: SIMD,
                device: simd_device("simd"),
                estimate: Cost {
                    compute_ns: 1_000,
                    energy_nj: Some(100),
                    ..Cost::default()
                },
            },
        ],
    )
    .expect("p_off");
    assert_eq!(p_off.choose(burst, Mode::Offline).expect("offline simd").route, SIMD);
    let _ = p_off
        .run(burst, Mode::Force(SIMD), |_, _| {
            Ok::<_, ()>((
                (),
                Cost {
                    compute_ns: 1_000,
                    energy_nj: None,
                    ..Cost::default()
                },
            ))
        })
        .expect("force simd without energy");
    assert_eq!(
        p_off.choose(burst, Mode::Offline).expect("offline still reads initial").route,
        SIMD
    );
}

#[test]
fn cpu_worker_pool_executes_all_slices_deterministically() {
    let pool = CpuWorkerPool::new(4);
    assert_eq!(pool.thread_count(), 4);
    let mut out = vec![0u32; 1_003];
    let (compute_ns, _sync_ns) = pool.parallel_for_chunks(&mut out, &|base, slice| {
        for (i, slot) in slice.iter_mut().enumerate() {
            let idx = (base + i) as u32;
            *slot = idx.wrapping_mul(3).wrapping_add(7);
        }
    });
    assert!(compute_ns > 0);
    let expected: Vec<u32> = (0..1_003u32)
        .map(|i| i.wrapping_mul(3).wrapping_add(7))
        .collect();
    assert_eq!(out, expected);

    let hits = std::sync::Arc::new(std::sync::Mutex::new(vec![0u32; 16]));
    let hits_c = std::sync::Arc::clone(&hits);
    let _ = pool.execute_all(move |tid, total| {
        let mut g = hits_c.lock().expect("lock");
        for i in (tid..16).step_by(total) {
            g[i] = (tid + 1) as u32;
        }
    });
    let got = hits.lock().expect("lock").clone();
    assert!(got.iter().all(|&v| v > 0));
    let _ = BTreeMap::<Route, u64>::new();
}

#[cfg(target_os = "macos")]
#[test]
fn resident_metal_backend_keeps_inputs_resident_invalidates_versions_and_never_falls_back() {
    use std::path::Path;
    use std::process::Command;

    let rt = Path::new(env!("CARGO_TARGET_TMPDIR")).join("g08-rt-gpu/slime_gpu_metal");
    if !rt.exists() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(Path::parent)
            .expect("workspace root");
        let st = Command::new("bash")
            .arg(root.join("runtime/slime-rt-gpu/build.sh"))
            .arg(rt.parent().expect("dir"))
            .status()
            .expect("build metal runtime");
        assert!(st.success(), "runtime build failed");
    }

    let mut gpu =
        slime_vm::compute_placement::ResidentGpuBackend::spawn(&rt, 64 * 1024 * 1024)
            .expect("spawn physical Metal backend");
    let msl = br#"
#include <metal_stdlib>
using namespace metal;
kernel void vec_axpy(
    device const float* x [[buffer(0)]],
    device const float* y [[buffer(1)]],
    device float* out [[buffer(2)]],
    uint gid [[thread_position_in_grid]]
) {
    if (gid < 1024u) {
        out[gid] = x[gid] * 2.0f + y[gid];
    }
}
"#;
    let x1: Vec<u8> = (0..1024u32).flat_map(|i| (i as f32).to_le_bytes()).collect();
    let y1: Vec<u8> = (0..1024u32)
        .flat_map(|i| ((i as f32) + 3.0).to_le_bytes())
        .collect();
    let x2: Vec<u8> = (0..1024u32)
        .flat_map(|i| ((i as f32) * 0.5).to_le_bytes())
        .collect();

    // First call: cold compile + cold upload.
    let live0 = gpu.live_state("vec_axpy", &[(0, 1, 4096), (1, 1, 4096)], 0);
    assert!(!live0.prepared && !live0.resident);
    let (out1, c1, ts1) = gpu
        .dispatch_resident(
            "vec_axpy",
            [64, 1, 1],
            msl,
            &[(0, 1, &x1), (1, 1, &y1)],
            0,
            4096,
            [16, 1, 1],
            Some(4096),
        )
        .expect("cold Metal dispatch");
    assert!(c1.compile_ns > 0);
    assert_eq!(gpu.last_upload_bytes(), 8192);
    assert_eq!(gpu.total_uploads(), 2);
    assert!(ts1.unwrap_or(0) > 0, "expected real Metal GPU timestamp");
    for i in 0..1024usize {
        let got = f32::from_le_bytes(out1[i * 4..i * 4 + 4].try_into().expect("4 bytes"));
        let exp = (i as f32) * 2.0 + (i as f32 + 3.0);
        assert_eq!(got.to_bits(), exp.to_bits(), "lane {i}");
    }

    // Second call with identical input versions: zero compile, zero upload, <=64 B readback.
    let live1 = gpu.live_state("vec_axpy", &[(0, 1, 4096), (1, 1, 4096)], 0);
    assert!(live1.prepared && live1.resident);
    let (prefix, c2, _) = gpu
        .dispatch_resident(
            "vec_axpy",
            [64, 1, 1],
            msl,
            &[(0, 1, &x1), (1, 1, &y1)],
            0,
            4096,
            [16, 1, 1],
            Some(16),
        )
        .expect("resident Metal dispatch");
    assert_eq!(c2.compile_ns, 0);
    assert_eq!(c2.upload_ns, 0);
    assert_eq!(gpu.last_upload_bytes(), 0);
    assert_eq!(gpu.last_readback_bytes(), 16);
    assert_eq!(gpu.total_uploads(), 2);
    assert_eq!(prefix.len(), 16);

    // Bump only input 0 version -> re-uploads ONLY slot 0 (4096 B), keeps slot 1 resident.
    let live2 = gpu.live_state("vec_axpy", &[(0, 2, 4096), (1, 1, 4096)], 0);
    assert!(live2.prepared && !live2.resident);
    let (out2, _, _) = gpu
        .dispatch_resident(
            "vec_axpy",
            [64, 1, 1],
            msl,
            &[(0, 2, &x2), (1, 1, &y1)],
            0,
            4096,
            [16, 1, 1],
            Some(4096),
        )
        .expect("version-bumped dispatch");
    assert_eq!(gpu.last_upload_bytes(), 4096);
    assert_eq!(gpu.total_uploads(), 3);
    for i in 0..1024usize {
        let got = f32::from_le_bytes(out2[i * 4..i * 4 + 4].try_into().expect("4 bytes"));
        let exp = (i as f32 * 0.5) * 2.0 + (i as f32 + 3.0);
        assert_eq!(got.to_bits(), exp.to_bits(), "v2 lane {i}");
    }

    // Changed shader source under the same entry_name must recompile instead of reusing stale PSO.
    let (_, recompile_ns) = gpu
        .ensure_pipeline("vec_axpy", [32, 1, 1], msl)
        .expect("recompile on workgroup change");
    assert!(recompile_ns > 0);

    // Invalid MSL fails explicitly with zero CPU fallback.
    let err = gpu
        .dispatch_resident(
            "bad_kernel",
            [64, 1, 1],
            b"not valid msl {{{",
            &[],
            1,
            16,
            [1, 1, 1],
            None,
        )
        .expect_err("invalid MSL must fail");
    assert_eq!(err.kind, slime_gpu::GpuErrorKind::ShaderInvalid);

    // Explicit recovery clears pipelines and residency state.
    let _ = gpu.recover().expect("recover");
    let live_after = gpu.live_state("vec_axpy", &[(0, 2, 4096), (1, 1, 4096)], 0);
    assert!(!live_after.prepared && !live_after.resident);
}
