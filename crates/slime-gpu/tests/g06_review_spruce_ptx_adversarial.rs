//! Blind adversarial tests for PR #529 (`emit_texture_store`, `emit_matrix_unit_mul_add`, `validate_ptx_text`).

use slime_gpu::{
    emit_ptx, validate_ptx_text, GpuAddressSpace, GpuErrorKind, GpuExpr, GpuFunction, GpuGlobalId,
    GpuGlobalVar, GpuLiteral, GpuModule, GpuPlace, GpuPlaceRoot, GpuReturn, GpuScalar, GpuStage,
    GpuStmt, GpuStorageFormat, GpuTextureKind, GpuType, GpuVecSize,
};

fn compute_module(name: &str, globals: Vec<GpuGlobalVar>, body: Vec<GpuStmt>) -> GpuModule {
    let mut m = GpuModule::new(name);
    for g in globals {
        m.add_global(g);
    }
    m.add_function(GpuFunction {
        name: "main".into(),
        params: Vec::new(),
        ret: GpuReturn { ty: GpuType::Unit, binding: None },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([1, 1, 1]),
        body,
    });
    m
}

fn vec4_lit_f32() -> GpuExpr {
    GpuExpr::VectorCompose {
        size: GpuVecSize::Quad,
        scalar: GpuScalar::F32,
        args: vec![
            GpuExpr::Literal(GpuLiteral::F32(1.0)),
            GpuExpr::Literal(GpuLiteral::F32(0.5)),
            GpuExpr::Literal(GpuLiteral::F32(0.25)),
            GpuExpr::Literal(GpuLiteral::F32(1.0)),
        ],
    }
}

fn vec4_lit_u32() -> GpuExpr {
    GpuExpr::VectorCompose {
        size: GpuVecSize::Quad,
        scalar: GpuScalar::U32,
        args: vec![
            GpuExpr::Literal(GpuLiteral::U32(7)),
            GpuExpr::Literal(GpuLiteral::U32(8)),
            GpuExpr::Literal(GpuLiteral::U32(9)),
            GpuExpr::Literal(GpuLiteral::U32(10)),
        ],
    }
}

fn vec2_lit_u32() -> GpuExpr {
    GpuExpr::VectorCompose {
        size: GpuVecSize::Bi,
        scalar: GpuScalar::U32,
        args: vec![
            GpuExpr::Literal(GpuLiteral::U32(3)),
            GpuExpr::Literal(GpuLiteral::U32(5)),
        ],
    }
}

fn tex_global(name: &str, ty: GpuType) -> GpuGlobalVar {
    GpuGlobalVar {
        name: name.into(),
        group: 0,
        binding: 0,
        space: GpuAddressSpace::Handle,
        ty,
        source_table: None,
        source_column: None,
    }
}

