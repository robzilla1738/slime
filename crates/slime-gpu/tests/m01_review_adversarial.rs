//! Blind independent adversarial tests for M01 ("The same answer on every GPU").
//!
//! Written before inspecting M01's own test files (`m01_exact_and_tolerance.rs`,
//! `m01_proof_first.rs`, `m01_transcendental_parity.rs`).

use slime_gpu::exact::{
    build_startup_probes, device_fingerprint, fma_f32_bits, sqrt_f32_bits, validate_precision_flow,
    ChipExactnessProfile, ChipProofCertificate, ExactnessOp, FloatPrecision, OpStartupResult,
    OpStrategy, PrecisionAnnotations, ProofScope,
};
use slime_gpu::{
    compile_gpu_module, BackendLimits, CompileOptions, GpuAddressSpace, GpuAtomicOp, GpuBackendKind,
    GpuBinaryOp, GpuBuiltin, GpuDeviceClass, GpuDeviceInfo, GpuDeviceLimits, GpuExpr,
    GpuFeatureFlags, GpuFuncId, GpuFunction, GpuGlobalVar, GpuIoBinding, GpuLiteral, GpuMathFn,
    GpuModule, GpuParam, GpuPlace, GpuReturn, GpuScalar, GpuStage, GpuStmt, GpuType, GpuVecSize,
};

fn sample_device(backend: GpuBackendKind, vendor: &str, arch: &str, driver: &str) -> GpuDeviceInfo {
    GpuDeviceInfo {
        backend,
        device_class: GpuDeviceClass::IntegratedGpu,
        vendor: vendor.into(),
        vendor_id: 0x106b,
        device_id: 0x0001,
        architecture: arch.into(),
        driver_version: driver.into(),
        device_name: "Test GPU".into(),
        features: GpuFeatureFlags::NONE,
        limits: GpuDeviceLimits::default(),
    }
}

fn gid_param() -> GpuParam {
    GpuParam {
        mutable: false,
        name: "gid".into(),
        ty: GpuType::vec3u(),
        binding: Some(GpuIoBinding::Builtin(GpuBuiltin::GlobalInvocationId)),
    }
}

fn make_storage_f32(m: &mut GpuModule, name: &str, binding: u32, rw: bool) -> slime_gpu::GpuGlobalId {
    m.add_global(GpuGlobalVar {
        name: name.into(),
        group: 0,
        binding,
        space: if rw {
            GpuAddressSpace::StorageReadWrite
        } else {
            GpuAddressSpace::StorageRead
        },
        ty: GpuType::runtime_array(GpuType::f32()),
        source_table: None,
        source_column: None,
    })
}

fn make_storage_vec(
    m: &mut GpuModule,
    name: &str,
    binding: u32,
    size: GpuVecSize,
    rw: bool,
) -> slime_gpu::GpuGlobalId {
    m.add_global(GpuGlobalVar {
        name: name.into(),
        group: 0,
        binding,
        space: if rw {
            GpuAddressSpace::StorageReadWrite
        } else {
            GpuAddressSpace::StorageRead
        },
        ty: GpuType::runtime_array(GpuType::Vector {
            size,
            scalar: GpuScalar::F32,
        }),
        source_table: None,
        source_column: None,
    })
}

#[test]
fn review_mixed_vector_scalar_exact_binary_op_must_compile() {
    let mut m = GpuModule::new("mixed_vec_scalar_mul");
    let v_in = make_storage_vec(&mut m, "v_in", 0, GpuVecSize::Quad, false);
    let s_in = make_storage_f32(&mut m, "s_in", 1, false);
    let out = make_storage_vec(&mut m, "out", 2, GpuVecSize::Quad, true);
    let i = GpuExpr::Swizzle {
        base: Box::new(GpuExpr::Param(0)),
        components: vec![0],
    };
    let lhs = GpuExpr::Index {
        base: Box::new(GpuExpr::Global(v_in)),
        index: Box::new(i.clone()),
    };
    let rhs = GpuExpr::Index {
        base: Box::new(GpuExpr::Global(s_in)),
        index: Box::new(i.clone()),
    };
    m.add_function(GpuFunction {
        name: "main".into(),
        params: vec![gid_param()],
        ret: GpuReturn {
            ty: GpuType::Unit,
            binding: None,
        },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([64, 1, 1]),
        body: vec![GpuStmt::Assign {
            target: GpuPlace::global(out).index(i),
            value: GpuExpr::Binary {
                op: GpuBinaryOp::Mul,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
            },
        }],
    });
    let res = compile_gpu_module(&m, &BackendLimits::default(), &CompileOptions::default());
    assert!(
        res.is_ok(),
        "vec4<f32> * f32 must compile cleanly in exact mode, got: {:?}",
        res.err()
    );
}

