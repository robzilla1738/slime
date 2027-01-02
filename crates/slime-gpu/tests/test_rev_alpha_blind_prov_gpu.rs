//! Blind adversarial tests authored by `rev-alpha` prior to reading
//! author tests or the `helium2-prov-gpu` diff.

use std::collections::HashSet;

use slime_gpu::{
    emit_ptx, emit_ray_query_shader, validate_ptx_text, GpuAddressSpace, GpuAtomicOp,
    GpuBinaryOp, GpuBuiltin, GpuExpr, GpuFunction, GpuGlobalVar, GpuIoBinding, GpuLiteral,
    GpuMathFn, GpuModule, GpuParam, GpuPlace, GpuReturn, GpuScalar, GpuStage, GpuStmt, GpuType,
    GpuVecSize, RayQueryFlags, RayQueryShaderSpec, RayQueryTarget,
};

fn empty_compute_module(name: &str, wg: [u32; 3], body: Vec<GpuStmt>) -> GpuModule {
    let mut m = GpuModule::new(name);
    m.add_function(GpuFunction {
        name: "main".to_string(),
        params: vec![GpuParam {
            mutable: false,
            name: "gid".to_string(),
            ty: GpuType::vec3u(),
            binding: Some(GpuIoBinding::Builtin(GpuBuiltin::GlobalInvocationId)),
        }],
        ret: GpuReturn {
            ty: GpuType::Unit,
            binding: None,
        },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some(wg),
        body,
    });
    m
}

/// Lightweight PTX register/label/brace sanity checker (no `ptxas` on macOS).
fn assert_ptx_well_formed(ptx: &str, expected_entries: &[&str]) {
    validate_ptx_text(ptx, expected_entries)
        .expect("validate_ptx_text should accept emitted PTX");

    let mut depth = 0i32;
    let mut declared_regs = HashSet::new();
    let mut labels = HashSet::new();
    let mut branch_targets = Vec::new();
    let mut in_entry = false;

    for raw in ptx.lines() {
        let line = raw.split("//").next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with(".visible .entry ") {
            declared_regs.clear();
            labels.clear();
            branch_targets.clear();
            in_entry = true;
        }
        for ch in line.chars() {
            if ch == '{' {
                depth += 1;
            } else if ch == '}' {
                depth -= 1;
                assert!(depth >= 0, "unbalanced '}}' in PTX:\n{ptx}");
                if depth == 0 && in_entry {
                    for target in &branch_targets {
                        assert!(
                            labels.contains(target),
                            "branch target `{target}` missing in PTX:\n{ptx}"
                        );
                    }
                    in_entry = false;
                }
            }
        }
        if in_entry {
            if line.starts_with(".reg ") {
                if let Some(after_ty) = line.rsplit_once(' ') {
                    let reg = after_ty.1.trim_end_matches(';');
                    // Handles both `%r0` and `%r<16>` style declarations.
                    if let Some((prefix, _)) = reg.split_once('<') {
                        declared_regs.insert(prefix.to_string());
                    } else {
                        declared_regs.insert(reg.to_string());
                    }
                }
                continue;
            }
            if line.ends_with(':') && !line.contains(' ') {
                let lbl = line.trim_end_matches(':').to_string();
                assert!(labels.insert(lbl.clone()), "duplicate label `{lbl}`:\n{ptx}");
                continue;
            }
            if let Some(rest) = line.split("bra ").nth(1) {
                let target = rest.trim().trim_end_matches(';').trim();
                branch_targets.push(target.to_string());
            }
        }
        for forbidden in [
            "div.f16",
            "div.rn.f16",
            "atom.global.sub.f32",
            "atom.shared.sub.f32",
            "pow.f32",
            "pow.approx.f32",
            "tan.f32",
            "tan.approx.f32",
            "exp.f32",
            "log.f32",
            "asin.f32",
            "acos.f32",
            "atan.f32",
        ] {
            assert!(
                !line.contains(forbidden),
                "invalid PTX instruction `{forbidden}` in line `{line}`:\n{ptx}"
            );
        }
    }
    assert_eq!(depth, 0, "unclosed '{{' in PTX:\n{ptx}");
}

