//! Independent adversarial review tests for M01 PR B (PR #199).

use slime_gpu::{
    compile_gpu_module, BackendLimits, CompileOptions, GpuAddressSpace, GpuBuiltin, GpuExpr,
    GpuFunction, GpuGlobalVar, GpuIoBinding, GpuMathFn, GpuModule, GpuParam, GpuPlace, GpuReturn,
    GpuScalar, GpuStage, GpuStmt, GpuType, GpuVecSize,
};

fn compute_f32_module(
    name: &str,
    arity: usize,
    build: impl FnOnce(Vec<GpuExpr>) -> GpuExpr,
) -> GpuModule {
    let mut m = GpuModule::new(name);
    let mut inputs = Vec::new();
    for idx in 0..arity {
        inputs.push(m.add_global(GpuGlobalVar {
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
    let args = inputs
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
        body: vec![GpuStmt::Assign {
            target: GpuPlace::global(out).index(gid_x),
            value: build(args),
        }],
    });
    m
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

fn strip_wgsl_comments(src: &str) -> String {
    src.lines()
        .map(|line| line.split("//").next().unwrap_or(""))
        .collect::<Vec<_>>()
        .join("\n")
}

fn contains_word(haystack: &str, needle: &str) -> bool {
    let is_word = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    let bytes = haystack.as_bytes();
    let nb = needle.as_bytes();
    let mut i = 0usize;
    while i + nb.len() <= bytes.len() {
        if &bytes[i..i + nb.len()] == nb {
            let left_ok = i == 0 || !is_word(bytes[i - 1]);
            let right_ok = i + nb.len() == bytes.len() || !is_word(bytes[i + nb.len()]);
            if left_ok && right_ok {
                return true;
            }
        }
        i += 1;
    }
    false
}

fn count_spirv_fp_arith(words: &[u32]) -> usize {
    let mut pos = 5usize;
    let mut count = 0usize;
    while pos < words.len() {
        let len = (words[pos] >> 16) as usize;
        let op = words[pos] & 0xffff;
        if len == 0 || pos + len > words.len() {
            break;
        }
        // OpFAdd=129, OpFSub=131, OpFMul=133, OpFDiv=136
        if matches!(op, 129 | 131 | 133 | 136) {
            count += 1;
        }
        pos += len;
    }
    count
}

#[test]
fn transcendentals_exact_wgsl_has_no_f64_u64_i64_or_fast_math() {
    let wgsl = include_str!("../src/exact/wgsl/transcendentals_exact.wgsl");
    let code = strip_wgsl_comments(wgsl);
    for kw in ["f64", "u64", "i64"] {
        assert!(
            !contains_word(&code, kw),
            "forbidden WGSL scalar type keyword `{kw}` in transcendentals_exact.wgsl code"
        );
    }
    for forbidden in ["enable f16", "slime_fx_atan_unit("] {
        assert!(
            !code.contains(forbidden),
            "forbidden token `{forbidden}` in transcendentals_exact.wgsl code"
        );
    }
    assert!(code.contains("fn slime_fx_log2_val_pow("));
    assert!(!code.contains("fn slime_tr_hypot_bsearch("));
    assert!(!code.contains("fn slime_tr_hypot_subnormal("));
    assert!(code.contains("const SLIME_FX_INV_C: array<vec2<u32>, 64>"));
    assert!(code.contains("rmag.y > 0x19999999u"));
    assert!(code.contains("err = (0x180u << u32(l_sh)) + 0x400u"));
}

#[test]
fn all_prb_transcendentals_emit_cleanly_with_no_fast_math_and_no_dead_helpers() {
    type Case<'a> = (&'a str, usize, GpuMathFn, &'a [&'a str], &'a [&'a str]);
    let cases: &[Case<'_>] = &[
        (
            "log",
            1,
            GpuMathFn::Log,
            &["slime_fx_ln_m_frac", "SLIME_FX_INV_C"],
            &["slime_fx_div_checked", "slime_fx_ln_m("],
        ),
        (
            "log2",
            1,
            GpuMathFn::Log2,
            &["slime_fx_ln_m_frac", "SLIME_FX_INV_C"],
            &["slime_fx_div_checked", "slime_fx_ln_m("],
        ),
        (
            "pow",
            2,
            GpuMathFn::Pow,
            &["slime_fx_log2_val_pow", "slime_fx_ln_m"],
            &["SLIME_FX_INV_C", "slime_fx_ln_m_frac"],
        ),
        (
            "sin",
            1,
            GpuMathFn::Sin,
            &["slime_fx_reduce_pio2", "429496729u"],
            &["slime_fx_ln_m_frac"],
        ),
        (
            "cos",
            1,
            GpuMathFn::Cos,
            &["slime_fx_reduce_pio2", "429496729u"],
            &["slime_fx_ln_m_frac"],
        ),
        (
            "tan",
            1,
            GpuMathFn::Tan,
            &["slime_fx_reduce_pio2", "429496729u", "8192u"],
            &["slime_fx_shr_s(num, 10u)"],
        ),
        (
            "atan",
            1,
            GpuMathFn::Atan,
            &["slime_fx_atan_ratio"],
            &["slime_fx_atan_unit"],
        ),
        (
            "atan2",
            2,
            GpuMathFn::Atan2,
            &["slime_fx_atan_ratio"],
            &["slime_fx_atan_unit"],
        ),
        (
            "asin",
            1,
            GpuMathFn::Asin,
            &["slime_fx_atan_ratio"],
            &["slime_fx_atan_unit"],
        ),
        (
            "acos",
            1,
            GpuMathFn::Acos,
            &["slime_fx_atan_ratio"],
            &["slime_fx_atan_unit"],
        ),
        (
            "rsqrt",
            1,
            GpuMathFn::InverseSqrt,
            &["slime_tr_rsqrt_bsearch"],
            &["slime_f64_"],
        ),
        (
            "hypot",
            2,
            GpuMathFn::Hypot,
            &["slime_tr_check_hypot_74"],
            &["slime_f64_", "slime_tr_hypot_subnormal", "slime_tr_hypot_bsearch"],
        ),
    ];

    for &(label, arity, func, must_have, must_not_have) in cases {
        let m = compute_f32_module(&format!("m01_prb_rev_{label}"), arity, |args| GpuExpr::Math {
            func,
            args,
        });
        let b = compile_gpu_module(&m, &BackendLimits::default(), &CompileOptions::default())
            .unwrap_or_else(|e| panic!("{label} failed to compile: {e}"));
        let wgsl_code = strip_wgsl_comments(&b.shaders.wgsl);
        for pat in must_have {
            let ok = match *pat {
                "429496729u" => wgsl_code.contains("429496729u") || wgsl_code.contains("0x19999999u"),
                "8192u" => wgsl_code.contains("8192u") || wgsl_code.contains("0x00002000u") || wgsl_code.contains("0x2000u"),
                _ => wgsl_code.contains(pat),
            };
            assert!(ok, "{label}: expected `{pat}` in emitted WGSL");
        }
        for pat in must_not_have {
            assert!(
                !wgsl_code.contains(pat),
                "{label}: unexpected `{pat}` in emitted WGSL"
            );
        }
        assert!(
            !b.shaders.spirv_words.is_empty(),
            "{label}: SPIR-V output empty"
        );
        let fp_ops = count_spirv_fp_arith(&b.shaders.spirv_words);
        let nc = count_spirv_no_contraction(&b.shaders.spirv_words);
        if fp_ops > 0 {
            assert!(
                nc > 0,
                "{label}: exact-mode SPIR-V has {fp_ops} FP arithmetic ops but 0 NoContraction decorations"
            );
            assert!(
                b.shaders.hlsl.contains("precise float"),
                "{label}: exact-mode HLSL missing `precise float`"
            );
        }
        assert!(
            !b.shaders.msl.is_empty() && !b.shaders.msl.contains("fast_math"),
            "{label}: invalid MSL output"
        );
        assert!(!b.shaders.hlsl.is_empty(), "{label}: empty HLSL output");
        if label == "hypot" {
            // `slime_exact_hypot` uses an untrusted `sqrt(a*a+b*b)` seed certified by `slime_tr_check_hypot_74`.
            assert!(
                wgsl_code.contains("slime_tr_check_hypot_74"),
                "hypot must certify any sqrt hint via slime_tr_check_hypot_74"
            );
        } else {
            assert!(
                !b.shaders.msl.contains("metal::precise::sqrt(")
                    && !b.shaders.msl.contains("metal::precise::rsqrt("),
                "{label}: unexpected native precise sqrt/rsqrt in portable exact MSL"
            );
        }
    }
}

#[test]
fn portable_normalize_remains_free_of_native_precise_sqrt_and_f64() {
    let v3 = GpuType::Vector {
        size: GpuVecSize::Tri,
        scalar: GpuScalar::F32,
    };
    let mut m = GpuModule::new("m01_prb_rev_norm3");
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
    let b = compile_gpu_module(&m, &BackendLimits::default(), &CompileOptions::default())
        .expect("norm3 compiles");
    assert!(!b.shaders.msl.contains("metal::precise::sqrt("));
    assert!(b.shaders.wgsl.contains("slime_tr_exact_sqrt_u32"));
    assert!(b.shaders.wgsl.contains("slime_tr_exact_div_u32"));
    assert!(!b.shaders.msl.contains("metal::precise::rsqrt("));
}