fn buf_global(name: &str, binding: u32, space: GpuAddressSpace, ty: GpuType) -> GpuGlobalVar {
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

fn rt_f32() -> GpuType {
    GpuType::RuntimeArray { elem: Box::new(GpuType::Scalar(GpuScalar::F32)) }
}

fn assert_no_bare_tuple_literals(ptx: &str) {
    for line in ptx.lines() {
        let trimmed = line.trim();
        if !trimmed.starts_with("sust.p.2d") {
            continue;
        }
        let mut rest = trimmed;
        while let Some(open) = rest.find('{') {
            let Some(close) = rest[open + 1..].find('}') else {
                panic!("unclosed tuple in sust instruction: {trimmed}");
            };
            let inside = &rest[open + 1..open + 1 + close];
            for item in inside.split(',') {
                let tok = item.trim();
                assert!(
                    tok.starts_with('%'),
                    "bare literal or non-register `{tok}` inside PTX tuple: {trimmed}"
                );
            }
            rest = &rest[open + 1 + close + 1..];
        }
    }
}

#[test]
fn texture_store_rejects_invalid_targets_and_shapes() {
    let ro = compute_module(
        "tex_ro",
        vec![tex_global(
            "t",
            GpuType::Texture(GpuTextureKind::Storage2d {
                format: GpuStorageFormat::Rgba32Float,
                read: true,
                write: false,
            }),
        )],
        vec![GpuStmt::TextureStore {
            texture: GpuExpr::Global(GpuGlobalId(0)),
            coord: vec2_lit_u32(),
            value: vec4_lit_f32(),
        }],
    );
    assert!(emit_ptx(&ro, "sm_80").is_err(), "read-only storage texture must be rejected");

    for (label, kind) in [
        ("float2d", GpuTextureKind::Float2d),
        ("cube", GpuTextureKind::FloatCube),
        ("depth2d", GpuTextureKind::Depth2d),
    ] {
        let m = compute_module(
            label,
            vec![tex_global("t", GpuType::Texture(kind))],
            vec![GpuStmt::TextureStore {
                texture: GpuExpr::Global(GpuGlobalId(0)),
                coord: vec2_lit_u32(),
                value: vec4_lit_f32(),
            }],
        );
        assert!(emit_ptx(&m, "sm_80").is_err(), "non-storage texture {label} must be rejected");
    }

    let non_global = compute_module(
        "tex_local",
        vec![],
        vec![GpuStmt::TextureStore {
            texture: GpuExpr::Local(0),
            coord: vec2_lit_u32(),
            value: vec4_lit_f32(),
        }],
    );
    assert!(emit_ptx(&non_global, "sm_80").is_err(), "non-global texture handle must be rejected");

    let f16_texel = compute_module(
        "tex_f16",
        vec![tex_global(
            "t",
            GpuType::Texture(GpuTextureKind::Storage2d {
                format: GpuStorageFormat::Rgba32Float,
                read: false,
                write: true,
            }),
        )],
        vec![GpuStmt::TextureStore {
            texture: GpuExpr::Global(GpuGlobalId(0)),
            coord: vec2_lit_u32(),
            value: GpuExpr::VectorCompose {
                size: GpuVecSize::Quad,
                scalar: GpuScalar::F16,
                args: vec![GpuExpr::Literal(GpuLiteral::F16(0x3c00))],
            },
        }],
    );
    assert!(emit_ptx(&f16_texel, "sm_80").is_err(), "f16 texel store must be rejected");

    let lane_mismatch_val = compute_module(
        "tex_vec3_val",
        vec![tex_global(
            "t",
            GpuType::Texture(GpuTextureKind::Storage2d {
                format: GpuStorageFormat::Rgba32Float,
                read: false,
                write: true,
            }),
        )],
        vec![GpuStmt::TextureStore {
            texture: GpuExpr::Global(GpuGlobalId(0)),
            coord: vec2_lit_u32(),
            value: GpuExpr::VectorCompose {
                size: GpuVecSize::Tri,
                scalar: GpuScalar::F32,
                args: vec![GpuExpr::Literal(GpuLiteral::F32(1.0))],
            },
        }],
    );
    assert!(emit_ptx(&lane_mismatch_val, "sm_80").is_err(), "vec3 texel store must be rejected");

    let lane_mismatch_coord = compute_module(
        "tex_vec3_coord",
        vec![tex_global(
            "t",
            GpuType::Texture(GpuTextureKind::Storage2d {
                format: GpuStorageFormat::R32Uint,
                read: false,
                write: true,
            }),
        )],
        vec![GpuStmt::TextureStore {
            texture: GpuExpr::Global(GpuGlobalId(0)),
            coord: GpuExpr::VectorCompose {
                size: GpuVecSize::Tri,
                scalar: GpuScalar::U32,
                args: vec![GpuExpr::Literal(GpuLiteral::U32(1))],
            },
            value: vec4_lit_u32(),
        }],
    );
    assert!(emit_ptx(&lane_mismatch_coord, "sm_80").is_err(), "vec3 coord must be rejected");

    let float_coord = compute_module(
        "tex_f32_coord",
        vec![tex_global(
            "t",
            GpuType::Texture(GpuTextureKind::Storage2d {
                format: GpuStorageFormat::R32Float,
                read: false,
                write: true,
            }),
        )],
        vec![GpuStmt::TextureStore {
            texture: GpuExpr::Global(GpuGlobalId(0)),
            coord: GpuExpr::VectorCompose {
                size: GpuVecSize::Bi,
                scalar: GpuScalar::F32,
                args: vec![GpuExpr::Literal(GpuLiteral::F32(1.0))],
            },
            value: vec4_lit_f32(),
        }],
    );
    assert!(emit_ptx(&float_coord, "sm_80").is_err(), "f32 coord must be rejected");
}

#[test]
fn texture_store_valid_formats_emit_clean_sust() {
    let cases = [
        (GpuStorageFormat::R32Uint, vec4_lit_u32(), "sust.p.2d.b32.zero"),
        (
            GpuStorageFormat::R32Sint,
            GpuExpr::VectorCompose {
                size: GpuVecSize::Quad,
                scalar: GpuScalar::I32,
                args: vec![GpuExpr::Literal(GpuLiteral::I32(-3))],
            },
            "sust.p.2d.b32.zero",
        ),
        (GpuStorageFormat::R32Float, vec4_lit_f32(), "sust.p.2d.b32.zero"),
        (GpuStorageFormat::Rgba8Unorm, vec4_lit_f32(), "sust.p.2d.v4.b32.zero"),
        (GpuStorageFormat::Rgba32Float, vec4_lit_f32(), "sust.p.2d.v4.b32.zero"),
    ];
    for (fmt, value, expected_op) in cases {
        let m = compute_module(
            "tex_ok",
            vec![tex_global(
                "out_tex",
                GpuType::Texture(GpuTextureKind::Storage2d {
                    format: fmt,
                    read: false,
                    write: true,
                }),
            )],
            vec![GpuStmt::TextureStore {
                texture: GpuExpr::Global(GpuGlobalId(0)),
                coord: GpuExpr::VectorCompose {
                    size: GpuVecSize::Bi,
                    scalar: GpuScalar::I32,
                    args: vec![
                        GpuExpr::Literal(GpuLiteral::I32(0)),
                        GpuExpr::Literal(GpuLiteral::I32(1)),
                    ],
                },
                value,
            }],
        );
        let ptx = emit_ptx(&m, "sm_80").expect("valid storage texture store should emit");
        assert!(ptx.contains(expected_op), "format {fmt:?} expected `{expected_op}`, got:\n{ptx}");
        assert_no_bare_tuple_literals(&ptx);
        validate_ptx_text(&ptx, &["main"]).expect("emitted sust PTX must pass validate_ptx_text");
    }
}

#[test]
fn matrix_unit_rejects_bad_dims_types_and_roots() {
    let std_globals = || {
        vec![
            buf_global("a", 0, GpuAddressSpace::StorageRead, rt_f32()),
            buf_global("b", 1, GpuAddressSpace::StorageRead, rt_f32()),
            buf_global("c", 2, GpuAddressSpace::StorageRead, rt_f32()),
            buf_global("d", 3, GpuAddressSpace::StorageReadWrite, rt_f32()),
        ]
    };

    for (m, n, k) in [(0, 4, 4), (4, 0, 4), (4, 4, 0), (33, 4, 4), (4, 33, 4), (4, 4, 33)] {
        let mod_ir = compute_module(
            "mm_bad_dim",
            std_globals(),
            vec![GpuStmt::MatrixUnitMulAdd {
                dst: GpuPlace::global(GpuGlobalId(3)),
                a: GpuPlace::global(GpuGlobalId(0)),
                b: GpuPlace::global(GpuGlobalId(1)),
                c: GpuPlace::global(GpuGlobalId(2)),
                m,
                n,
                k,
            }],
        );
        let err = emit_ptx(&mod_ir, "sm_80").expect_err("bad tile dims must be rejected");
        assert_eq!(err.kind, GpuErrorKind::Validation);
    }

    for (label, bad_ty) in [
        ("u32", GpuType::RuntimeArray { elem: Box::new(GpuType::Scalar(GpuScalar::U32)) }),
        ("f16", GpuType::RuntimeArray { elem: Box::new(GpuType::Scalar(GpuScalar::F16)) }),
        (
            "vec4f32",
            GpuType::RuntimeArray {
                elem: Box::new(GpuType::Vector { size: GpuVecSize::Quad, scalar: GpuScalar::F32 }),
            },
        ),
        ("scalar_f32", GpuType::Scalar(GpuScalar::F32)),
    ] {
        let mut gs = std_globals();
        gs[0].ty = bad_ty;
        let mod_ir = compute_module(
            label,
            gs,
            vec![GpuStmt::MatrixUnitMulAdd {
                dst: GpuPlace::global(GpuGlobalId(3)),
                a: GpuPlace::global(GpuGlobalId(0)),
                b: GpuPlace::global(GpuGlobalId(1)),
                c: GpuPlace::global(GpuGlobalId(2)),
                m: 4,
                n: 4,
                k: 4,
            }],
        );
        assert!(emit_ptx(&mod_ir, "sm_80").is_err(), "non-f32 slice `{label}` must be rejected");
    }

    let non_global = compute_module(
        "mm_local",
        std_globals(),
        vec![GpuStmt::MatrixUnitMulAdd {
            dst: GpuPlace { root: GpuPlaceRoot::Local(0), projections: vec![] },
            a: GpuPlace::global(GpuGlobalId(0)),
            b: GpuPlace::global(GpuGlobalId(1)),
            c: GpuPlace::global(GpuGlobalId(2)),
            m: 4,
            n: 4,
            k: 4,
        }],
    );
    assert!(emit_ptx(&non_global, "sm_80").is_err(), "local dst place must be rejected");
}

#[test]
fn matrix_unit_rejects_readonly_dst() {
    let readonly_dst = compute_module(
        "mm_ro_dst",
        vec![
            buf_global("a", 0, GpuAddressSpace::StorageRead, rt_f32()),
            buf_global("b", 1, GpuAddressSpace::StorageRead, rt_f32()),
            buf_global("c", 2, GpuAddressSpace::StorageRead, rt_f32()),
        ],
        vec![GpuStmt::MatrixUnitMulAdd {
            dst: GpuPlace::global(GpuGlobalId(2)),
            a: GpuPlace::global(GpuGlobalId(0)),
            b: GpuPlace::global(GpuGlobalId(1)),
            c: GpuPlace::global(GpuGlobalId(2)),
            m: 4,
            n: 4,
            k: 4,
        }],
    );
    assert!(
        emit_ptx(&readonly_dst, "sm_80").is_err(),
        "MatrixUnitMulAdd must reject read-only StorageRead dst"
    );
}

#[test]
fn matrix_unit_uniform_operand_respects_std140_stride_or_rejects() {
    let uniform_operand = compute_module(
        "mm_uniform_a",
        vec![
            buf_global(
                "a",
                0,
                GpuAddressSpace::Uniform,
                GpuType::Array { elem: Box::new(GpuType::Scalar(GpuScalar::F32)), len: 16 },
            ),
            buf_global("b", 1, GpuAddressSpace::StorageRead, rt_f32()),
            buf_global("c", 2, GpuAddressSpace::StorageRead, rt_f32()),
            buf_global("d", 3, GpuAddressSpace::StorageReadWrite, rt_f32()),
        ],
        vec![GpuStmt::MatrixUnitMulAdd {
            dst: GpuPlace::global(GpuGlobalId(3)),
            a: GpuPlace::global(GpuGlobalId(0)),
            b: GpuPlace::global(GpuGlobalId(1)),
            c: GpuPlace::global(GpuGlobalId(2)),
            m: 4,
            n: 4,
            k: 4,
        }],
    );
    if let Ok(ptx) = emit_ptx(&uniform_operand, "sm_80") {
        let uses_stride_4_for_a = ptx.lines().any(|l| {
            l.contains("mul.wide.u32") && l.contains("%moa") && l.trim_end().ends_with(", 4;")
        });
        assert!(
            !uses_stride_4_for_a,
            "std140 Uniform array `a` emitted hardcoded 4-byte stride instead of 16:\n{ptx}"
        );
    }
}

#[test]
fn matrix_unit_rejects_short_fixed_array() {
    let short_fixed = compute_module(
        "mm_short_array",
        vec![
            buf_global(
                "a",
                0,
                GpuAddressSpace::StorageRead,
                GpuType::Array { elem: Box::new(GpuType::Scalar(GpuScalar::F32)), len: 4 },
            ),
            buf_global("b", 1, GpuAddressSpace::StorageRead, rt_f32()),
            buf_global("c", 2, GpuAddressSpace::StorageRead, rt_f32()),
            buf_global("d", 3, GpuAddressSpace::StorageReadWrite, rt_f32()),
        ],
        vec![GpuStmt::MatrixUnitMulAdd {
            dst: GpuPlace::global(GpuGlobalId(3)),
            a: GpuPlace::global(GpuGlobalId(0)),
            b: GpuPlace::global(GpuGlobalId(1)),
            c: GpuPlace::global(GpuGlobalId(2)),
            m: 4,
            n: 4,
            k: 4,
        }],
    );
    assert!(
        emit_ptx(&short_fixed, "sm_80").is_err(),
        "fixed-size array len=4 is too small for 4x4 MatrixUnitMulAdd operand `a` (needs 16)"
    );
}

#[test]
fn matrix_unit_dst_eq_c_and_shared_mem_valid_ptx() {
    let smem_f32 = GpuType::Array { elem: Box::new(GpuType::Scalar(GpuScalar::F32)), len: 16 };
    let m = compute_module(
        "mm_alias_c",
        vec![
            buf_global("a", 0, GpuAddressSpace::WorkGroup, smem_f32),
            buf_global("b", 1, GpuAddressSpace::StorageRead, rt_f32()),
            buf_global("cd", 2, GpuAddressSpace::StorageReadWrite, rt_f32()),
        ],
        vec![GpuStmt::MatrixUnitMulAdd {
            dst: GpuPlace::global(GpuGlobalId(2)),
            a: GpuPlace::global(GpuGlobalId(0)),
            b: GpuPlace::global(GpuGlobalId(1)),
            c: GpuPlace::global(GpuGlobalId(2)),
            m: 4,
            n: 4,
            k: 4,
        }],
    );
    let ptx = emit_ptx(&m, "sm_80").expect("valid dst==c matrix unit should emit");
    validate_ptx_text(&ptx, &["main"]).expect("matrix unit PTX must pass validate_ptx_text");
    assert!(ptx.contains("ld.shared.f32"), "expected shared load for WorkGroup operand:\n{ptx}");
    assert!(ptx.contains("ld.global.f32"), "expected global load:\n{ptx}");
    assert!(ptx.contains("st.global.f32"), "expected global store:\n{ptx}");
    let mul_pos = ptx.find("mul.f32").expect("expected mul.f32");
    let add_pos = ptx.find("add.f32").expect("expected add.f32");
    assert!(mul_pos < add_pos, "expected mul.f32 before add.f32 to match naga_emit rounding");
    assert!(!ptx.contains("fma."), "must not fuse to fma when matching naga_emit order");
}

#[test]
fn validate_ptx_text_basic_malformed_inputs() {
    let base_ok = ".version 8.0\n.target sm_80\n.address_size 64\n.visible .entry main()\n{\n    .reg .u32 %r0;\n    mov.u32 %r0, %tid.x;\n    ret;\n}\n";
    validate_ptx_text(base_ok, &["main"]).expect("valid PTX must pass");

    let unclosed = ".version 8.0\n.target sm_80\n.address_size 64\n.visible .entry main()\n{\n    ret;\n";
    assert!(validate_ptx_text(unclosed, &["main"]).is_err(), "unclosed brace must fail");

    let extra_close = ".version 8.0\n.target sm_80\n.address_size 64\n.visible .entry main()\n{\n    ret;\n}}\n";
    assert!(validate_ptx_text(extra_close, &["main"]).is_err(), "extra closing brace must fail");

    let undeclared_reg = ".version 8.0\n.target sm_80\n.address_size 64\n.visible .entry main()\n{\n    .reg .u32 %r0;\n    mov.u32 %r0, %r_missing;\n    ret;\n}\n";
    assert!(validate_ptx_text(undeclared_reg, &["main"]).is_err(), "undeclared %reg must fail");

    let undef_bra = ".version 8.0\n.target sm_80\n.address_size 64\n.visible .entry main()\n{\n    bra BB_missing;\n    ret;\n}\n";
    assert!(validate_ptx_text(undef_bra, &["main"]).is_err(), "undefined bra target must fail");

    let global_f16 = ".version 8.0\n.target sm_80\n.address_size 64\n.visible .entry main()\n{\n    .reg .u64 %rd0;\n    .reg .b16 %rh0;\n    ld.global.f16 %rh0, [%rd0];\n    ret;\n}\n";
    assert!(validate_ptx_text(global_f16, &["main"]).is_err(), ".global.f16 must fail");
}

#[test]
fn validate_ptx_text_rejects_undefined_bra_uni() {
    let undef_bra_uni = ".version 8.0\n.target sm_80\n.address_size 64\n.visible .entry main()\n{\n    bra.uni BB_missing;\n    ret;\n}\n";
    assert!(
        validate_ptx_text(undef_bra_uni, &["main"]).is_err(),
        "undefined bra.uni target must fail"
    );
}

#[test]
fn validate_ptx_text_rejects_commented_entry_point() {
    let commented_entry = ".version 8.0\n.target sm_80\n.address_size 64\n// .visible .entry main()\n{\n    ret;\n}\n";
    assert!(
        validate_ptx_text(commented_entry, &["main"]).is_err(),
        "commented-out entry point must fail"
    );
}

#[test]
fn validate_ptx_text_accepts_parameterized_reg_decl() {
    let param_reg_decl = ".version 8.0\n.target sm_80\n.address_size 64\n.visible .entry main()\n{\n    .reg .u32 %r<4>;\n    mov.u32 %r0, %tid.x;\n    ret;\n}\n";
    validate_ptx_text(param_reg_decl, &["main"])
        .expect("parameterized .reg .u32 %r<4> declaring %r0 must pass");
}