#[test]
fn blind_ptx_target_and_entry_validation() {
    let m = empty_compute_module("t", [1, 1, 1], vec![]);
    for bad in ["", "sm_8", "sm_8000", "sm_80b", "ptx_80", "sm_xx"] {
        assert!(
            emit_ptx(&m, bad).is_err(),
            "expected invalid SM target `{bad}` to fail"
        );
    }
    for ok in ["sm_80", "sm_90a"] {
        let ptx = emit_ptx(&m, ok).expect("valid SM target");
        assert!(ptx.contains(&format!(".target {ok}")));
        assert_ptx_well_formed(&ptx, &["main"]);
    }

    let empty = GpuModule::new("no_compute");
    assert!(emit_ptx(&empty, "sm_80").is_err());
}

#[test]
fn blind_ptx_f16_vector_storage_and_std140_reject() {
    let mut m = GpuModule::new("f16_vec_rw");
    let vec2_f16 = GpuType::Vector {
        size: GpuVecSize::Bi,
        scalar: GpuScalar::F16,
    };
    let vec3_f16 = GpuType::Vector {
        size: GpuVecSize::Tri,
        scalar: GpuScalar::F16,
    };
    let vec4_f16 = GpuType::Vector {
        size: GpuVecSize::Quad,
        scalar: GpuScalar::F16,
    };
    let g2 = m.add_global(GpuGlobalVar {
        name: "b2".to_string(),
        group: 0,
        binding: 0,
        space: GpuAddressSpace::StorageReadWrite,
        ty: GpuType::runtime_array(vec2_f16.clone()),
        source_table: None,
        source_column: None,
    });
    let g3 = m.add_global(GpuGlobalVar {
        name: "b3".to_string(),
        group: 0,
        binding: 1,
        space: GpuAddressSpace::StorageReadWrite,
        ty: GpuType::runtime_array(vec3_f16.clone()),
        source_table: None,
        source_column: None,
    });
    let g4 = m.add_global(GpuGlobalVar {
        name: "b4".to_string(),
        group: 0,
        binding: 2,
        space: GpuAddressSpace::StorageReadWrite,
        ty: GpuType::runtime_array(vec4_f16.clone()),
        source_table: None,
        source_column: None,
    });
    let idx = GpuExpr::Swizzle {
        base: Box::new(GpuExpr::Param(0)),
        components: vec![0],
    };
    m.add_function(GpuFunction {
        name: "copy_f16_vecs".to_string(),
        params: vec![GpuParam {
            mutable: false,
            name: "gid".to_string(),
            ty: GpuType::vec3u(),
            binding: Some(GpuIoBinding::Builtin(GpuBuiltin::GlobalInvocationId)),
        }],
        ret: GpuReturn {
            ty: GpuType::Unit,
            binding: None,
        },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([64, 1, 1]),
        body: vec![
            GpuStmt::Let {
                id: 1,
                name: "v2".to_string(),
                ty: vec2_f16,
                init: GpuExpr::Index {
                    base: Box::new(GpuExpr::Global(g2)),
                    index: Box::new(idx.clone()),
                },
                mutable: false,
            },
            GpuStmt::Assign {
                target: GpuPlace::global(g2).index(idx.clone()),
                value: GpuExpr::Local(1),
            },
            GpuStmt::Let {
                id: 2,
                name: "v3".to_string(),
                ty: vec3_f16,
                init: GpuExpr::Index {
                    base: Box::new(GpuExpr::Global(g3)),
                    index: Box::new(idx.clone()),
                },
                mutable: false,
            },
            GpuStmt::Assign {
                target: GpuPlace::global(g3).index(idx.clone()),
                value: GpuExpr::Local(2),
            },
            GpuStmt::Let {
                id: 3,
                name: "v4".to_string(),
                ty: vec4_f16,
                init: GpuExpr::Index {
                    base: Box::new(GpuExpr::Global(g4)),
                    index: Box::new(idx.clone()),
                },
                mutable: false,
            },
            GpuStmt::Assign {
                target: GpuPlace::global(g4).index(idx),
                value: GpuExpr::Local(3),
            },
        ],
    });
    let ptx = emit_ptx(&m, "sm_80").expect("std430 f16 vector arrays must emit");
    assert_ptx_well_formed(&ptx, &["copy_f16_vecs"]);
    assert!(
        ptx.contains("ld.global") && ptx.contains("st.global"),
        "expected global loads and stores for f16 vectors:\n{ptx}"
    );
    // In Std430, vec2<f16> stride = 4, vec3<f16> stride = 8 (aligned to 4*2), vec4<f16> stride = 8.
    assert!(
        ptx.contains("mul.wide.u32") && ptx.contains(", 8;"),
        "expected 8-byte stride for vec3<f16>/vec4<f16> in std430 PTX:\n{ptx}"
    );
    assert!(
        !ptx.contains(", 6;"),
        "vec3<f16> std430 array stride must NOT be 6 (must round up to align=8):\n{ptx}"
    );

    // Uniform (Std140) f16 vector array/global must be rejected explicitly.
    let mut u = GpuModule::new("f16_uniform_reject");
    let ug = u.add_global(GpuGlobalVar {
        name: "u_f16".to_string(),
        group: 0,
        binding: 0,
        space: GpuAddressSpace::Uniform,
        ty: GpuType::Vector {
            size: GpuVecSize::Quad,
            scalar: GpuScalar::F16,
        },
        source_table: None,
        source_column: None,
    });
    u.add_function(GpuFunction {
        name: "read_u".to_string(),
        params: vec![],
        ret: GpuReturn {
            ty: GpuType::Unit,
            binding: None,
        },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([1, 1, 1]),
        body: vec![GpuStmt::Let {
            id: 1,
            name: "x".to_string(),
            ty: GpuType::Vector {
                size: GpuVecSize::Quad,
                scalar: GpuScalar::F16,
            },
            init: GpuExpr::Global(ug),
            mutable: false,
        }],
    });
    assert!(
        emit_ptx(&u, "sm_80").is_err(),
        "expected std140 uniform f16 vector to be rejected"
    );
}

