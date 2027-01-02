//! TDD tests for G06 direct PTX emission gaps:
//! - `f16` vector (`vec2`/`vec3`/`vec4`) arrays, loads, stores, and promoted `f16` division
//! - `f32` atomic sub (`neg.f32` + `atom.{global,shared}.add.f32`)
//! - `f16` & vector math intrinsics (`sqrt`, `fma`, `min`, `max`, `abs`, `sin`, `cos`, `exp2`, `log2`, `div_rn`/`rcp`, `exp`, `log`, `tan`, `pow`)
//! - 16-bit bitcasts (`mov.b16`)

use slime_gpu::{
    emit_ptx, validate_ptx_text, GpuAddressSpace, GpuAtomicOp, GpuBinaryOp, GpuBuiltin,
    GpuErrorKind, GpuExpr, GpuFunction, GpuGlobalId, GpuGlobalVar, GpuIoBinding, GpuLiteral,
    GpuMathFn, GpuModule, GpuParam, GpuPlace, GpuReturn, GpuScalar, GpuStage, GpuStmt, GpuType,
    GpuVecSize,
};

fn gid_param() -> GpuParam {
    GpuParam {
        mutable: false,
        name: "gid".into(),
        ty: GpuType::vec3u(),
        binding: Some(GpuIoBinding::Builtin(GpuBuiltin::GlobalInvocationId)),
    }
}

fn gid_x() -> GpuExpr {
    GpuExpr::Swizzle {
        base: Box::new(GpuExpr::Param(0)),
        components: vec![0],
    }
}

fn storage_buf(name: &str, binding: u32, space: GpuAddressSpace, ty: GpuType) -> GpuGlobalVar {
    GpuGlobalVar {
        name: name.into(),
        group: 0,
        binding,
        space,
        ty,
        source_table: None,
        source_column: None,
    }
}

fn vec_f16(size: GpuVecSize) -> GpuType {
    GpuType::Vector {
        size,
        scalar: GpuScalar::F16,
    }
}

fn compute_mod(name: &str, globals: Vec<GpuGlobalVar>, body: Vec<GpuStmt>) -> GpuModule {
    let mut m = GpuModule::new(name);
    for g in globals {
        m.add_global(g);
    }
    m.add_function(GpuFunction {
        name: name.into(),
        params: vec![gid_param()],
        ret: GpuReturn {
            ty: GpuType::Unit,
            binding: None,
        },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([32, 1, 1]),
        body,
    });
    m
}

#[test]
fn ptx_f16_vector_arrays_load_store_and_div() {
    for (label, size, stride, load_tok, store_tok) in [
        ("vec2", GpuVecSize::Bi, "4", "ld.global.v2.b16", "st.global.v2.b16"),
        ("vec3", GpuVecSize::Tri, "8", "ld.global.b16", "st.global.b16"),
        ("vec4", GpuVecSize::Quad, "8", "ld.global.v4.b16", "st.global.v4.b16"),
    ] {
        let ty = GpuType::runtime_array(vec_f16(size));
        let m = compute_mod(
            &format!("f16_{label}_div"),
            vec![
                storage_buf("a", 0, GpuAddressSpace::StorageRead, ty.clone()),
                storage_buf("b", 1, GpuAddressSpace::StorageRead, ty.clone()),
                storage_buf("out", 2, GpuAddressSpace::StorageReadWrite, ty),
            ],
            vec![GpuStmt::Assign {
                target: GpuPlace::global(GpuGlobalId(2)).index(gid_x()),
                value: GpuExpr::Binary {
                    op: GpuBinaryOp::Div,
                    lhs: Box::new(GpuExpr::Index {
                        base: Box::new(GpuExpr::Global(GpuGlobalId(0))),
                        index: Box::new(gid_x()),
                    }),
                    rhs: Box::new(GpuExpr::Index {
                        base: Box::new(GpuExpr::Global(GpuGlobalId(1))),
                        index: Box::new(gid_x()),
                    }),
                },
            }],
        );
        let ptx = emit_ptx(&m, "sm_80").unwrap_or_else(|e| panic!("{label}: {e}"));
        validate_ptx_text(&ptx, &[&format!("f16_{label}_div")])
            .unwrap_or_else(|e| panic!("{label} validate: {e}\n{ptx}"));
        assert!(ptx.contains(&format!(", {stride};")), "{label} stride {stride} missing:\n{ptx}");
        assert!(ptx.contains(load_tok), "{label} missing `{load_tok}`:\n{ptx}");
        assert!(ptx.contains(store_tok), "{label} missing `{store_tok}`:\n{ptx}");
        assert!(ptx.contains("cvt.f32.f16"), "{label} missing promote:\n{ptx}");
        assert!(ptx.contains("div.rn.f32"), "{label} missing div.rn.f32:\n{ptx}");
        assert!(ptx.contains("cvt.rn.f16.f32"), "{label} missing demote:\n{ptx}");
    }

    // Negative control: std140 uniform f16 vector array must still fail closed.
    let bad = compute_mod(
        "bad_std140_f16v2",
        vec![storage_buf(
            "u",
            0,
            GpuAddressSpace::Uniform,
            GpuType::array(vec_f16(GpuVecSize::Bi), 4),
        ), storage_buf(
            "out",
            1,
            GpuAddressSpace::StorageReadWrite,
            GpuType::runtime_array(vec_f16(GpuVecSize::Bi)),
        )],
        vec![GpuStmt::Assign {
            target: GpuPlace::global(GpuGlobalId(1)).index(gid_x()),
            value: GpuExpr::Index {
                base: Box::new(GpuExpr::Global(GpuGlobalId(0))),
                index: Box::new(gid_x()),
            },
        }],
    );
    assert_eq!(emit_ptx(&bad, "sm_80").expect_err("std140 f16 vec").kind, GpuErrorKind::Unsupported);
}

