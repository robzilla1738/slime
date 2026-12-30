//! Blind adversarial review tests for M01 exact-mode GPU performance PR #133.

use slime_gpu::{
    compile_gpu_module, BackendLimits, CompileOptions, GpuAddressSpace, GpuBinaryOp, GpuBuiltin,
    GpuExpr, GpuFunction, GpuGlobalVar, GpuIoBinding, GpuLiteral, GpuMathFn, GpuModule, GpuParam,
    GpuPlace, GpuReturn, GpuScalar, GpuStage, GpuType, GpuVecSize,
};

fn unary_or_binary_f32(name: &str, arity: usize, build: impl FnOnce(Vec<GpuExpr>) -> GpuExpr) -> GpuModule {
    let mut m = GpuModule::new(name);
    let mut ins = Vec::new();
    for idx in 0..arity {
        ins.push(m.add_global(GpuGlobalVar {
            name: format!("in{idx}"),
            group: 0,
            binding: idx as u32,
            space: GpuAddressSpace::StorageRead,
            ty: GpuType::runtime_array(GpuType::f32()),
            source_table: None,
            source_column: None,
        }));
    }
    let out = m.add_global(GpuGlobalVar {
        name: "out".into(),
        group: 0,
        binding: arity as u32,
        space: GpuAddressSpace::StorageReadWrite,
        ty: GpuType::runtime_array(GpuType::f32()),
        source_table: None,
        source_column: None,
    });
    let gid_x = GpuExpr::Swizzle {
        base: Box::new(GpuExpr::Param(0)),
        components: vec![0],
    };
    let args = ins
        .into_iter()
        .map(|g| GpuExpr::Index {
            base: Box::new(GpuExpr::Global(g)),
            index: Box::new(gid_x.clone()),
        })
        .collect();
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
        body: vec![slime_gpu::GpuStmt::Assign {
            target: GpuPlace::global(out).index(gid_x),
            value: build(args),
        }],
    });
    m
}

#[test]
fn guarded_tree_preserves_subnormal_and_overflow_rejection_edges() {
    let lit = |v: f32| GpuExpr::Literal(GpuLiteral::F32(v));
    let bin = |op, l, r| GpuExpr::Binary {
        op,
        lhs: Box::new(l),
        rhs: Box::new(r),
    };

    // Negative zero + cancellation boundary with two leaves: must guard or skip safely.
    let sub_cancel = unary_or_binary_f32("sub_cancel", 2, |a| {
        bin(
            GpuBinaryOp::Mul,
            bin(GpuBinaryOp::Sub, a[0].clone(), a[1].clone()),
            lit(2.0),
        )
    });
    let b = compile_gpu_module(&sub_cancel, &BackendLimits::default(), &CompileOptions::default())
        .expect("sub_cancel compiles");
    assert!(b.shaders.wgsl.contains("slime_exact_sub("));
    assert!(b.shaders.wgsl.contains("slime_exact_mul("));
    assert!(!b.shaders.spirv_words.is_empty());

    // Negative literal near smallest normal must not take guarded tree.
    let tiny_const = unary_or_binary_f32("tiny_const", 1, |a| {
        bin(
            GpuBinaryOp::Add,
            bin(GpuBinaryOp::Mul, a[0].clone(), lit(f32::from_bits(0x0080_0000))),
            lit(1.0),
        )
    });
    let tc = compile_gpu_module(&tiny_const, &BackendLimits::default(), &CompileOptions::default())
        .expect("tiny_const compiles");
    assert!(!tc.shaders.wgsl.contains("guarded_arith_value"));

    // Guarded Horner tree with constant near 2^-101 -> min_nz = -125 (edge), must still validate cleanly.
    let edge_const = unary_or_binary_f32("edge_const", 1, |a| {
        bin(
            GpuBinaryOp::Sub,
            bin(GpuBinaryOp::Add, a[0].clone(), lit(f32::from_bits(0x0d80_0000))),
            lit(f32::from_bits(0x0d80_0000)),
        )
    });
    let ec = compile_gpu_module(&edge_const, &BackendLimits::default(), &CompileOptions::default())
        .expect("edge_const compiles");
    assert!(!ec.shaders.spirv_words.is_empty());

    // normalize3 uses pure-u32 helpers in portable mode (zero f64 software engine).
    let mut norm = GpuModule::new("norm3_adv");
    let v3 = GpuType::Vector {
        size: GpuVecSize::Tri,
        scalar: GpuScalar::F32,
    };
    let a = norm.add_global(GpuGlobalVar {
        name: "a".into(),
        group: 0,
        binding: 0,
        space: GpuAddressSpace::StorageRead,
        ty: GpuType::runtime_array(v3.clone()),
        source_table: None,
        source_column: None,
    });
    let out = norm.add_global(GpuGlobalVar {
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
    norm.add_function(GpuFunction {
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
        body: vec![slime_gpu::GpuStmt::Assign {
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
    let nb = compile_gpu_module(&norm, &BackendLimits::default(), &CompileOptions::default())
        .expect("norm3 compiles");
    assert!(
        nb.shaders.wgsl.contains("slime_exact_normalize3_(")
            || nb.shaders.wgsl.contains("slime_exact_normalize3(")
    );
    assert!(!nb.shaders.msl.contains("metal::precise::sqrt("));
}

#[test]
fn hypot_check_74_accepts_only_true_rn_even_boundaries() {
    // Regression guard against the exact mathematical flaw in slime_tr_check_hypot_74:
    // w = q^2 + q with 0 < w_rem < 0.25 * 2^k must round to q, NOT q + 1, and
    // w = q^2 + q with w_rem == 0.25 * 2^k must tie-to-even.
    let wgsl = include_str!("../src/exact/wgsl/transcendentals_exact.wgsl");
    let start = wgsl
        .find("fn slime_tr_check_hypot_74(")
        .expect("slime_tr_check_hypot_74 present");
    let body = &wgsl[start..start + 900];
    // Comparing w_rem against 0 instead of 0x01000000u / 0x04000000u rejects valid q
    // and wrongly accepts q + 1 on (1.0000001192092896, 0.00034526700619608164)
    // and breaks tie-to-even on (0x3fffffff, 0x3a800000).
    assert!(
        body.contains("0x01000000u") || body.contains("0x04000000u"),
        "slime_tr_check_hypot_74 must compare w_rem against quarter-ULP (0x01000000u / 0x04000000u), got:\n{body}"
    );
}