#[test]
fn blind_ptx_f16_div_and_f32_atomic_sub() {
    let mut m = GpuModule::new("f16_div_atom_sub");
    let buf_f16 = m.add_global(GpuGlobalVar {
        name: "hf".to_string(),
        group: 0,
        binding: 0,
        space: GpuAddressSpace::StorageReadWrite,
        ty: GpuType::runtime_array(GpuType::f16()),
        source_table: None,
        source_column: None,
    });
    let buf_af32 = m.add_global(GpuGlobalVar {
        name: "af".to_string(),
        group: 0,
        binding: 1,
        space: GpuAddressSpace::StorageReadWrite,
        ty: GpuType::runtime_array(GpuType::Atomic(GpuScalar::F32)),
        source_table: None,
        source_column: None,
    });
    let buf_out = m.add_global(GpuGlobalVar {
        name: "outf".to_string(),
        group: 0,
        binding: 2,
        space: GpuAddressSpace::StorageReadWrite,
        ty: GpuType::runtime_array(GpuType::f32()),
        source_table: None,
        source_column: None,
    });
    m.add_function(GpuFunction {
        name: "k".to_string(),
        params: vec![],
        ret: GpuReturn {
            ty: GpuType::Unit,
            binding: None,
        },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([1, 1, 1]),
        body: vec![
            GpuStmt::Let {
                id: 1,
                name: "a".to_string(),
                ty: GpuType::f16(),
                init: GpuExpr::Index {
                    base: Box::new(GpuExpr::Global(buf_f16)),
                    index: Box::new(GpuExpr::Literal(GpuLiteral::U32(0))),
                },
                mutable: false,
            },
            GpuStmt::Let {
                id: 2,
                name: "b".to_string(),
                ty: GpuType::f16(),
                init: GpuExpr::Index {
                    base: Box::new(GpuExpr::Global(buf_f16)),
                    index: Box::new(GpuExpr::Literal(GpuLiteral::U32(1))),
                },
                mutable: false,
            },
            GpuStmt::Assign {
                target: GpuPlace::global(buf_f16).index(GpuExpr::Literal(GpuLiteral::U32(2))),
                value: GpuExpr::Binary {
                    op: GpuBinaryOp::Div,
                    lhs: Box::new(GpuExpr::Local(1)),
                    rhs: Box::new(GpuExpr::Local(2)),
                },
            },
            GpuStmt::Let {
                id: 3,
                name: "prev".to_string(),
                ty: GpuType::f32(),
                init: GpuExpr::Literal(GpuLiteral::F32(0.0)),
                mutable: true,
            },
            GpuStmt::Atomic {
                target: GpuPlace::global(buf_af32).index(GpuExpr::Literal(GpuLiteral::U32(0))),
                op: GpuAtomicOp::Sub,
                value: GpuExpr::Literal(GpuLiteral::F32(2.5)),
                compare: None,
                result_local: Some(3),
            },
            GpuStmt::Assign {
                target: GpuPlace::global(buf_out).index(GpuExpr::Literal(GpuLiteral::U32(0))),
                value: GpuExpr::Local(3),
            },
        ],
    });
    let ptx = emit_ptx(&m, "sm_80").expect("f16 div and f32 atomic sub should emit");
    assert_ptx_well_formed(&ptx, &["k"]);
    assert!(
        ptx.contains("cvt.f32.f16") && ptx.contains("cvt.rn.f16.f32"),
        "f16 div must promote to f32 and round back to f16:\n{ptx}"
    );
    assert!(
        ptx.contains("neg.f32") && ptx.contains("atom.global.add.f32"),
        "f32 atomic Sub must negate operand and use atom.global.add.f32:\n{ptx}"
    );
}

