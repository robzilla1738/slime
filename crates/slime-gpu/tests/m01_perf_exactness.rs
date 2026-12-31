//! Regression tests for M01 exact-mode performance optimizations.

use slime_gpu::exact::{ChipExactnessProfile, ExactnessOp, OpStrategy};
use slime_gpu::{
    compile_gpu_module, BackendLimits, CompileOptions, GpuAddressSpace, GpuBinaryOp, GpuBuiltin,
    GpuExpr, GpuFunction, GpuGlobalVar, GpuIoBinding, GpuLiteral, GpuMathFn, GpuModule, GpuParam,
    GpuPlace, GpuReturn, GpuStage, GpuStmt, GpuType, GpuVecSize,
};

fn compute_unary_f32(name: &str, f: impl FnOnce(GpuExpr) -> GpuExpr) -> GpuModule {
    let mut m = GpuModule::new(name);
    let a = m.add_global(GpuGlobalVar {
        name: "a".into(),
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
    let gid_x = GpuExpr::Swizzle {
        base: Box::new(GpuExpr::Param(0)),
        components: vec![0],
    };
    let x = GpuExpr::Index {
        base: Box::new(GpuExpr::Global(a)),
        index: Box::new(gid_x.clone()),
    };
    m.add_function(GpuFunction {
        name: "main".into(),
        params: vec![GpuParam {
            mutable: false,
            name: "gid".into(),
            ty: GpuType::vec3u(),
            binding: Some(GpuIoBinding::Builtin(GpuBuiltin::GlobalInvocationId)),
        }],
        ret: GpuReturn {
            ty: GpuType::Unit,
            binding: None,
        },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([64, 1, 1]),
        body: vec![GpuStmt::Assign {
            target: GpuPlace::global(out).index(gid_x),
            value: f(x),
        }],
    });
    m
}

fn metal_guarded_profile() -> ChipExactnessProfile {
    let mut profile = ChipExactnessProfile::portable_exact();
    profile.math_mode = "safe".into();
    profile.backend = slime_gpu::GpuBackendKind::Metal;
    for (op, strat) in &mut profile.strategies {
        if matches!(*op, ExactnessOp::Div | ExactnessOp::Sqrt | ExactnessOp::Fma) {
            *strat = OpStrategy::ChipNative {
                subnormal_guarded: true,
                proof_sha256: "test".into(),
            };
        }
    }
    profile
}

#[test]
fn guarded_arith_tree_applies_to_safe_poly_and_skips_unsafe() {
    let lit = |v: f32| GpuExpr::Literal(GpuLiteral::F32(v));
    let bin = |op, l, r| GpuExpr::Binary {
        op,
        lhs: Box::new(l),
        rhs: Box::new(r),
    };

    // Horner polynomial (k10_poly4): safe band [2^-36, 2^36) covers all 6 ops with 1 guard.
    let poly = compute_unary_f32("poly4", |x| {
        bin(
            GpuBinaryOp::Add,
            lit(1.0),
            bin(
                GpuBinaryOp::Mul,
                x.clone(),
                bin(
                    GpuBinaryOp::Add,
                    lit(0.5),
                    bin(
                        GpuBinaryOp::Mul,
                        x.clone(),
                        bin(GpuBinaryOp::Add, lit(0.25), bin(GpuBinaryOp::Mul, x, lit(0.125))),
                    ),
                ),
            ),
        )
    });
    let bundle = compile_gpu_module(&poly, &BackendLimits::default(), &CompileOptions::default())
        .expect("poly4 compiles");
    assert!(bundle.shaders.wgsl.contains("guarded_arith_value"));
    assert!(bundle.shaders.msl.contains("guarded_arith_value"));
    assert!(bundle.shaders.wgsl.contains("slime_exact_add("));
    assert!(bundle.shaders.wgsl.contains("slime_exact_mul("));
    assert!(!bundle.shaders.spirv_words.is_empty());
    assert!(bundle.shaders.hlsl.contains("guarded_arith_value"));

    // Large constant overflow risk (1e35 * x + x): cannot prove even B = 16 -> skipped.
    let overflow_risk = compute_unary_f32("overflow_risk", |x| {
        bin(GpuBinaryOp::Add, bin(GpuBinaryOp::Mul, x.clone(), lit(1e35)), x)
    });
    let ovf_b = compile_gpu_module(&overflow_risk, &BackendLimits::default(), &CompileOptions::default())
        .expect("overflow_risk compiles");
    assert!(!ovf_b.shaders.wgsl.contains("guarded_arith_value"));

    // Deep x^8 product chain still compiles cleanly (subtrees <= x^4 may be guarded safely).
    let deep = compute_unary_f32("deep_pow8", |x| {
        let x2 = bin(GpuBinaryOp::Mul, x.clone(), x.clone());
        let x4 = bin(GpuBinaryOp::Mul, x2.clone(), x2);
        bin(GpuBinaryOp::Mul, x4.clone(), x4)
    });
    let deep_b = compile_gpu_module(&deep, &BackendLimits::default(), &CompileOptions::default())
        .expect("deep_pow8 compiles");
    assert!(deep_b.shaders.wgsl.contains("slime_exact_mul("));

    // Subnormal literal in expression: never takes the fast normal-band guard.
    let sub = compute_unary_f32("sub_lit", |x| {
        bin(
            GpuBinaryOp::Add,
            bin(GpuBinaryOp::Mul, x, lit(f32::from_bits(0x0000_0001))),
            lit(1.0),
        )
    });
    let sub_b = compile_gpu_module(&sub, &BackendLimits::default(), &CompileOptions::default())
        .expect("sub_lit compiles");
    assert!(!sub_b.shaders.wgsl.contains("guarded_arith_value"));
}

#[test]
fn rsqrt_and_hypot_emit_zero_f64_software_engine() {
    let rsqrt = compute_unary_f32("rsqrt_k", |x| GpuExpr::Math {
        func: GpuMathFn::InverseSqrt,
        args: vec![x],
    });
    let rb = compile_gpu_module(&rsqrt, &BackendLimits::default(), &CompileOptions::default())
        .expect("rsqrt compiles");
    assert!(!rb.shaders.msl.contains("slime_f64_"));
    assert!(!rb.shaders.wgsl.contains("slime_f64_"));
    assert!(!rb.shaders.spirv_words.is_empty());

    let hypot = compute_unary_f32("hypot_k", |x| GpuExpr::Math {
        func: GpuMathFn::Hypot,
        args: vec![x.clone(), x],
    });
    let hb = compile_gpu_module(&hypot, &BackendLimits::default(), &CompileOptions::default())
        .expect("hypot compiles");
    assert!(!hb.shaders.msl.contains("slime_f64_"));
    assert!(!hb.shaders.wgsl.contains("slime_f64_"));
    assert!(!hb.shaders.spirv_words.is_empty());
}

#[test]
fn normalize3_guarded_uses_native_guarded_helper_and_portable_avoids_hw_sqrt() {
    let mut m = GpuModule::new("norm3");
    let v3 = GpuType::Vector {
        size: GpuVecSize::Tri,
        scalar: slime_gpu::GpuScalar::F32,
    };
    let a = m.add_global(GpuGlobalVar {
        name: "a".into(),
        group: 0,
        binding: 0,
        space: GpuAddressSpace::StorageRead,
        ty: GpuType::runtime_array(v3.clone()),
        source_table: None,
        source_column: None,
    });
    let out = m.add_global(GpuGlobalVar {
        name: "out".into(),
        group: 0,
        binding: 1,
        space: GpuAddressSpace::StorageReadWrite,
        ty: GpuType::runtime_array(v3),
        source_table: None,
        source_column: None,
    });
    let gid_x = GpuExpr::Swizzle {
        base: Box::new(GpuExpr::Param(0)),
        components: vec![0],
    };
    m.add_function(GpuFunction {
        name: "main".into(),
        params: vec![GpuParam {
            mutable: false,
            name: "gid".into(),
            ty: GpuType::vec3u(),
            binding: Some(GpuIoBinding::Builtin(GpuBuiltin::GlobalInvocationId)),
        }],
        ret: GpuReturn {
            ty: GpuType::Unit,
            binding: None,
        },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([64, 1, 1]),
        body: vec![GpuStmt::Assign {
            target: GpuPlace::global(out).index(gid_x.clone()),
            value: GpuExpr::Math {
                func: GpuMathFn::Normalize,
                args: vec![GpuExpr::Index {
                    base: Box::new(GpuExpr::Global(a)),
                    index: Box::new(gid_x),
                }],
            },
        }],
    });

    let portable = compile_gpu_module(&m, &BackendLimits::default(), &CompileOptions::default())
        .expect("portable normalize3");
    assert!(portable.shaders.msl.contains("slime_exact_normalize3_("));
    assert!(!portable.shaders.msl.contains("metal::precise::sqrt("));

    let guarded = compile_gpu_module(
        &m,
        &BackendLimits::default(),
        &CompileOptions::default().with_exact_profile(metal_guarded_profile()),
    )
    .expect("guarded normalize3");
    assert!(guarded.shaders.msl.contains("slime_exact_normalize3_native_guarded("));
}

#[test]
fn pure_u32_fixed_point_has_no_fast_math_df32_helpers_and_handles_exp_bounds() {
    let wgsl = include_str!("../src/exact/wgsl/transcendentals_exact.wgsl");
    assert!(!wgsl.contains("slime_df_"));
    assert!(wgsl.contains("if (e > 127) { return 0x7f800000u; }"));
    assert!(wgsl.contains("if (out_e > 127) { return 0x7f800000u; }"));
    assert!(wgsl.contains("0x10200000u"));
    assert!(wgsl.contains("0x12e00000u"));
    assert!(wgsl.contains("let quarter = select(0x01000000u, 0x04000000u, carry);"));
    assert!(wgsl.contains("sh == 64 && (mag.y > 0x80000000u || mag.x != 0u)"));
}

fn count_spirv_no_contraction(words: &[u32]) -> usize {
    let mut pos = 5usize;
    let mut count = 0usize;
    while pos < words.len() {
        let len = (words[pos] >> 16) as usize;
        let op = words[pos] & 0xffff;
        if len == 0 || pos + len > words.len() {
            break;
        }
        if op == 71 && len >= 3 && words[pos + 2] == 42 {
            count += 1;
        }
        pos += len;
    }
    count
}

#[test]
fn exact_spirv_emits_no_contraction_and_hlsl_emits_precise() {
    let lit = |v: f32| GpuExpr::Literal(GpuLiteral::F32(v));
    let bin = |op, l, r| GpuExpr::Binary {
        op,
        lhs: Box::new(l),
        rhs: Box::new(r),
    };
    let poly = compute_unary_f32("poly4_nc", |x| {
        bin(
            GpuBinaryOp::Add,
            lit(1.0),
            bin(
                GpuBinaryOp::Mul,
                x.clone(),
                bin(GpuBinaryOp::Add, lit(0.5), bin(GpuBinaryOp::Mul, x, lit(0.25))),
            ),
        )
    });
    let exact_b = compile_gpu_module(&poly, &BackendLimits::default(), &CompileOptions::default())
        .expect("exact poly4 compiles");
    assert!(
        count_spirv_no_contraction(&exact_b.shaders.spirv_words) > 0,
        "exact-mode SPIR-V must decorate float arithmetic with NoContraction"
    );
    assert!(
        exact_b.shaders.hlsl.contains("precise float"),
        "exact-mode HLSL must mark float computations precise"
    );

    let fast_b = compile_gpu_module(
        &poly,
        &BackendLimits::default(),
        &CompileOptions::default().with_within_ulps(4),
    )
    .expect("within_ulps(4) poly4 compiles");
    assert_eq!(count_spirv_no_contraction(&fast_b.shaders.spirv_words), 0);
}

#[test]
fn transcendentals_use_division_free_log_single_div_atan_and_split_bsearch() {
    for func in [GpuMathFn::Log, GpuMathFn::Log2] {
        let m = compute_unary_f32(&format!("m01_{func:?}"), |x| GpuExpr::Math {
            func,
            args: vec![x],
        });
        let b = compile_gpu_module(&m, &BackendLimits::default(), &CompileOptions::default())
            .expect("log compiles");
        assert!(b.shaders.wgsl.contains("slime_fx_ln_m_frac"));
        assert!(!b.shaders.wgsl.contains("slime_fx_div_checked"));
        assert!(!b.shaders.spirv_words.is_empty());
    }
    for func in [GpuMathFn::Atan, GpuMathFn::Asin, GpuMathFn::Acos] {
        let m = compute_unary_f32(&format!("m01_{func:?}"), |x| GpuExpr::Math {
            func,
            args: vec![x],
        });
        let b = compile_gpu_module(&m, &BackendLimits::default(), &CompileOptions::default())
            .expect("inverse trig compiles");
        assert!(b.shaders.wgsl.contains("slime_fx_atan_ratio"));
        assert!(!b.shaders.wgsl.contains("slime_fx_atan_unit"));
        assert!(!b.shaders.spirv_words.is_empty());
    }
    let atan2_m = compute_unary_f32("m01_atan2", |x| GpuExpr::Math {
        func: GpuMathFn::Atan2,
        args: vec![x.clone(), x],
    });
    let ab = compile_gpu_module(&atan2_m, &BackendLimits::default(), &CompileOptions::default())
        .expect("atan2 compiles");
    assert!(ab.shaders.wgsl.contains("slime_fx_atan_ratio"));
    assert!(!ab.shaders.wgsl.contains("slime_fx_atan_unit"));
    assert!(!ab.shaders.spirv_words.is_empty());

    let tan_m = compute_unary_f32("m01_tan", |x| GpuExpr::Math {
        func: GpuMathFn::Tan,
        args: vec![x],
    });
    let tb = compile_gpu_module(&tan_m, &BackendLimits::default(), &CompileOptions::default())
        .expect("tan compiles");
    assert!(!tb.shaders.wgsl.contains("slime_fx_shr_s(num, 10u)"));
    assert!(!tb.shaders.spirv_words.is_empty());

    let rsqrt_m = compute_unary_f32("m01_rsqrt", |x| GpuExpr::Math {
        func: GpuMathFn::InverseSqrt,
        args: vec![x],
    });
    let rb = compile_gpu_module(&rsqrt_m, &BackendLimits::default(), &CompileOptions::default())
        .expect("rsqrt compiles");
    assert!(rb.shaders.wgsl.contains("slime_tr_rsqrt_bsearch"));

    let pow_m = compute_unary_f32("m01_pow", |x| GpuExpr::Math {
        func: GpuMathFn::Pow,
        args: vec![x.clone(), x],
    });
    let pb = compile_gpu_module(&pow_m, &BackendLimits::default(), &CompileOptions::default())
        .expect("pow compiles");
    assert!(pb.shaders.wgsl.contains("slime_fx_log2_val_pow"));
    assert!(!pb.shaders.wgsl.contains("SLIME_FX_INV_C"));
    assert!(!pb.shaders.wgsl.contains("slime_fx_ln_m_frac"));
    assert!(!pb.shaders.spirv_words.is_empty());

    let hypot_m = compute_unary_f32("m01_hypot", |x| GpuExpr::Math {
        func: GpuMathFn::Hypot,
        args: vec![x.clone(), x],
    });
    let hb = compile_gpu_module(&hypot_m, &BackendLimits::default(), &CompileOptions::default())
        .expect("hypot compiles");
    assert!(!hb.shaders.wgsl.contains("slime_tr_hypot_bsearch"));
    assert!(!hb.shaders.wgsl.contains("slime_tr_hypot_subnormal"));
    assert!(!hb.shaders.spirv_words.is_empty());
}