#[test]
fn ptx_f32_atomic_sub_global_and_shared() {
    let m_global = compute_mod(
        "atom_sub_f32_global",
        vec![storage_buf(
            "acc",
            0,
            GpuAddressSpace::StorageReadWrite,
            GpuType::runtime_array(GpuType::f32()),
        )],
        vec![GpuStmt::Atomic {
            target: GpuPlace::global(GpuGlobalId(0)).index(gid_x()),
            op: GpuAtomicOp::Sub,
            value: GpuExpr::Literal(GpuLiteral::F32(1.25)),
            compare: None,
            result_local: Some(0),
        }],
    );
    let ptx_g = emit_ptx(&m_global, "sm_80").expect("global f32 atomic sub");
    validate_ptx_text(&ptx_g, &["atom_sub_f32_global"]).expect("validate global");
    assert!(ptx_g.contains("neg.f32 "), "{ptx_g}");
    assert!(ptx_g.contains("atom.global.add.f32 "), "{ptx_g}");

    let mut m_shared = GpuModule::new("atom_sub_f32_shared");
    let s = m_shared.add_workgroup_var("sacc", GpuType::array(GpuType::f32(), 32));
    m_shared.add_function(GpuFunction {
        name: "atom_sub_f32_shared".into(),
        params: vec![gid_param()],
        ret: GpuReturn {
            ty: GpuType::Unit,
            binding: None,
        },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([32, 1, 1]),
        body: vec![GpuStmt::Atomic {
            target: GpuPlace::global(s).index(gid_x()),
            op: GpuAtomicOp::Sub,
            value: GpuExpr::Literal(GpuLiteral::F32(0.5)),
            compare: None,
            result_local: Some(0),
        }],
    });
    let ptx_s = emit_ptx(&m_shared, "sm_80").expect("shared f32 atomic sub");
    validate_ptx_text(&ptx_s, &["atom_sub_f32_shared"]).expect("validate shared");
    assert!(ptx_s.contains("neg.f32 "), "{ptx_s}");
    assert!(ptx_s.contains("atom.shared.add.f32 "), "{ptx_s}");
}