#[test]
fn blind_ptx_math_intrinsics_and_unsupported_reject() {
    let mut m = GpuModule::new("math_all");
    let buf = m.add_global(GpuGlobalVar {
        name: "buf".to_string(),
        group: 0,
        binding: 0,
        space: GpuAddressSpace::StorageReadWrite,
        ty: GpuType::runtime_array(GpuType::f32()),
        source_table: None,
        source_column: None,
    });
    let buf_h = m.add_global(GpuGlobalVar {
        name: "buf_h".to_string(),
        group: 0,
        binding: 1,
        space: GpuAddressSpace::StorageReadWrite,
        ty: GpuType::runtime_array(GpuType::f16()),
        source_table: None,
        source_column: None,
    });
    let load = |i: u32| GpuExpr::Index {
        base: Box::new(GpuExpr::Global(buf)),
        index: Box::new(GpuExpr::Literal(GpuLiteral::U32(i))),
    };
    let mut body = vec![
        GpuStmt::Let {
            id: 1,
            name: "x".to_string(),
            ty: GpuType::f32(),
            init: load(0),
            mutable: false,
        },
        GpuStmt::Let {
            id: 2,
            name: "y".to_string(),
            ty: GpuType::f32(),
            init: load(1),
            mutable: false,
        },
        GpuStmt::Let {
            id: 3,
            name: "z".to_string(),
            ty: GpuType::f32(),
            init: load(2),
            mutable: false,
        },
        GpuStmt::Let {
            id: 4,
            name: "hx".to_string(),
            ty: GpuType::f16(),
            init: GpuExpr::Index {
                base: Box::new(GpuExpr::Global(buf_h)),
                index: Box::new(GpuExpr::Literal(GpuLiteral::U32(0))),
            },
            mutable: false,
        },
    ];
    let ops: Vec<(GpuMathFn, Vec<GpuExpr>)> = vec![
        (GpuMathFn::Sqrt, vec![GpuExpr::Local(1)]),
        (
            GpuMathFn::Fma,
            vec![GpuExpr::Local(1), GpuExpr::Local(2), GpuExpr::Local(3)],
        ),
        (GpuMathFn::Min, vec![GpuExpr::Local(1), GpuExpr::Local(2)]),
        (GpuMathFn::Max, vec![GpuExpr::Local(1), GpuExpr::Local(2)]),
        (GpuMathFn::Abs, vec![GpuExpr::Local(1)]),
        (GpuMathFn::Sin, vec![GpuExpr::Local(1)]),
        (GpuMathFn::Cos, vec![GpuExpr::Local(1)]),
        (GpuMathFn::Tan, vec![GpuExpr::Local(1)]),
        (GpuMathFn::Exp2, vec![GpuExpr::Local(1)]),
        (GpuMathFn::Log2, vec![GpuExpr::Local(1)]),
        (GpuMathFn::Exp, vec![GpuExpr::Local(1)]),
        (GpuMathFn::Log, vec![GpuExpr::Local(1)]),
        (GpuMathFn::Pow, vec![GpuExpr::Local(1), GpuExpr::Local(2)]),
        (GpuMathFn::DivRn, vec![GpuExpr::Local(1), GpuExpr::Local(2)]),
    ];
    for (slot, (func, args)) in ops.into_iter().enumerate() {
        body.push(GpuStmt::Assign {
            target: GpuPlace::global(buf).index(GpuExpr::Literal(GpuLiteral::U32(slot as u32 + 3))),
            value: GpuExpr::Math { func, args },
        });
    }
    // Also exercise f16-promoted math (sqrt, sin, tan).
    for (slot, func) in [GpuMathFn::Sqrt, GpuMathFn::Sin, GpuMathFn::Tan]
        .into_iter()
        .enumerate()
    {
        body.push(GpuStmt::Assign {
            target: GpuPlace::global(buf_h).index(GpuExpr::Literal(GpuLiteral::U32(slot as u32 + 1))),
            value: GpuExpr::Math {
                func,
                args: vec![GpuExpr::Local(4)],
            },
        });
    }
    m.add_function(GpuFunction {
        name: "math_k".to_string(),
        params: vec![],
        ret: GpuReturn {
            ty: GpuType::Unit,
            binding: None,
        },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([32, 1, 1]),
        body,
    });
    let ptx = emit_ptx(&m, "sm_80").expect("all listed PTX math intrinsics must emit");
    assert_ptx_well_formed(&ptx, &["math_k"]);
    assert!(ptx.contains("sin.approx.f32") && ptx.contains("cos.approx.f32"));
    assert!(ptx.contains("ex2.approx.f32") && ptx.contains("lg2.approx.f32"));
    assert!(ptx.contains("fma.rn.f32") && ptx.contains("sqrt."));
    assert!(
        ptx.contains("div.rn.f32") || ptx.contains("rcp.rn.f32"),
        "DivRn must emit div.rn.f32 or rcp.rn.f32:\n{ptx}"
    );

    // Unsupported transcendental (Asin) must fail explicitly, never emit bogus PTX.
    let mut bad = GpuModule::new("math_asin");
    let bb = bad.add_global(GpuGlobalVar {
        name: "buf".to_string(),
        group: 0,
        binding: 0,
        space: GpuAddressSpace::StorageReadWrite,
        ty: GpuType::runtime_array(GpuType::f32()),
        source_table: None,
        source_column: None,
    });
    bad.add_function(GpuFunction {
        name: "bad_asin".to_string(),
        params: vec![],
        ret: GpuReturn {
            ty: GpuType::Unit,
            binding: None,
        },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([1, 1, 1]),
        body: vec![GpuStmt::Assign {
            target: GpuPlace::global(bb).index(GpuExpr::Literal(GpuLiteral::U32(0))),
            value: GpuExpr::Math {
                func: GpuMathFn::Asin,
                args: vec![GpuExpr::Literal(GpuLiteral::F32(0.5))],
            },
        }],
    });
    assert!(
        emit_ptx(&bad, "sm_80").is_err(),
        "Asin should return Unsupported error rather than silently miscompiling"
    );
}