#[test]
fn review_loop_three_variable_precision_chain_must_fail() {
    // 3-step shift register inside a loop:
    //   loop { exact_out = c; c = b; b = a; a = inexact_in; }
    // A 2-pass fixpoint misses the taint reaching `c` on iteration 3!
    let mut m = GpuModule::new("loop_3var_taint");
    let g_in = make_storage_f32(&mut m, "inexact_in", 0, false);
    let g_out = make_storage_f32(&mut m, "exact_out", 1, true);
    m.precision.global_precision.insert(g_in, FloatPrecision::WithinUlps(4));
    m.precision.global_precision.insert(g_out, FloatPrecision::Exact);
    let idx = GpuExpr::Literal(GpuLiteral::U32(0));
    let fid = m.add_function(GpuFunction {
        name: "main".into(),
        params: vec![gid_param()],
        ret: GpuReturn {
            ty: GpuType::Unit,
            binding: None,
        },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([1, 1, 1]),
        body: vec![
            GpuStmt::Let { id: 1, name: "a".into(), ty: GpuType::f32(), init: GpuExpr::Literal(GpuLiteral::F32(0.0)), mutable: true },
            GpuStmt::Let { id: 2, name: "b".into(), ty: GpuType::f32(), init: GpuExpr::Literal(GpuLiteral::F32(0.0)), mutable: true },
            GpuStmt::Let { id: 3, name: "c".into(), ty: GpuType::f32(), init: GpuExpr::Literal(GpuLiteral::F32(0.0)), mutable: true },
            GpuStmt::Loop {
                body: vec![
                    GpuStmt::Assign {
                        target: GpuPlace::global(g_out).index(idx.clone()),
                        value: GpuExpr::Local(3),
                    },
                    GpuStmt::Assign {
                        target: GpuPlace::local(3),
                        value: GpuExpr::Local(2),
                    },
                    GpuStmt::Assign {
                        target: GpuPlace::local(2),
                        value: GpuExpr::Local(1),
                    },
                    GpuStmt::Assign {
                        target: GpuPlace::local(1),
                        value: GpuExpr::Index {
                            base: Box::new(GpuExpr::Global(g_in)),
                            index: Box::new(idx),
                        },
                    },
                    GpuStmt::Break,
                ],
                continuing: vec![],
            },
        ],
    });
    let _ = fid;
    let res = validate_precision_flow(&m, &m.precision);
    assert!(
        res.is_err(),
        "3-variable loop-carried @within(4) taint into Exact global must be rejected with E_GPU_PRECISION_LOSS"
    );
}