#[test]
fn ptx_math_intrinsics_f16_f32_and_vectors() {
    let f16_rt = GpuType::runtime_array(GpuType::f16());
    let f32_rt = GpuType::runtime_array(GpuType::f32());
    let v2_f32_rt = GpuType::runtime_array(GpuType::vec2());
    let half_a = GpuExpr::Index {
        base: Box::new(GpuExpr::Global(GpuGlobalId(0))),
        index: Box::new(gid_x()),
    };
    let half_b = GpuExpr::Literal(GpuLiteral::F16(0x4000)); // 2.0h
    let half_c = GpuExpr::Literal(GpuLiteral::F16(0x3800)); // 0.5h

    let ops: Vec<(&str, GpuMathFn, Vec<GpuExpr>, &str)> = vec![
        ("sqrt", GpuMathFn::Sqrt, vec![half_a.clone()], "sqrt.rn.f32"),
        ("fma", GpuMathFn::Fma, vec![half_a.clone(), half_b.clone(), half_c], "fma.rn.f32"),
        ("min", GpuMathFn::Min, vec![half_a.clone(), half_b.clone()], "min.f32"),
        ("max", GpuMathFn::Max, vec![half_a.clone(), half_b.clone()], "max.f32"),
        ("abs", GpuMathFn::Abs, vec![half_a.clone()], "abs.f32"),
        ("sin", GpuMathFn::Sin, vec![half_a.clone()], "sin.approx.f32"),
        ("cos", GpuMathFn::Cos, vec![half_a.clone()], "cos.approx.f32"),
        ("exp2", GpuMathFn::Exp2, vec![half_a.clone()], "ex2.approx.f32"),
        ("log2", GpuMathFn::Log2, vec![half_a.clone()], "lg2.approx.f32"),
        ("rcp", GpuMathFn::DivRn, vec![GpuExpr::Literal(GpuLiteral::F16(0x3c00)), half_a.clone()], "rcp.rn.f32"),
        ("exp", GpuMathFn::Exp, vec![half_a.clone()], "ex2.approx.f32"),
        ("log", GpuMathFn::Log, vec![half_a.clone()], "lg2.approx.f32"),
        ("tan", GpuMathFn::Tan, vec![half_a.clone()], "div.rn.f32"),
        ("pow", GpuMathFn::Pow, vec![half_a.clone(), half_b], "ex2.approx.f32"),
    ];

    for (label, func, args, expect_op) in ops {
        let m = compute_mod(
            &format!("f16_math_{label}"),
            vec![
                storage_buf("a", 0, GpuAddressSpace::StorageRead, f16_rt.clone()),
                storage_buf("out", 1, GpuAddressSpace::StorageReadWrite, f16_rt.clone()),
            ],
            vec![GpuStmt::Assign {
                target: GpuPlace::global(GpuGlobalId(1)).index(gid_x()),
                value: GpuExpr::Math { func, args },
            }],
        );
        let ptx = emit_ptx(&m, "sm_80").unwrap_or_else(|e| panic!("f16 {label}: {e}"));
        validate_ptx_text(&ptx, &[&format!("f16_math_{label}")])
            .unwrap_or_else(|e| panic!("f16 {label} validate: {e}\n{ptx}"));
        assert!(ptx.contains("cvt.f32.f16"), "f16 {label} missing promote:\n{ptx}");
        assert!(ptx.contains(expect_op), "f16 {label} missing `{expect_op}`:\n{ptx}");
        assert!(ptx.contains("cvt.rn.f16.f32"), "f16 {label} missing demote:\n{ptx}");
    }

    // f32 rcp (1.0 / x) and vec2<f32> sqrt/fma/abs.
    let m_rcp = compute_mod(
        "f32_rcp",
        vec![
            storage_buf("x", 0, GpuAddressSpace::StorageRead, f32_rt.clone()),
            storage_buf("out", 1, GpuAddressSpace::StorageReadWrite, f32_rt),
        ],
        vec![GpuStmt::Assign {
            target: GpuPlace::global(GpuGlobalId(1)).index(gid_x()),
            value: GpuExpr::Math {
                func: GpuMathFn::DivRn,
                args: vec![
                    GpuExpr::Literal(GpuLiteral::F32(1.0)),
                    GpuExpr::Index {
                        base: Box::new(GpuExpr::Global(GpuGlobalId(0))),
                        index: Box::new(gid_x()),
                    },
                ],
            },
        }],
    );
    let ptx_rcp = emit_ptx(&m_rcp, "sm_80").expect("f32 rcp");
    validate_ptx_text(&ptx_rcp, &["f32_rcp"]).expect("validate rcp");
    assert!(ptx_rcp.contains("rcp.rn.f32 "), "{ptx_rcp}");

    let m_vec = compute_mod(
        "v2_sqrt",
        vec![
            storage_buf("x", 0, GpuAddressSpace::StorageRead, v2_f32_rt.clone()),
            storage_buf("out", 1, GpuAddressSpace::StorageReadWrite, v2_f32_rt),
        ],
        vec![GpuStmt::Assign {
            target: GpuPlace::global(GpuGlobalId(1)).index(gid_x()),
            value: GpuExpr::Math {
                func: GpuMathFn::Sqrt,
                args: vec![GpuExpr::Index {
                    base: Box::new(GpuExpr::Global(GpuGlobalId(0))),
                    index: Box::new(gid_x()),
                }],
            },
        }],
    );
    let ptx_vec = emit_ptx(&m_vec, "sm_80").expect("vec2 sqrt");
    validate_ptx_text(&ptx_vec, &["v2_sqrt"]).expect("validate vec2 sqrt");
    assert_eq!(ptx_vec.matches("sqrt.rn.f32 ").count(), 2, "{ptx_vec}");
}