#[test]
fn blind_ptx_forbid_unsafe_source_check() {
    let ws_toml = include_str!("../../../Cargo.toml");
    let pkg_toml = include_str!("../Cargo.toml");
    assert!(
        ws_toml.contains("unsafe_code = \"forbid\""),
        "workspace Cargo.toml must retain unsafe_code = \"forbid\""
    );
    assert!(
        pkg_toml.contains("[lints]") && pkg_toml.contains("workspace = true"),
        "crates/slime-gpu/Cargo.toml must inherit workspace lints"
    );
}

#[test]
fn blind_dxr_hlsl_flags_and_contract() {
    let cases = [
        (RayQueryFlags::NONE, vec!["RAY_FLAG_NONE"], vec!["RAY_FLAG_CULL_"]),
        (
            RayQueryFlags::TERMINATE_ON_FIRST_HIT,
            vec!["RAY_FLAG_ACCEPT_FIRST_HIT_AND_END_SEARCH"],
            vec!["RAY_FLAG_CULL_"],
        ),
        (
            RayQueryFlags::CULL_BACK_FACES,
            vec!["RAY_FLAG_CULL_BACK_FACING_TRIANGLES"],
            vec!["RAY_FLAG_CULL_FRONT_FACING_TRIANGLES"],
        ),
        (
            RayQueryFlags::CULL_FRONT_FACES,
            vec!["RAY_FLAG_CULL_FRONT_FACING_TRIANGLES"],
            vec!["RAY_FLAG_CULL_BACK_FACING_TRIANGLES"],
        ),
        (
            RayQueryFlags::TERMINATE_ON_FIRST_HIT
                .union(RayQueryFlags::CULL_BACK_FACES),
            vec![
                "RAY_FLAG_ACCEPT_FIRST_HIT_AND_END_SEARCH",
                "RAY_FLAG_CULL_BACK_FACING_TRIANGLES",
                "|",
            ],
            vec!["RAY_FLAG_NONE"],
        ),
    ];
    for (flags, must_have, must_not_have) in cases {
        let spec = RayQueryShaderSpec {
            entry_point: "trace_dxr".to_string(),
            workgroup_size: 128,
            flags,
        };
        let art = emit_ray_query_shader(&spec, RayQueryTarget::D3d12DxrHlsl, None)
            .expect("DXR HLSL emission should succeed");
        assert_eq!(art.target, RayQueryTarget::D3d12DxrHlsl);
        assert!(art.msl.is_none());
        assert!(art.spirv.is_none());
        assert!(art.wgsl.is_none());
        assert!(art.fallback.is_none());
        let hlsl = art.hlsl.expect("hlsl output must be Some");
        for needle in [
            "RayQuery<",
            "TraceRayInline",
            "Proceed()",
            "CommittedStatus()",
            "COMMITTED_TRIANGLE_HIT",
            "CommittedTriangleBarycentrics()",
            "CommittedRayT()",
            "CommittedInstanceID()",
            "CommittedPrimitiveIndex()",
            "[numthreads(128, 1, 1)]",
            "void trace_dxr(",
        ] {
            assert!(
                hlsl.contains(needle),
                "missing `{needle}` in DXR HLSL for flags {flags:?}:\n{hlsl}"
            );
        }
        let rq_line = hlsl
            .lines()
            .find(|l| l.trim_start().starts_with("RayQuery<"))
            .expect("must emit RayQuery<...> declaration");
        for needle in must_have {
            assert!(
                rq_line.contains(needle),
                "missing flag `{needle}` in `{rq_line}` for flags {flags:?}:\n{hlsl}"
            );
        }
        for bad in must_not_have {
            assert!(
                !rq_line.contains(bad),
                "unexpected token `{bad}` in `{rq_line}` for flags {flags:?}:\n{hlsl}"
            );
        }
    }

    // Invalid specs rejected.
    for bad in [
        RayQueryShaderSpec {
            entry_point: String::new(),
            workgroup_size: 64,
            flags: RayQueryFlags::NONE,
        },
        RayQueryShaderSpec {
            entry_point: "bad-ident".to_string(),
            workgroup_size: 64,
            flags: RayQueryFlags::NONE,
        },
        RayQueryShaderSpec {
            entry_point: "1bad".to_string(),
            workgroup_size: 64,
            flags: RayQueryFlags::NONE,
        },
        RayQueryShaderSpec {
            entry_point: "ok".to_string(),
            workgroup_size: 0,
            flags: RayQueryFlags::NONE,
        },
        RayQueryShaderSpec {
            entry_point: "ok".to_string(),
            workgroup_size: 1025,
            flags: RayQueryFlags::NONE,
        },
    ] {
        assert!(
            emit_ray_query_shader(&bad, RayQueryTarget::D3d12DxrHlsl, None).is_err(),
            "expected invalid spec {bad:?} to be rejected"
        );
    }

    // Unknown flag bits should fail closed rather than silently dropping flags.
    let unknown_flag = RayQueryShaderSpec {
        entry_point: "trace_dxr".to_string(),
        workgroup_size: 64,
        flags: RayQueryFlags(1 << 10),
    };
    assert!(
        emit_ray_query_shader(&unknown_flag, RayQueryTarget::D3d12DxrHlsl, None).is_err(),
        "unknown ray query flag bits must not be silently dropped"
    );
}

