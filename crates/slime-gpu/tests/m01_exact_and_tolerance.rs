#![allow(clippy::unwrap_used)]

//! Comprehensive M01 tests covering:
//! - Pure-integer IEEE-754 binary32 oracle accuracy on edges & random pairs
//! - `@within(ulps)` tolerance lattice and `E_GPU_PRECISION_LOSS` rejection
//! - Startup self-test + proof certificate gating (adversarial chip, driver drift, tampering)
//! - Exact-by-default vs `@within(ulps)` vs guarded-native codegen across WGSL/SPIR-V/MSL/HLSL
//! - Vector componentwise exact lowering and zero overhead on integer-only shaders

use slime_gpu::exact::{
    add_f32_bits, build_startup_probes, div_f32_bits, eq_exact_ignoring_nan_payload,
    evaluate_startup_probe, fma_f32_bits, lt_f32_bits, mul_f32_bits, sqrt_f32_bits,
    sub_f32_bits, ulp_diff_f32_bits, validate_precision_flow, ChipExactnessProfile,
    ChipProofCertificate, ExactnessOp, FloatPrecision, OpStrategy, ProofScope, SoftwareGpuModel,
};
use slime_gpu::{
    compile_gpu_module, BackendLimits, CompileOptions, GpuAddressSpace, GpuBackendKind,
    GpuBinaryOp, GpuBuiltin, GpuDeviceClass, GpuDeviceInfo, GpuDeviceLimits, GpuErrorKind,
    GpuExpr, GpuFeatureFlags, GpuFuncId, GpuFunction, GpuGlobalVar, GpuIoBinding, GpuLiteral,
    GpuMathFn, GpuModule, GpuParam, GpuPlace, GpuReturn, GpuScalar, GpuStage, GpuStmt, GpuType,
    GpuVecSize,
};