#[test]
fn ptx_16bit_bitcasts_emit_valid_mov_b16() {
    let f16_rt = GpuType::runtime_array(GpuType::f16());
    let u32_rt = GpuType::runtime_array(GpuType::u32());
    let f32_rt = GpuType::runtime_array(GpuType::f32());

    // f16 -> f16
    let m_hh = compute_mod(
        "bc_f16_f16",
        vec![
            storage_buf("in_h", 0, GpuAddressSpace::StorageRead, f16_rt.clone()),
            storage_buf("out_h", 1, GpuAddressSpace::StorageReadWrite, f16_rt.clone()),
        ],
        vec![GpuStmt::Assign {
            target: GpuPlace::global(GpuGlobalId(1)).index(gid_x()),
            value: GpuExpr::Bitcast {
                expr: Box::new(GpuExpr::Index {
                    base: Box::new(GpuExpr::Global(GpuGlobalId(0))),
                    index: Box::new(gid_x()),
                }),
                to: GpuScalar::F16,
            },
        }],
    );
    let ptx_hh = emit_ptx(&m_hh, "sm_80").expect("f16->f16 bitcast");
    validate_ptx_text(&ptx_hh, &["bc_f16_f16"]).expect("validate f16->f16");
    assert!(ptx_hh.contains("mov.b16 "), "{ptx_hh}");

    // f16 -> u32
    let m_hu = compute_mod(
        "bc_f16_u32",
        vec![
            storage_buf("in_h", 0, GpuAddressSpace::StorageRead, f16_rt.clone()),
            storage_buf("out_u", 1, GpuAddressSpace::StorageReadWrite, u32_rt.clone()),
        ],
        vec![GpuStmt::Assign {
            target: GpuPlace::global(GpuGlobalId(1)).index(gid_x()),
            value: GpuExpr::Bitcast {
                expr: Box::new(GpuExpr::Index {
                    base: Box::new(GpuExpr::Global(GpuGlobalId(0))),
                    index: Box::new(gid_x()),
                }),
                to: GpuScalar::U32,
            },
        }],
    );
    let ptx_hu = emit_ptx(&m_hu, "sm_80").expect("f16->u32 bitcast");
    validate_ptx_text(&ptx_hu, &["bc_f16_u32"]).expect("validate f16->u32");
    assert!(ptx_hu.contains("mov.b16 "), "{ptx_hu}");
    assert!(ptx_hu.contains("mov.b32 "), "{ptx_hu}");

    // u32 -> f16 and f32 -> f16
    for (name, in_ty) in [("bc_u32_f16", u32_rt), ("bc_f32_f16", f32_rt)] {
        let m = compute_mod(
            name,
            vec![
                storage_buf("src", 0, GpuAddressSpace::StorageRead, in_ty),
                storage_buf("dst", 1, GpuAddressSpace::StorageReadWrite, f16_rt.clone()),
            ],
            vec![GpuStmt::Assign {
                target: GpuPlace::global(GpuGlobalId(1)).index(gid_x()),
                value: GpuExpr::Bitcast {
                    expr: Box::new(GpuExpr::Index {
                        base: Box::new(GpuExpr::Global(GpuGlobalId(0))),
                        index: Box::new(gid_x()),
                    }),
                    to: GpuScalar::F16,
                },
            }],
        );
        let ptx = emit_ptx(&m, "sm_80").unwrap_or_else(|e| panic!("{name}: {e}"));
        validate_ptx_text(&ptx, &[name]).unwrap_or_else(|e| panic!("{name} validate: {e}\n{ptx}"));
        assert!(ptx.contains("mov.b16 "), "{name}:\n{ptx}");
        assert!(ptx.contains("mov.b32 "), "{name}:\n{ptx}");
    }
}