#[test]
fn review_atomic_write_of_inexact_value_into_exact_global_must_fail() {
    let mut m = GpuModule::new("atomic_taint_escape");
    let g_in = make_storage_f32(&mut m, "inexact_in", 0, false);
    let g_out = m.add_global(GpuGlobalVar {
        name: "exact_atomic_out".into(),
        group: 0,
        binding: 1,
        space: GpuAddressSpace::StorageReadWrite,
        ty: GpuType::runtime_array(GpuType::Atomic(GpuScalar::F32)),
        source_table: None,
        source_column: None,
    });
    m.precision.global_precision.insert(g_in, FloatPrecision::WithinUlps(4));
    m.precision.global_precision.insert(g_out, FloatPrecision::Exact);
    let idx = GpuExpr::Swizzle {
        base: Box::new(GpuExpr::Param(0)),
        components: vec![0],
    };
    m.add_function(GpuFunction {
        name: "main".into(),
        params: vec![gid_param()],
        ret: GpuReturn {
            ty: GpuType::Unit,
            binding: None,
        },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([1, 1, 1]),
        body: vec![GpuStmt::Atomic {
            target: GpuPlace::global(g_out).index(idx.clone()),
            op: GpuAtomicOp::Store,
            value: GpuExpr::Index {
                base: Box::new(GpuExpr::Global(g_in)),
                index: Box::new(idx),
            },
            compare: None,
            result_local: None,
        }],
    });
    let res = validate_precision_flow(&m, &m.precision);
    assert!(
        res.is_err(),
        "atomic store of @within(4) value into Exact storage global must be rejected"
    );
}

#[test]
fn review_subgroup_shuffle_laundering_must_fail() {
    let mut m = GpuModule::new("subgroup_launder");
    let fid = m.add_function(GpuFunction {
        name: "launder".into(),
        params: vec![GpuParam {
            mutable: false,
            name: "approx".into(),
            ty: GpuType::f32(),
            binding: None,
        }],
        ret: GpuReturn {
            ty: GpuType::f32(),
            binding: None,
        },
        stage: None,
        workgroup_size: None,
        body: vec![
            GpuStmt::Let {
                id: 1,
                name: "clean".into(),
                ty: GpuType::f32(),
                init: GpuExpr::Literal(GpuLiteral::F32(0.0)),
                mutable: true,
            },
            GpuStmt::SubgroupShuffle {
                mode: slime_gpu::GpuShuffleMode::BroadcastFirst,
                value: GpuExpr::Param(0),
                lane_or_mask: None,
                result_local: 1,
            },
            GpuStmt::Return(Some(GpuExpr::Local(1))),
        ],
    });
    m.precision.param_precision.insert((fid, 0), FloatPrecision::WithinUlps(4));
    m.precision.return_precision.insert(fid, FloatPrecision::Exact);
    let res = validate_precision_flow(&m, &m.precision);
    assert!(
        res.is_err(),
        "SubgroupShuffle must propagate @within(4) taint to result_local and reject Exact return"
    );
}

#[test]
fn review_matrix_unit_mul_add_into_exact_global_must_fail() {
    let mut m = GpuModule::new("matrix_unit_escape");
    let g_a = make_storage_f32(&mut m, "a", 0, false);
    let g_b = make_storage_f32(&mut m, "b", 1, false);
    let g_c = make_storage_f32(&mut m, "c", 2, false);
    let g_dst = make_storage_f32(&mut m, "dst", 3, true);
    m.precision.global_precision.insert(g_a, FloatPrecision::WithinUlps(8));
    m.precision.global_precision.insert(g_dst, FloatPrecision::Exact);
    m.add_function(GpuFunction {
        name: "main".into(),
        params: vec![gid_param()],
        ret: GpuReturn {
            ty: GpuType::Unit,
            binding: None,
        },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([1, 1, 1]),
        body: vec![GpuStmt::MatrixUnitMulAdd {
            dst: GpuPlace::global(g_dst),
            a: GpuPlace::global(g_a),
            b: GpuPlace::global(g_b),
            c: GpuPlace::global(g_c),
            m: 8,
            n: 8,
            k: 8,
        }],
    });
    let res = validate_precision_flow(&m, &m.precision);
    assert!(
        res.is_err(),
        "MatrixUnitMulAdd reading @within(8) buffer into Exact destination must be rejected"
    );
}