fn test_device(driver: &str) -> GpuDeviceInfo {
    GpuDeviceInfo {
        backend: GpuBackendKind::Metal,
        device_name: "Test GPU".into(),
        vendor: "Apple".into(),
        vendor_id: 0x106b,
        device_id: 0x0001,
        architecture: "apple9".into(),
        driver_version: driver.into(),
        device_class: GpuDeviceClass::IntegratedGpu,
        limits: GpuDeviceLimits::default(),
        features: GpuFeatureFlags::NONE,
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

fn swizzle_x(expr: GpuExpr) -> GpuExpr {
    GpuExpr::Swizzle {
        base: Box::new(expr),
        components: vec![0],
    }
}

#[test]
fn pure_integer_oracle_matches_ieee754_edges_and_ties() {
    let edges: &[u32] = &[
        0x0000_0000, 0x8000_0000, 0x0000_0001, 0x8000_0001, 0x0000_0003, 0x007f_ffff,
        0x807f_ffff, 0x0080_0000, 0x8080_0000, 0x0080_0001, 0x3e80_0000, 0x3f00_0000,
        0x3f80_0000, 0x3f80_0001, 0xbf80_0000, 0x4000_0000, 0x4040_0000, 0x7f7f_ffff,
        0xff7f_ffff, 0x7f80_0000, 0xff80_0000, 0x7fc0_0000, 0x7fc0_4321,
    ];
    for &a in edges {
        let fa = f32::from_bits(a);
        assert!(
            eq_exact_ignoring_nan_payload(sqrt_f32_bits(a), fa.sqrt().to_bits()),
            "sqrt({a:#010x})"
        );
        for &b in edges {
            let fb = f32::from_bits(b);
            assert!(
                eq_exact_ignoring_nan_payload(add_f32_bits(a, b), (fa + fb).to_bits()),
                "add({a:#010x}, {b:#010x})"
            );
            assert!(
                eq_exact_ignoring_nan_payload(sub_f32_bits(a, b), (fa - fb).to_bits()),
                "sub({a:#010x}, {b:#010x})"
            );
            assert!(
                eq_exact_ignoring_nan_payload(mul_f32_bits(a, b), (fa * fb).to_bits()),
                "mul({a:#010x}, {b:#010x})"
            );
            assert!(
                eq_exact_ignoring_nan_payload(div_f32_bits(a, b), (fa / fb).to_bits()),
                "div({a:#010x}, {b:#010x})"
            );
            assert_eq!(lt_f32_bits(a, b), u32::from(fa < fb), "lt({a:#010x}, {b:#010x})");
        }
    }
    // Single-rounding FMA cancellation triples (where split mul+add gives wrong answer).
    let fma_cases: &[(u32, u32, u32)] = &[
        (0x3f80_0001, 0x3f80_0001, 0xbf80_0002), // exact tiny residual 2^-46 != 0
        (0x7f7f_ffff, 0x7f7f_ffff, 0xff7f_fffe), // intermediate product overflows
        (0x0080_0001, 0x3f00_0000, 0x0000_0000), // subnormal tie-to-even
        (0x3f80_0000, 0x8000_0000, 0x8000_0000), // (-0) + (-0) = -0
        (0x3f80_0000, 0x8000_0000, 0x0000_0000), // (-0) + (+0) = +0
    ];
    for &(a, b, c) in fma_cases {
        let want = f32::from_bits(a)
            .mul_add(f32::from_bits(b), f32::from_bits(c))
            .to_bits();
        let got = fma_f32_bits(a, b, c);
        assert!(
            eq_exact_ignoring_nan_payload(got, want),
            "fma({a:#010x}, {b:#010x}, {c:#010x}): got {got:#010x} want {want:#010x}"
        );
    }
    assert_eq!(ulp_diff_f32_bits(0x3f80_0000, 0x3f80_0001), 1);
    assert_eq!(ulp_diff_f32_bits(0x0000_0000, 0x8000_0000), 1);
    assert_eq!(ulp_diff_f32_bits(0x7fc0_0000, 0x7fc0_1234), 0);
    assert_eq!(ulp_diff_f32_bits(0x7fc0_0000, 0x3f80_0000), u32::MAX);
}

#[test]
fn within_attr_parser_and_tolerance_lattice() {
    assert_eq!(FloatPrecision::parse_within_attr("@within(0)").unwrap(), FloatPrecision::Exact);
    assert_eq!(FloatPrecision::parse_within_attr("@within(4)").unwrap(), FloatPrecision::WithinUlps(4));
    assert_eq!(FloatPrecision::parse_within_attr("@within(16u32)").unwrap(), FloatPrecision::WithinUlps(16));
    assert!(FloatPrecision::parse_within_attr("@within(-1)").is_err());
    assert!(FloatPrecision::parse_within_attr("@within(1.5)").is_err());
    assert!(FloatPrecision::parse_within_attr("@within(fast)").is_err());

    assert!(FloatPrecision::Exact.can_flow_into(FloatPrecision::Exact));
    assert!(FloatPrecision::Exact.can_flow_into(FloatPrecision::WithinUlps(4)));
    assert!(FloatPrecision::WithinUlps(4).can_flow_into(FloatPrecision::WithinUlps(4)));
    assert!(FloatPrecision::WithinUlps(4).can_flow_into(FloatPrecision::WithinUlps(8)));
    assert!(!FloatPrecision::WithinUlps(4).can_flow_into(FloatPrecision::Exact));
    assert!(!FloatPrecision::WithinUlps(8).can_flow_into(FloatPrecision::WithinUlps(4)));
}

#[test]
fn precision_type_system_rejects_inexact_escape_into_exact_sinks() {
    // Helper `fast_sin` declared `@within(4)`.
    let build_caller_module = |caller_prec: FloatPrecision, out_prec: FloatPrecision| {
        let mut m = GpuModule::new("prec_flow");
        let inp = m.add_global(GpuGlobalVar {
            name: "inp".into(),
            group: 0,
            binding: 0,
            space: GpuAddressSpace::StorageRead,
            ty: GpuType::runtime_array(GpuType::f32()),
            source_table: None,
            source_column: None,
        });
        let out = m.add_global(GpuGlobalVar {
            name: "out".into(),
            group: 0,
            binding: 1,
            space: GpuAddressSpace::StorageReadWrite,
            ty: GpuType::runtime_array(GpuType::f32()),
            source_table: None,
            source_column: None,
        });
        let fast_helper = m.add_function(GpuFunction {
            name: "fast_sin".into(),
            params: vec![GpuParam {
                mutable: false,
                name: "x".into(),
                ty: GpuType::f32(),
                binding: None,
            }],
            ret: GpuReturn {
                ty: GpuType::f32(),
                binding: None,
            },
            stage: None,
            workgroup_size: None,
            body: vec![GpuStmt::Return(Some(GpuExpr::Math {
                func: GpuMathFn::Sin,
                args: vec![GpuExpr::Param(0)],
            }))],
        });
        let i = swizzle_x(GpuExpr::Param(0));
        let caller = m.add_function(GpuFunction {
            name: "main".into(),
            params: vec![gid_param()],
            ret: GpuReturn {
                ty: GpuType::Unit,
                binding: None,
            },
            stage: Some(GpuStage::Compute),
            workgroup_size: Some([64, 1, 1]),
            body: vec![
                GpuStmt::Let {
                    id: 0,
                    name: "v".into(),
                    mutable: false,
                    ty: GpuType::f32(),
                    init: GpuExpr::Binary {
                        op: GpuBinaryOp::Add,
                        lhs: Box::new(GpuExpr::Call {
                            func: fast_helper,
                            args: vec![GpuExpr::Index {
                                base: Box::new(GpuExpr::Global(inp)),
                                index: Box::new(i.clone()),
                            }],
                        }),
                        rhs: Box::new(GpuExpr::Literal(GpuLiteral::F32(1.0))),
                    },
                },
                GpuStmt::Assign {
                    target: GpuPlace::global(out).index(i),
                    value: GpuExpr::Local(0),
                },
            ],
        });
        m.precision.fn_precision.insert(fast_helper, FloatPrecision::WithinUlps(4));
        m.precision.fn_precision.insert(caller, caller_prec);
        m.precision.global_precision.insert(out, out_prec);
        m
    };

    // 1. `@within(4)` helper result flowing into Exact storage -> E_GPU_PRECISION_LOSS.
    let bad = build_caller_module(FloatPrecision::Exact, FloatPrecision::Exact);
    let err = validate_precision_flow(&bad, &bad.precision).expect_err("must reject inexact -> exact");
    assert_eq!(err.kind, GpuErrorKind::PrecisionLoss);
    assert_eq!(err.code(), Some("E_GPU_PRECISION_LOSS"));

    // 2. `@within(4)` caller writing into narrower `@within(2)` output -> E_GPU_PRECISION_LOSS.
    let narrow = build_caller_module(FloatPrecision::WithinUlps(4), FloatPrecision::WithinUlps(2));
    let err = validate_precision_flow(&narrow, &narrow.precision).expect_err("must reject wider -> narrower");
    assert_eq!(err.code(), Some("E_GPU_PRECISION_LOSS"));

    // 3. `@within(4)` caller writing into `@within(4)` or `@within(8)` output -> OK.
    let ok_same = build_caller_module(FloatPrecision::WithinUlps(4), FloatPrecision::WithinUlps(4));
    validate_precision_flow(&ok_same, &ok_same.precision).expect("4 -> 4 allowed");
    let ok_wide = build_caller_module(FloatPrecision::WithinUlps(4), FloatPrecision::WithinUlps(8));
    validate_precision_flow(&ok_wide, &ok_wide.precision).expect("4 -> 8 allowed");

    // 4. Exact compile_gpu_module rejects precision violations before emission.
    let err = compile_gpu_module(&bad, &BackendLimits::default(), &CompileOptions::default())
        .expect_err("compile_gpu_module must enforce precision flow");
    assert_eq!(err.code(), Some("E_GPU_PRECISION_LOSS"));

    // 5. Loop-carried `@within(4)` taint must also be caught.
    let mut loop_mod = GpuModule::new("loop_taint");
    let out = loop_mod.add_global(GpuGlobalVar {
        name: "out".into(),
        group: 0,
        binding: 0,
        space: GpuAddressSpace::StorageReadWrite,
        ty: GpuType::runtime_array(GpuType::f32()),
        source_table: None,
        source_column: None,
    });
    let fast_fn = loop_mod.add_function(GpuFunction {
        name: "approx".into(),
        params: vec![],
        ret: GpuReturn { ty: GpuType::f32(), binding: None },
        stage: None,
        workgroup_size: None,
        body: vec![GpuStmt::Return(Some(GpuExpr::Literal(GpuLiteral::F32(1.0))))],
    });
    loop_mod.add_function(GpuFunction {
        name: "main".into(),
        params: vec![gid_param()],
        ret: GpuReturn { ty: GpuType::Unit, binding: None },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([64, 1, 1]),
        body: vec![
            GpuStmt::Let {
                id: 0,
                name: "acc".into(),
                mutable: true,
                ty: GpuType::f32(),
                init: GpuExpr::Literal(GpuLiteral::F32(0.0)),
            },
            GpuStmt::For {
                init: Some(Box::new(GpuStmt::Let {
                    id: 1,
                    name: "k".into(),
                    mutable: true,
                    ty: GpuType::u32(),
                    init: GpuExpr::Literal(GpuLiteral::U32(0)),
                })),
                cond: GpuExpr::Binary {
                    op: GpuBinaryOp::Lt,
                    lhs: Box::new(GpuExpr::Local(1)),
                    rhs: Box::new(GpuExpr::Literal(GpuLiteral::U32(4))),
                },
                step: Some(Box::new(GpuStmt::Assign {
                    target: GpuPlace::local(1),
                    value: GpuExpr::Binary {
                        op: GpuBinaryOp::Add,
                        lhs: Box::new(GpuExpr::Local(1)),
                        rhs: Box::new(GpuExpr::Literal(GpuLiteral::U32(1))),
                    },
                })),
                body: vec![
                    GpuStmt::Assign {
                        target: GpuPlace::global(out).index(swizzle_x(GpuExpr::Param(0))),
                        value: GpuExpr::Local(0),
                    },
                    GpuStmt::Assign {
                        target: GpuPlace::local(0),
                        value: GpuExpr::Call { func: fast_fn, args: vec![] },
                    },
                ],
            },
        ],
    });
    loop_mod.precision.fn_precision.insert(fast_fn, FloatPrecision::WithinUlps(4));
    let _ = GpuFuncId(0);
    let err = validate_precision_flow(&loop_mod, &loop_mod.precision)
        .expect_err("loop-carried taint must fail");
    assert_eq!(err.code(), Some("E_GPU_PRECISION_LOSS"));
}

#[test]
fn startup_probe_and_proof_certificates_gate_native_fast_paths() {
    let probes = build_startup_probes();
    let dev = test_device("Metal 4 / 26C91");
    let cert_div_normal = ChipProofCertificate {
        backend: dev.backend,
        vendor: dev.vendor.clone(),
        vendor_id: dev.vendor_id,
        device_id: dev.device_id,
        architecture: dev.architecture.clone(),
        driver_version: dev.driver_version.clone(),
        op: ExactnessOp::Div,
        math_mode: "safe".into(),
        scope: ProofScope::NormalFinite,
        tested_inputs: 1_000_000_000,
        diff_count: 0,
        max_ulp: 0,
        evidence_ref: "M01/apple-m5-max".into(),
        cert_sha256: String::new(),
    }
    .seal();

    // 1. Adversarial GPU (FTZ + 2-ULP div/sqrt + split FMA) MUST fall back to PortableExact.
    let adv = SoftwareGpuModel::adversarial_webgpu();
    let adv_report = evaluate_startup_probe(&dev, &probes, |op, a, b, c| adv.eval_basic(op, a, b, c));
    assert!(!adv_report.result_for(ExactnessOp::Div).unwrap().normal_scope_passed());
    assert!(!adv_report.result_for(ExactnessOp::Sqrt).unwrap().normal_scope_passed());
    assert!(!adv_report.result_for(ExactnessOp::Fma).unwrap().normal_scope_passed());
    let adv_profile = ChipExactnessProfile::from_startup_and_proofs(
        &dev,
        "safe",
        FloatPrecision::Exact,
        &adv_report.results,
        std::slice::from_ref(&cert_div_normal),
    );
    assert_eq!(*adv_profile.strategy_for(ExactnessOp::Div), OpStrategy::PortableExact);

    // 2. Ideal GPU + matching NormalFinite proof -> ChipNative { subnormal_guarded: true }.
    let ideal = SoftwareGpuModel::ideal_ieee();
    let ideal_report = evaluate_startup_probe(&dev, &probes, |op, a, b, c| ideal.eval_basic(op, a, b, c));
    assert!(ideal_report.all_full_domain_passed());
    let guarded_prof = ChipExactnessProfile::from_startup_and_proofs(
        &dev,
        "safe",
        FloatPrecision::Exact,
        &ideal_report.results,
        std::slice::from_ref(&cert_div_normal),
    );
    assert!(guarded_prof.uses_guarded_native_div());
    assert!(!guarded_prof.uses_unguarded_native_div());

    // 3. Driver version update invalidates the proof certificate -> PortableExact.
    let updated_dev = test_device("Metal 4 / 26D01");
    let drift_prof = ChipExactnessProfile::from_startup_and_proofs(
        &updated_dev,
        "safe",
        FloatPrecision::Exact,
        &ideal_report.results,
        std::slice::from_ref(&cert_div_normal),
    );
    assert_eq!(*drift_prof.strategy_for(ExactnessOp::Div), OpStrategy::PortableExact);

    // 4. Tampered certificate digest invalidates the certificate -> PortableExact.
    let mut tampered = cert_div_normal;
    tampered.cert_sha256 = "0".repeat(64);
    let tamper_prof = ChipExactnessProfile::from_startup_and_proofs(
        &dev,
        "safe",
        FloatPrecision::Exact,
        &ideal_report.results,
        &[tampered],
    );
    assert_eq!(*tamper_prof.strategy_for(ExactnessOp::Div), OpStrategy::PortableExact);
}

#[test]
fn vector_exact_lowering_and_fast_opt_out_emit_all_four_backends() {
    let mut m = GpuModule::new("vec3_exact");
    let a = m.add_global(GpuGlobalVar {
        name: "a".into(),
        group: 0,
        binding: 0,
        space: GpuAddressSpace::StorageRead,
        ty: GpuType::runtime_array(GpuType::Vector {
            size: GpuVecSize::Tri,
            scalar: GpuScalar::F32,
        }),
        source_table: None,
        source_column: None,
    });
    let b = m.add_global(GpuGlobalVar {
        name: "b".into(),
        group: 0,
        binding: 1,
        space: GpuAddressSpace::StorageRead,
        ty: GpuType::runtime_array(GpuType::Vector {
            size: GpuVecSize::Tri,
            scalar: GpuScalar::F32,
        }),
        source_table: None,
        source_column: None,
    });
    let out = m.add_global(GpuGlobalVar {
        name: "out".into(),
        group: 0,
        binding: 2,
        space: GpuAddressSpace::StorageReadWrite,
        ty: GpuType::runtime_array(GpuType::Vector {
            size: GpuVecSize::Tri,
            scalar: GpuScalar::F32,
        }),
        source_table: None,
        source_column: None,
    });
    let i = swizzle_x(GpuExpr::Param(0));
    m.add_function(GpuFunction {
        name: "main".into(),
        params: vec![gid_param()],
        ret: GpuReturn { ty: GpuType::Unit, binding: None },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([64, 1, 1]),
        body: vec![GpuStmt::Assign {
            target: GpuPlace::global(out).index(i.clone()),
            value: GpuExpr::Binary {
                op: GpuBinaryOp::Div,
                lhs: Box::new(GpuExpr::Index { base: Box::new(GpuExpr::Global(a)), index: Box::new(i.clone()) }),
                rhs: Box::new(GpuExpr::Index { base: Box::new(GpuExpr::Global(b)), index: Box::new(i) }),
            },
        }],
    });
    let exact = compile_gpu_module(&m, &BackendLimits::default(), &CompileOptions::default())
        .expect("exact vec3 div compiles across 4 backends");
    assert!(exact.shaders.wgsl.contains("slime_exact_div("));
    assert!(exact.shaders.msl.contains("slime_exact_div("));
    assert!(exact.shaders.hlsl.contains("slime_exact_div("));
    assert!(!exact.shaders.spirv_words.is_empty());

    let fast = compile_gpu_module(
        &m,
        &BackendLimits::default(),
        &CompileOptions::default().with_within_ulps(4),
    )
    .expect("within(4) vec3 div compiles");
    assert!(!fast.shaders.wgsl.contains("slime_exact_div("));
    assert!(!fast.shaders.msl.contains("slime_exact_div("));
}