#[test]
fn blind_d3d12_probe_matches_runtime_capabilities() {
    let d3d = include_str!("../../../runtime/slime-rt-gpu/slime_gpu_d3d12.c");
    // If D3D12 advertises storage_textures, dispatch must accept texture bindings (max_texs > 0).
    if d3d.contains("\\\"storage_textures\\\"") {
        assert!(
            !d3d.contains("slime_gpu_fill_dispatch(in, SLIME_GPU_MAX_QUEUES, 16, 0, &d)")
                && !d3d.contains("slime_gpu_parse_dispatch(line + strlen(cmd), SLIME_GPU_MAX_QUEUES, 16, 0, &d)"),
            "D3D12 advertises storage_textures while passing max_texs=0 in dispatch"
        );
    }
    // If D3D12 advertises SM 6.0+ / 6.5+ features, compute compile must not be hardcoded to FXC cs_5_0.
    let claims_sm6 = d3d.contains("\\\"subgroups\\\"")
        || d3d.contains("\\\"int64\\\"")
        || d3d.contains("\\\"ray_query\\\"");
    if claims_sm6 {
        assert!(
            !d3d.contains("compile_hlsl(hlsl, slen, entry, \"cs_5_0\")"),
            "D3D12 advertises subgroups/int64/ray_query while hardcoding FXC cs_5_0"
        );
    }
    // Multi-queue idle must drain all compute queues, not only g_queues[0].
    if let Some(idle_line) = d3d.lines().find(|l| l.starts_with("static void d3d_idle(void)")) {
        assert!(
            idle_line.contains("SLIME_GPU_MAX_QUEUES") || idle_line.contains("g_queues[1]"),
            "d3d_idle must wait on all SLIME_GPU_MAX_QUEUES compute queues: {idle_line}"
        );
    }
}

#[test]
fn blind_vulkan_math_mode_not_silent_noop() {
    let vk = include_str!("../../../runtime/slime-rt-gpu/slime_gpu_vulkan.c");
    let refs = vk.matches("g_math_mode").count();
    let writes_only = vk.lines().filter(|l| l.contains("g_math_mode")).all(|l| {
        l.contains("static int")
            || l.contains("&g_math_mode")
            || l.contains("g_math_mode = 0")
    });
    assert!(
        refs > 0 && !writes_only,
        "Vulkan g_math_mode is only written/reset and never read (silent no-op MATH_MODE)"
    );
}