#[test]
fn review_certificate_must_reject_fast_math_mode_and_trivial_probe() {
    let dev = sample_device(GpuBackendKind::Metal, "apple", "apple9", "metal4");
    let cert_fast = ChipProofCertificate {
        backend: GpuBackendKind::Metal,
        vendor: "apple".into(),
        vendor_id: 0x106b,
        device_id: 0x0001,
        architecture: "apple9".into(),
        driver_version: "metal4".into(),
        op: ExactnessOp::Div,
        math_mode: "fast".into(),
        scope: ProofScope::FullIeeeBinary32,
        tested_inputs: 1,
        diff_count: 0,
        max_ulp: 0,
        evidence_ref: "trivial".into(),
        cert_sha256: String::new(),
    }
    .seal();
    let sr = OpStartupResult {
        op: ExactnessOp::Div,
        tested_inputs: 1,
        diff_count: 0,
        normal_diff_count: 0,
        subnormal_diff_count: 0,
        max_ulp: 0,
    };
    let profile = ChipExactnessProfile::from_startup_and_proofs(
        &dev,
        "fast",
        FloatPrecision::Exact,
        &[sr],
        &[cert_fast],
    );
    assert_eq!(
        profile.strategy_for(ExactnessOp::Div),
        &OpStrategy::PortableExact,
        "from_startup_and_proofs doc says safe math mode only; must reject math_mode=\"fast\" and tested_inputs=1"
    );
}

#[test]
fn review_compile_options_within_ulps_must_not_override_explicit_exact_return() {
    let mut m = GpuModule::new("explicit_exact_fn");
    let g_in = make_storage_f32(&mut m, "x", 0, false);
    let g_out = make_storage_f32(&mut m, "out", 1, true);
    let idx = GpuExpr::Swizzle {
        base: Box::new(GpuExpr::Param(0)),
        components: vec![0],
    };
    let fid = m.add_function(GpuFunction {
        name: "main".into(),
        params: vec![gid_param()],
        ret: GpuReturn {
            ty: GpuType::Unit,
            binding: None,
        },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([1, 1, 1]),
        body: vec![GpuStmt::Assign {
            target: GpuPlace::global(g_out).index(idx.clone()),
            value: GpuExpr::Math {
                func: GpuMathFn::Sin,
                args: vec![GpuExpr::Index {
                    base: Box::new(GpuExpr::Global(g_in)),
                    index: Box::new(idx),
                }],
            },
        }],
    });
    m.precision.fn_precision.insert(fid, FloatPrecision::Exact);
    m.precision.global_precision.insert(g_out, FloatPrecision::Exact);
    let opts = CompileOptions::default().with_within_ulps(1);
    let compiled = compile_gpu_module(&m, &BackendLimits::default(), &opts);
    match compiled {
        Err(e) => {
            assert_eq!(
                e.kind,
                slime_gpu::GpuErrorKind::PrecisionLoss,
                "expected PrecisionLoss error, got: {e:?}"
            );
        }
        Ok(bundle) => {
            assert!(
                bundle.shaders.wgsl.contains("slime_exact_sin"),
                "with_within_ulps(1) silently emitted raw hardware sin() (unbounded ULPs!) for explicit Exact contract:\n{}",
                bundle.shaders.wgsl
            );
        }
    }
}

#[test]
fn review_normalize_and_dot_in_exact_mode_must_not_emit_raw_ops() {
    let mut m = GpuModule::new("exact_normalize");
    let v_in = make_storage_vec(&mut m, "v_in", 0, GpuVecSize::Tri, false);
    let v_out = make_storage_vec(&mut m, "v_out", 1, GpuVecSize::Tri, true);
    let idx = GpuExpr::Swizzle {
        base: Box::new(GpuExpr::Param(0)),
        components: vec![0],
    };
    m.add_function(GpuFunction {
        name: "main".into(),
        params: vec![gid_param()],
        ret: GpuReturn {
            ty: GpuType::Unit,
            binding: None,
        },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([1, 1, 1]),
        body: vec![GpuStmt::Assign {
            target: GpuPlace::global(v_out).index(idx.clone()),
            value: GpuExpr::Math {
                func: GpuMathFn::Normalize,
                args: vec![GpuExpr::Index {
                    base: Box::new(GpuExpr::Global(v_in)),
                    index: Box::new(idx),
                }],
            },
        }],
    });
    let bundle = compile_gpu_module(&m, &BackendLimits::default(), &CompileOptions::default())
        .expect("compile exact_normalize");
    assert!(
        !bundle.shaders.msl.contains("metal::length(")
            && !bundle.shaders.msl.contains("metal::precise::sqrt("),
        "exact normalize emitted raw metal::length/precise::sqrt (which flushes subnormals on Apple M5 Max!):\n{}",
        bundle.shaders.msl
    );
}

#[test]
fn review_device_fingerprint_pipe_delimiter_injection() {
    let d1 = sample_device(GpuBackendKind::Metal, "apple", "a|b", "c");
    let d2 = sample_device(GpuBackendKind::Metal, "apple", "a", "b|c");
    assert_ne!(
        device_fingerprint(&d1),
        device_fingerprint(&d2),
        "device_fingerprint must be collision-free across pipe characters in vendor/arch/driver"
    );
}

#[test]
fn review_parse_within_attr_rejects_plus_sign() {
    assert!(
        FloatPrecision::parse_within_attr("@within(+4)").is_err(),
        "parse_within_attr should reject signed '+4'"
    );
}

#[test]
fn review_user_fn_colliding_with_slime_exact_add_must_compile_and_preserve_semantics() {
    let mut m = GpuModule::new("user_name_collision");
    let g_in = make_storage_f32(&mut m, "x", 0, false);
    let g_out = make_storage_f32(&mut m, "out", 1, true);
    let helper = m.add_function(GpuFunction {
        name: "slime_exact_add".into(),
        params: vec![
            GpuParam { mutable: false, name: "a".into(), ty: GpuType::f32(), binding: None },
            GpuParam { mutable: false, name: "b".into(), ty: GpuType::f32(), binding: None },
        ],
        ret: GpuReturn { ty: GpuType::f32(), binding: None },
        stage: None,
        workgroup_size: None,
        body: vec![GpuStmt::Return(Some(GpuExpr::Binary {
            op: GpuBinaryOp::Mul,
            lhs: Box::new(GpuExpr::Param(0)),
            rhs: Box::new(GpuExpr::Param(1)),
        }))],
    });
    let idx = GpuExpr::Swizzle {
        base: Box::new(GpuExpr::Param(0)),
        components: vec![0],
    };
    let x = GpuExpr::Index { base: Box::new(GpuExpr::Global(g_in)), index: Box::new(idx.clone()) };
    m.add_function(GpuFunction {
        name: "main".into(),
        params: vec![gid_param()],
        ret: GpuReturn { ty: GpuType::Unit, binding: None },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([1, 1, 1]),
        body: vec![GpuStmt::Assign {
            target: GpuPlace::global(g_out).index(idx),
            value: GpuExpr::Binary {
                op: GpuBinaryOp::Add,
                lhs: Box::new(GpuExpr::Call { func: helper, args: vec![x.clone(), x.clone()] }),
                rhs: Box::new(x),
            },
        }],
    });
    let bundle = compile_gpu_module(&m, &BackendLimits::default(), &CompileOptions::default());
    assert!(bundle.is_ok(), "user fn named slime_exact_add must not collide with imported exact helper: {:?}", bundle.err());
}

#[test]
fn review_startup_probe_count_and_fma_and_sqrt_oracle_edges() {
    let probes = build_startup_probes();
    assert!(probes.len() >= 200);
    // Verify sqrt(-0.0) == -0.0 and FMA double-rounding edge in pure-integer oracle.
    assert_eq!(sqrt_f32_bits(0x8000_0000), 0x8000_0000);
    // (1 + 2^-23)^2 - (1 + 2^-22) == 2^-46 (exact, whereas split mul+add loses it to 0.0!).
    assert_eq!(
        fma_f32_bits(0x3f80_0001, 0x3f80_0001, 0xbf80_0002),
        0x2880_0000
    );
    // Verify trap row #4 `(0x7f7f_ffff, 0x7f7f_ffff, 0xff7f_fffe, true)` actually overflows to +Inf.
    assert_eq!(fma_f32_bits(0x7f7f_ffff, 0x7f7f_ffff, 0xff7f_fffe), 0x7f80_0000);
    let _ = PrecisionAnnotations::default();
    let _ = GpuFuncId(0);
}
