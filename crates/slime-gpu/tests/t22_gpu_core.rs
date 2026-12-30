//! T22 Phase A comprehensive shader IR, validation, multi-backend emission,
//! derivative-uniformity, and 20-scene GPU cost-model benchmark suite.

use slime_gpu::*;

fn sp(file: u32, start: u32, end: u32) -> GpuSpan {
    GpuSpan { file, start, end }
}

fn compile_ok(m: &GpuModule) -> CompiledGpuBundle {
    let bundle = compile_gpu_module(m, &BackendLimits::default(), &CompileOptions::default())
        .unwrap_or_else(|e| panic!("module `{}` failed to compile: {e}", m.name));
    assert!(!bundle.shaders.wgsl.is_empty(), "empty WGSL for {}", m.name);
    assert!(!bundle.shaders.spirv_words.is_empty(), "empty SPIR-V for {}", m.name);
    assert_eq!(bundle.shaders.spirv_words[0], 0x0723_0203, "bad SPIR-V magic");
    assert!(!bundle.shaders.msl.is_empty(), "empty MSL for {}", m.name);
    assert!(!bundle.shaders.hlsl.is_empty(), "empty HLSL for {}", m.name);
    bundle
}

fn storage_buf(m: &mut GpuModule, name: &str, group: u32, binding: u32, rw: bool, elem: GpuType) -> GpuGlobalId {
    m.add_global(GpuGlobalVar {
        name: name.into(),
        group,
        binding,
        space: if rw {
            GpuAddressSpace::StorageReadWrite
        } else {
            GpuAddressSpace::StorageRead
        },
        ty: GpuType::runtime_array(elem),
        source_table: None,
        source_column: None,
    })
}

fn uniform_f32(m: &mut GpuModule, name: &str, group: u32, binding: u32) -> GpuGlobalId {
    let s = m.add_struct(GpuStructDef {
        name: format!("{name}_Params"),
        is_copy: true,
        fields: vec![GpuStructField {
            name: "value".into(),
            ty: GpuType::f32(),
            binding: None,
        }],
    });
    m.add_global(GpuGlobalVar {
        name: name.into(),
        group,
        binding,
        space: GpuAddressSpace::Uniform,
        ty: GpuType::Struct(s),
        source_table: None,
        source_column: None,
    })
}

fn tex_2d(m: &mut GpuModule, name: &str, group: u32, binding: u32) -> GpuGlobalId {
    m.add_global(GpuGlobalVar {
        name: name.into(),
        group,
        binding,
        space: GpuAddressSpace::Handle,
        ty: GpuType::Texture(GpuTextureKind::Float2d),
        source_table: None,
        source_column: None,
    })
}

fn sampler_color(m: &mut GpuModule, name: &str, group: u32, binding: u32) -> GpuGlobalId {
    m.add_global(GpuGlobalVar {
        name: name.into(),
        group,
        binding,
        space: GpuAddressSpace::Handle,
        ty: GpuType::Sampler { comparison: false },
        source_table: None,
        source_column: None,
    })
}

fn gid_x() -> GpuExpr {
    GpuExpr::Swizzle {
        base: Box::new(GpuExpr::Param(0)),
        components: vec![0],
    }
}

fn compute_1d(name: &str, body: Vec<GpuStmt>) -> GpuFunction {
    GpuFunction {
        name: name.into(),
        params: vec![GpuParam {
            name: "gid".into(),
            ty: GpuType::vec3u(),
            mutable: false,
            binding: Some(GpuIoBinding::Builtin(GpuBuiltin::GlobalInvocationId)),
        }],
        ret: GpuReturn {
            ty: GpuType::Unit,
            binding: None,
        },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([64, 1, 1]),
        body,
    }
}

fn frag_entry(name: &str, params: Vec<GpuParam>, body: Vec<GpuStmt>) -> GpuFunction {
    GpuFunction {
        name: name.into(),
        params,
        ret: GpuReturn {
            ty: GpuType::vec4(),
            binding: Some(GpuIoBinding::Location(0)),
        },
        stage: Some(GpuStage::Fragment),
        workgroup_size: None,
        body,
    }
}

fn math_compute_module(name: &str, ty: GpuType, expr_fn: impl FnOnce(GpuGlobalId) -> GpuExpr) -> GpuModule {
    let mut m = GpuModule::new(name);
    let inp = storage_buf(&mut m, "inp", 0, 0, false, ty.clone());
    let out = storage_buf(&mut m, "out", 0, 1, true, ty);
    let expr = expr_fn(inp);
    m.add_function(compute_1d(
        "main",
        vec![GpuStmt::Assign {
            target: GpuPlace {
                root: GpuPlaceRoot::Global(out),
                projections: vec![GpuPlaceProj::Index(gid_x())],
            },
            value: expr,
        }],
    ));
    m
}

fn idx_expr(g: GpuGlobalId) -> GpuExpr {
    GpuExpr::Index {
        base: Box::new(GpuExpr::Global(g)),
        index: Box::new(gid_x()),
    }
}

fn f32_lit(v: f32) -> GpuExpr {
    GpuExpr::Literal(GpuLiteral::F32(v))
}

fn u32_lit(v: u32) -> GpuExpr {
    GpuExpr::Literal(GpuLiteral::U32(v))
}

fn i32_lit(v: i32) -> GpuExpr {
    GpuExpr::Literal(GpuLiteral::I32(v))
}

fn bool_lit(v: bool) -> GpuExpr {
    GpuExpr::Literal(GpuLiteral::Bool(v))
}

fn place_global_idx(g: GpuGlobalId, idx: GpuExpr) -> GpuPlace {
    GpuPlace {
        root: GpuPlaceRoot::Global(g),
        projections: vec![GpuPlaceProj::Index(idx)],
    }
}

fn place_param_idx(p: u32, idx: GpuExpr) -> GpuPlace {
    GpuPlace {
        root: GpuPlaceRoot::Param(p),
        projections: vec![GpuPlaceProj::Index(idx)],
    }
}

fn param_idx(p: u32, idx: GpuExpr) -> GpuExpr {
    GpuExpr::Index {
        base: Box::new(GpuExpr::Param(p)),
        index: Box::new(idx),
    }
}

fn gt_f32(lhs: GpuExpr, rhs: f32) -> GpuExpr {
    GpuExpr::Binary {
        op: GpuBinaryOp::Gt,
        lhs: Box::new(lhs),
        rhs: Box::new(f32_lit(rhs)),
    }
}

// =============================================================================
// 1. Intrinsics across all 4 backends (WGSL, SPIR-V, MSL, HLSL)
// =============================================================================

#[test]
fn intrinsic_refract_vec3_all_backends() {
    let m = math_compute_module("refract_v3", GpuType::vec3(), |inp| GpuExpr::Math {
        func: GpuMathFn::Refract,
        args: vec![
            idx_expr(inp),
            GpuExpr::VectorCompose {
                size: GpuVecSize::Tri,
                scalar: GpuScalar::F32,
                args: vec![f32_lit(0.0), f32_lit(1.0), f32_lit(0.0)],
            },
            f32_lit(0.75),
        ],
    });
    let b = compile_ok(&m);
    assert!(b.shaders.wgsl.contains("refract("));
    assert!(b.shaders.msl.contains("refract("));
    assert!(b.shaders.hlsl.contains("refract("));
}

#[test]
fn intrinsic_refract_vec2_all_backends() {
    let m = math_compute_module("refract_v2", GpuType::vec2(), |inp| GpuExpr::Math {
        func: GpuMathFn::Refract,
        args: vec![
            idx_expr(inp),
            GpuExpr::VectorCompose {
                size: GpuVecSize::Bi,
                scalar: GpuScalar::F32,
                args: vec![f32_lit(0.0), f32_lit(1.0)],
            },
            f32_lit(1.33),
        ],
    });
    let b = compile_ok(&m);
    assert!(b.shaders.wgsl.contains("refract("));
}

#[test]
fn intrinsic_reflect_vec3_all_backends() {
    let m = math_compute_module("reflect_v3", GpuType::vec3(), |inp| GpuExpr::Math {
        func: GpuMathFn::Reflect,
        args: vec![
            idx_expr(inp),
            GpuExpr::VectorCompose {
                size: GpuVecSize::Tri,
                scalar: GpuScalar::F32,
                args: vec![f32_lit(0.0), f32_lit(1.0), f32_lit(0.0)],
            },
        ],
    });
    let b = compile_ok(&m);
    assert!(b.shaders.wgsl.contains("reflect("));
    assert!(b.shaders.msl.contains("reflect("));
    assert!(b.shaders.hlsl.contains("reflect("));
}

#[test]
fn intrinsic_sign_scalar_and_vec4_all_backends() {
    let m_s = math_compute_module("sign_f32", GpuType::f32(), |inp| GpuExpr::Math {
        func: GpuMathFn::Sign,
        args: vec![idx_expr(inp)],
    });
    let m_v = math_compute_module("sign_v4", GpuType::vec4(), |inp| GpuExpr::Math {
        func: GpuMathFn::Sign,
        args: vec![idx_expr(inp)],
    });
    assert!(compile_ok(&m_s).shaders.wgsl.contains("sign("));
    assert!(compile_ok(&m_v).shaders.wgsl.contains("sign("));
}

#[test]
fn intrinsic_asin_scalar_and_vec3_all_backends() {
    let m_s = math_compute_module("asin_f32", GpuType::f32(), |inp| GpuExpr::Math {
        func: GpuMathFn::Asin,
        args: vec![idx_expr(inp)],
    });
    let m_v = math_compute_module("asin_v3", GpuType::vec3(), |inp| GpuExpr::Math {
        func: GpuMathFn::Asin,
        args: vec![idx_expr(inp)],
    });
    let bs = compile_ok(&m_s);
    assert!(bs.shaders.wgsl.contains("asin("));
    assert!(bs.shaders.msl.contains("asin("));
    assert!(bs.shaders.hlsl.contains("asin("));
    assert!(compile_ok(&m_v).shaders.wgsl.contains("asin("));
}

#[test]
fn intrinsic_acos_scalar_and_vec2_all_backends() {
    let m_s = math_compute_module("acos_f32", GpuType::f32(), |inp| GpuExpr::Math {
        func: GpuMathFn::Acos,
        args: vec![idx_expr(inp)],
    });
    let m_v = math_compute_module("acos_v2", GpuType::vec2(), |inp| GpuExpr::Math {
        func: GpuMathFn::Acos,
        args: vec![idx_expr(inp)],
    });
    let bs = compile_ok(&m_s);
    assert!(bs.shaders.wgsl.contains("acos("));
    assert!(bs.shaders.msl.contains("acos("));
    assert!(bs.shaders.hlsl.contains("acos("));
    assert!(compile_ok(&m_v).shaders.wgsl.contains("acos("));
}

#[test]
fn intrinsic_log_scalar_and_vec4_all_backends() {
    let m_s = math_compute_module("log_f32", GpuType::f32(), |inp| GpuExpr::Math {
        func: GpuMathFn::Log,
        args: vec![idx_expr(inp)],
    });
    let m_v = math_compute_module("log_v4", GpuType::vec4(), |inp| GpuExpr::Math {
        func: GpuMathFn::Log,
        args: vec![idx_expr(inp)],
    });
    let bs = compile_ok(&m_s);
    assert!(bs.shaders.wgsl.contains("log("));
    assert!(bs.shaders.msl.contains("log("));
    assert!(bs.shaders.hlsl.contains("log("));
    assert!(compile_ok(&m_v).shaders.wgsl.contains("log("));
}

#[test]
fn intrinsic_exp2_scalar_and_vec4_all_backends() {
    let m_s = math_compute_module("exp2_f32", GpuType::f32(), |inp| GpuExpr::Math {
        func: GpuMathFn::Exp2,
        args: vec![idx_expr(inp)],
    });
    let m_v = math_compute_module("exp2_v4", GpuType::vec4(), |inp| GpuExpr::Math {
        func: GpuMathFn::Exp2,
        args: vec![idx_expr(inp)],
    });
    let bs = compile_ok(&m_s);
    // Exact-by-default (M01) emits the correctly-rounded helper (`slime_exact_exp2_`,
    // Naga 24 appends `_` to identifiers ending in digits); `@within(ulps)` emits raw `exp2(`.
    assert!(bs.shaders.wgsl.contains("slime_exact_exp2_("));
    assert!(bs.shaders.msl.contains("slime_exact_exp2_("));
    assert!(bs.shaders.hlsl.contains("slime_exact_exp2_("));
    assert!(compile_ok(&m_v).shaders.wgsl.contains("slime_exact_exp2_("));
    let fast_opts = CompileOptions::default().with_within_ulps(4);
    let bs_fast = compile_gpu_module(&m_s, &BackendLimits::default(), &fast_opts)
        .expect("within(4) exp2 compiles");
    assert!(bs_fast.shaders.wgsl.contains("exp2("));
    assert!(bs_fast.shaders.msl.contains("exp2("));
    assert!(bs_fast.shaders.hlsl.contains("exp2("));
}

#[test]
fn intrinsics_combined_in_fragment_optics_shader() {
    let mut m = GpuModule::new("optics_frag");
    m.add_function(frag_entry(
        "fs_optics",
        vec![
            GpuParam {
                name: "incident".into(),
                ty: GpuType::vec3(),
                mutable: false,
                binding: Some(GpuIoBinding::Location(0)),
            },
            GpuParam {
                name: "normal".into(),
                ty: GpuType::vec3(),
                mutable: false,
                binding: Some(GpuIoBinding::Location(1)),
            },
        ],
        vec![
            GpuStmt::Let {
                id: 0,
                name: "r".into(),
                ty: GpuType::vec3(),
                mutable: false,
                init: GpuExpr::Math {
                    func: GpuMathFn::Refract,
                    args: vec![GpuExpr::Param(0), GpuExpr::Param(1), f32_lit(0.66)],
                },
            },
            GpuStmt::Let {
                id: 1,
                name: "refl".into(),
                ty: GpuType::vec3(),
                mutable: false,
                init: GpuExpr::Math {
                    func: GpuMathFn::Reflect,
                    args: vec![GpuExpr::Param(0), GpuExpr::Param(1)],
                },
            },
            GpuStmt::Let {
                id: 2,
                name: "ang".into(),
                ty: GpuType::f32(),
                mutable: false,
                init: GpuExpr::Math {
                    func: GpuMathFn::Acos,
                    args: vec![GpuExpr::Math {
                        func: GpuMathFn::Clamp,
                        args: vec![
                            GpuExpr::Math {
                                func: GpuMathFn::Dot,
                                args: vec![GpuExpr::Local(0), GpuExpr::Local(1)],
                            },
                            f32_lit(-1.0),
                            f32_lit(1.0),
                        ],
                    }],
                },
            },
            GpuStmt::Let {
                id: 3,
                name: "gain".into(),
                ty: GpuType::f32(),
                mutable: false,
                init: GpuExpr::Math {
                    func: GpuMathFn::Exp2,
                    args: vec![GpuExpr::Math {
                        func: GpuMathFn::Log,
                        args: vec![GpuExpr::Math {
                            func: GpuMathFn::Max,
                            args: vec![
                                GpuExpr::Math {
                                    func: GpuMathFn::Sign,
                                    args: vec![GpuExpr::Math {
                                        func: GpuMathFn::Asin,
                                        args: vec![f32_lit(0.5)],
                                    }],
                                },
                                f32_lit(0.1),
                            ],
                        }],
                    }],
                },
            },
            GpuStmt::Return(Some(GpuExpr::VectorCompose {
                size: GpuVecSize::Quad,
                scalar: GpuScalar::F32,
                args: vec![
                    GpuExpr::Binary {
                        op: GpuBinaryOp::Add,
                        lhs: Box::new(GpuExpr::Local(1)),
                        rhs: Box::new(GpuExpr::Local(2)),
                    },
                    GpuExpr::Local(3),
                ],
            })),
        ],
    ));
    let b = compile_ok(&m);
    for needle in ["refract(", "reflect(", "acos(", "asin(", "sign(", "log(", "slime_exact_exp2_("] {
        assert!(b.shaders.wgsl.contains(needle), "missing {needle} in WGSL");
    }
}

// =============================================================================
// 2. Fragment discard & @interpolate(flat) varyings
// =============================================================================

#[test]
fn fragment_discard_all_backends() {
    let mut m = GpuModule::new("frag_discard");
    m.add_function(frag_entry(
        "fs_main",
        vec![GpuParam {
            name: "alpha".into(),
            ty: GpuType::f32(),
            mutable: false,
            binding: Some(GpuIoBinding::Location(0)),
        }],
        vec![
            GpuStmt::If {
                cond: GpuExpr::Binary {
                    op: GpuBinaryOp::Lt,
                    lhs: Box::new(GpuExpr::Param(0)),
                    rhs: Box::new(f32_lit(0.5)),
                },
                then_body: vec![GpuStmt::Discard],
                else_body: vec![],
            },
            GpuStmt::Return(Some(GpuExpr::VectorCompose {
                size: GpuVecSize::Quad,
                scalar: GpuScalar::F32,
                args: vec![f32_lit(1.0), f32_lit(0.0), f32_lit(0.0), GpuExpr::Param(0)],
            })),
        ],
    ));
    let b = compile_ok(&m);
    assert!(b.shaders.wgsl.contains("discard;"));
    assert!(b.shaders.msl.contains("discard_fragment()"));
    assert!(b.shaders.hlsl.contains("discard;"));
}

#[test]
fn fragment_discard_inside_helper_all_backends() {
    let mut m = GpuModule::new("frag_discard_helper");
    let helper = m.add_function(GpuFunction {
        name: "alpha_cut".into(),
        params: vec![GpuParam {
            name: "a".into(),
            ty: GpuType::f32(),
            mutable: false,
            binding: None,
        }],
        ret: GpuReturn {
            ty: GpuType::Unit,
            binding: None,
        },
        stage: None,
        workgroup_size: None,
        body: vec![GpuStmt::If {
            cond: GpuExpr::Binary {
                op: GpuBinaryOp::Lt,
                lhs: Box::new(GpuExpr::Param(0)),
                rhs: Box::new(f32_lit(0.2)),
            },
            then_body: vec![GpuStmt::Discard],
            else_body: vec![],
        }],
    });
    m.add_function(frag_entry(
        "fs_main",
        vec![GpuParam {
            name: "alpha".into(),
            ty: GpuType::f32(),
            mutable: false,
            binding: Some(GpuIoBinding::Location(0)),
        }],
        vec![
            GpuStmt::Expr(GpuExpr::Call {
                func: helper,
                args: vec![GpuExpr::Param(0)],
            }),
            GpuStmt::Return(Some(GpuExpr::VectorCompose {
                size: GpuVecSize::Quad,
                scalar: GpuScalar::F32,
                args: vec![f32_lit(1.0)],
            })),
        ],
    ));
    let b = compile_ok(&m);
    assert!(b.shaders.wgsl.contains("discard;"));
}

#[test]
fn discard_rejected_in_compute_and_vertex() {
    let mut m = GpuModule::new("bad_compute_discard");
    m.add_function(compute_1d("cs_main", vec![GpuStmt::Discard]));
    let err = validate_gpu_module(&m, &BackendLimits::default()).expect_err("must reject discard");
    assert_eq!(err.kind, GpuErrorKind::Validation);
    assert!(err.message.contains("discard"));
}

#[test]
fn flat_location_f32_and_vec4_all_backends() {
    let mut m = GpuModule::new("flat_varyings");
    let vs_out = m.add_struct(GpuStructDef {
        name: "VsOut".into(),
        is_copy: true,
        fields: vec![
            GpuStructField {
                name: "pos".into(),
                ty: GpuType::vec4(),
                binding: Some(GpuIoBinding::Builtin(GpuBuiltin::Position)),
            },
            GpuStructField {
                name: "flat_id".into(),
                ty: GpuType::f32(),
                binding: Some(GpuIoBinding::FlatLocation(0)),
            },
            GpuStructField {
                name: "flat_color".into(),
                ty: GpuType::vec4(),
                binding: Some(GpuIoBinding::FlatLocation(1)),
            },
        ],
    });
    let vs = m.add_function(GpuFunction {
        name: "vs_main".into(),
        params: vec![GpuParam {
            name: "in_id".into(),
            ty: GpuType::f32(),
            mutable: false,
            binding: Some(GpuIoBinding::FlatLocation(0)),
        }],
        ret: GpuReturn {
            ty: GpuType::Struct(vs_out),
            binding: None,
        },
        stage: Some(GpuStage::Vertex),
        workgroup_size: None,
        body: vec![GpuStmt::Return(Some(GpuExpr::StructCompose {
            struct_id: vs_out,
            args: vec![
                GpuExpr::VectorCompose {
                    size: GpuVecSize::Quad,
                    scalar: GpuScalar::F32,
                    args: vec![f32_lit(0.0), f32_lit(0.0), f32_lit(0.0), f32_lit(1.0)],
                },
                GpuExpr::Param(0),
                GpuExpr::VectorCompose {
                    size: GpuVecSize::Quad,
                    scalar: GpuScalar::F32,
                    args: vec![f32_lit(1.0)],
                },
            ],
        }))],
    });
    let fs = m.add_function(frag_entry(
        "fs_main",
        vec![
            GpuParam {
                name: "flat_id".into(),
                ty: GpuType::f32(),
                mutable: false,
                binding: Some(GpuIoBinding::FlatLocation(0)),
            },
            GpuParam {
                name: "flat_color".into(),
                ty: GpuType::vec4(),
                mutable: false,
                binding: Some(GpuIoBinding::FlatLocation(1)),
            },
        ],
        vec![GpuStmt::Return(Some(GpuExpr::Binary {
            op: GpuBinaryOp::Mul,
            lhs: Box::new(GpuExpr::Param(1)),
            rhs: Box::new(GpuExpr::Param(0)),
        }))],
    ));
    validate_stage_link(&m, vs, fs).expect("matching flat varyings must link");
    let b = compile_ok(&m);
    assert!(b.shaders.wgsl.contains("@interpolate(flat)"));
    assert!(b.shaders.msl.contains("flat"), "MSL missing flat:\n{}", b.shaders.msl);
    assert!(b.shaders.hlsl.contains("nointerpolation"));
}

#[test]
fn flat_location_i32_and_u32_stage_link() {
    let mut m = GpuModule::new("flat_ints");
    let vs_out = m.add_struct(GpuStructDef {
        name: "VsOut".into(),
        is_copy: true,
        fields: vec![
            GpuStructField {
                name: "pos".into(),
                ty: GpuType::vec4(),
                binding: Some(GpuIoBinding::Builtin(GpuBuiltin::Position)),
            },
            GpuStructField {
                name: "mat_id".into(),
                ty: GpuType::u32(),
                binding: Some(GpuIoBinding::FlatLocation(0)),
            },
            GpuStructField {
                name: "layer".into(),
                ty: GpuType::i32(),
                binding: Some(GpuIoBinding::FlatLocation(1)),
            },
        ],
    });
    let vs = m.add_function(GpuFunction {
        name: "vs_main".into(),
        params: vec![],
        ret: GpuReturn {
            ty: GpuType::Struct(vs_out),
            binding: None,
        },
        stage: Some(GpuStage::Vertex),
        workgroup_size: None,
        body: vec![GpuStmt::Return(Some(GpuExpr::StructCompose {
            struct_id: vs_out,
            args: vec![
                GpuExpr::VectorCompose {
                    size: GpuVecSize::Quad,
                    scalar: GpuScalar::F32,
                    args: vec![f32_lit(0.0)],
                },
                u32_lit(7),
                i32_lit(-2),
            ],
        }))],
    });
    let fs = m.add_function(frag_entry(
        "fs_main",
        vec![
            GpuParam {
                name: "mat_id".into(),
                ty: GpuType::u32(),
                mutable: false,
                binding: Some(GpuIoBinding::FlatLocation(0)),
            },
            GpuParam {
                name: "layer".into(),
                ty: GpuType::i32(),
                mutable: false,
                binding: Some(GpuIoBinding::FlatLocation(1)),
            },
        ],
        vec![GpuStmt::Return(Some(GpuExpr::VectorCompose {
            size: GpuVecSize::Quad,
            scalar: GpuScalar::F32,
            args: vec![
                GpuExpr::Cast {
                    expr: Box::new(GpuExpr::Param(0)),
                    to: GpuScalar::F32,
                },
                GpuExpr::Cast {
                    expr: Box::new(GpuExpr::Param(1)),
                    to: GpuScalar::F32,
                },
                f32_lit(0.0),
                f32_lit(1.0),
            ],
        }))],
    ));
    validate_stage_link(&m, vs, fs).expect("matching flat integer varyings must link");
    let b = compile_ok(&m);
    assert!(b.shaders.wgsl.contains("@interpolate(flat)"));
}

#[test]
fn flat_location_mismatch_with_perspective_rejected() {
    let mut m = GpuModule::new("flat_mismatch");
    let vs_out = m.add_struct(GpuStructDef {
        name: "VsOut".into(),
        is_copy: true,
        fields: vec![
            GpuStructField {
                name: "pos".into(),
                ty: GpuType::vec4(),
                binding: Some(GpuIoBinding::Builtin(GpuBuiltin::Position)),
            },
            GpuStructField {
                name: "val".into(),
                ty: GpuType::f32(),
                binding: Some(GpuIoBinding::Location(0)),
            },
        ],
    });
    let vs = m.add_function(GpuFunction {
        name: "vs_main".into(),
        params: vec![],
        ret: GpuReturn {
            ty: GpuType::Struct(vs_out),
            binding: None,
        },
        stage: Some(GpuStage::Vertex),
        workgroup_size: None,
        body: vec![GpuStmt::Return(Some(GpuExpr::StructCompose {
            struct_id: vs_out,
            args: vec![
                GpuExpr::VectorCompose {
                    size: GpuVecSize::Quad,
                    scalar: GpuScalar::F32,
                    args: vec![f32_lit(0.0)],
                },
                f32_lit(1.0),
            ],
        }))],
    });
    let fs = m.add_function(frag_entry(
        "fs_main",
        vec![GpuParam {
            name: "val".into(),
            ty: GpuType::f32(),
            mutable: false,
            binding: Some(GpuIoBinding::FlatLocation(0)),
        }],
        vec![GpuStmt::Return(Some(GpuExpr::VectorCompose {
            size: GpuVecSize::Quad,
            scalar: GpuScalar::F32,
            args: vec![GpuExpr::Param(0)],
        }))],
    ));
    let err = validate_stage_link(&m, vs, fs).expect_err("must reject flat vs perspective mismatch");
    assert!(err.message.contains("interpolation mismatch"), "{}", err.message);
}

#[test]
fn duplicate_location_between_flat_and_regular_rejected() {
    let mut m = GpuModule::new("dup_flat_loc");
    m.add_function(frag_entry(
        "fs_main",
        vec![
            GpuParam {
                name: "a".into(),
                ty: GpuType::f32(),
                mutable: false,
                binding: Some(GpuIoBinding::Location(0)),
            },
            GpuParam {
                name: "b".into(),
                ty: GpuType::f32(),
                mutable: false,
                binding: Some(GpuIoBinding::FlatLocation(0)),
            },
        ],
        vec![GpuStmt::Return(Some(GpuExpr::VectorCompose {
            size: GpuVecSize::Quad,
            scalar: GpuScalar::F32,
            args: vec![GpuExpr::Param(0)],
        }))],
    ));
    let err = validate_gpu_module(&m, &BackendLimits::default()).expect_err("duplicate location");
    assert!(err.message.contains("duplicate `@location(0)`"));
}

// =============================================================================
// 3. Passing @storage buffers into @gpu helper functions + exclusivity
// =============================================================================

#[test]
fn storage_param_read_only_helper_all_backends() {
    let mut m = GpuModule::new("storage_param_ro");
    let src = storage_buf(&mut m, "src", 0, 0, false, GpuType::f32());
    let dst = storage_buf(&mut m, "dst", 0, 1, true, GpuType::f32());
    let read_scaled = m.add_function(GpuFunction {
        name: "read_scaled".into(),
        params: vec![
            GpuParam {
                name: "buf".into(),
                ty: GpuType::runtime_array(GpuType::f32()),
                mutable: false,
                binding: None,
            },
            GpuParam {
                name: "i".into(),
                ty: GpuType::u32(),
                mutable: false,
                binding: None,
            },
        ],
        ret: GpuReturn {
            ty: GpuType::f32(),
            binding: None,
        },
        stage: None,
        workgroup_size: None,
        body: vec![GpuStmt::Return(Some(GpuExpr::Binary {
            op: GpuBinaryOp::Mul,
            lhs: Box::new(param_idx(0, GpuExpr::Param(1))),
            rhs: Box::new(f32_lit(2.0)),
        }))],
    });
    m.set_storage_param(read_scaled, 0, GpuAddressSpace::StorageRead);
    m.add_function(compute_1d(
        "main",
        vec![GpuStmt::Assign {
            target: place_global_idx(dst, gid_x()),
            value: GpuExpr::Call {
                func: read_scaled,
                args: vec![GpuExpr::Global(src), gid_x()],
            },
        }],
    ));
    let b = compile_ok(&m);
    assert!(b.shaders.wgsl.contains("read_scaled_g0"));
}

#[test]
fn storage_param_read_write_helper_all_backends() {
    let mut m = GpuModule::new("storage_param_rw");
    let buf = storage_buf(&mut m, "data", 0, 0, true, GpuType::f32());
    let write_twice = m.add_function(GpuFunction {
        name: "write_twice".into(),
        params: vec![
            GpuParam {
                name: "out".into(),
                ty: GpuType::runtime_array(GpuType::f32()),
                mutable: false,
                binding: None,
            },
            GpuParam {
                name: "i".into(),
                ty: GpuType::u32(),
                mutable: false,
                binding: None,
            },
        ],
        ret: GpuReturn {
            ty: GpuType::Unit,
            binding: None,
        },
        stage: None,
        workgroup_size: None,
        body: vec![GpuStmt::Assign {
            target: place_param_idx(0, GpuExpr::Param(1)),
            value: GpuExpr::Binary {
                op: GpuBinaryOp::Add,
                lhs: Box::new(param_idx(0, GpuExpr::Param(1))),
                rhs: Box::new(f32_lit(1.0)),
            },
        }],
    });
    m.set_storage_param(write_twice, 0, GpuAddressSpace::StorageReadWrite);
    m.add_function(compute_1d(
        "main",
        vec![GpuStmt::Expr(GpuExpr::Call {
            func: write_twice,
            args: vec![GpuExpr::Global(buf), gid_x()],
        })],
    ));
    compile_ok(&m);
}

#[test]
fn storage_param_specialized_for_distinct_buffers() {
    let mut m = GpuModule::new("storage_param_multi");
    let a = storage_buf(&mut m, "a", 0, 0, false, GpuType::f32());
    let b = storage_buf(&mut m, "b", 0, 1, false, GpuType::f32());
    let out = storage_buf(&mut m, "out", 0, 2, true, GpuType::f32());
    let load_at = m.add_function(GpuFunction {
        name: "load_at".into(),
        params: vec![
            GpuParam {
                name: "buf".into(),
                ty: GpuType::runtime_array(GpuType::f32()),
                mutable: false,
                binding: None,
            },
            GpuParam {
                name: "i".into(),
                ty: GpuType::u32(),
                mutable: false,
                binding: None,
            },
        ],
        ret: GpuReturn {
            ty: GpuType::f32(),
            binding: None,
        },
        stage: None,
        workgroup_size: None,
        body: vec![GpuStmt::Return(Some(param_idx(0, GpuExpr::Param(1))))],
    });
    m.set_storage_param(load_at, 0, GpuAddressSpace::StorageRead);
    m.add_function(compute_1d(
        "main",
        vec![GpuStmt::Assign {
            target: place_global_idx(out, gid_x()),
            value: GpuExpr::Binary {
                op: GpuBinaryOp::Add,
                lhs: Box::new(GpuExpr::Call {
                    func: load_at,
                    args: vec![GpuExpr::Global(a), gid_x()],
                }),
                rhs: Box::new(GpuExpr::Call {
                    func: load_at,
                    args: vec![GpuExpr::Global(b), gid_x()],
                }),
            },
        }],
    ));
    let bundle = compile_ok(&m);
    assert!(bundle.shaders.wgsl.contains("load_at_g0"));
    assert!(bundle.shaders.wgsl.contains("load_at_g1"));
}

#[test]
fn storage_param_nested_helper_forwarding_all_backends() {
    let mut m = GpuModule::new("storage_param_nested");
    let src = storage_buf(&mut m, "src", 0, 0, false, GpuType::f32());
    let dst = storage_buf(&mut m, "dst", 0, 1, true, GpuType::f32());
    let inner = m.add_function(GpuFunction {
        name: "copy_elem".into(),
        params: vec![
            GpuParam {
                name: "r".into(),
                ty: GpuType::runtime_array(GpuType::f32()),
                mutable: false,
                binding: None,
            },
            GpuParam {
                name: "w".into(),
                ty: GpuType::runtime_array(GpuType::f32()),
                mutable: false,
                binding: None,
            },
            GpuParam {
                name: "i".into(),
                ty: GpuType::u32(),
                mutable: false,
                binding: None,
            },
        ],
        ret: GpuReturn {
            ty: GpuType::Unit,
            binding: None,
        },
        stage: None,
        workgroup_size: None,
        body: vec![GpuStmt::Assign {
            target: place_param_idx(1, GpuExpr::Param(2)),
            value: param_idx(0, GpuExpr::Param(2)),
        }],
    });
    m.set_storage_param(inner, 0, GpuAddressSpace::StorageRead);
    m.set_storage_param(inner, 1, GpuAddressSpace::StorageReadWrite);

    let outer = m.add_function(GpuFunction {
        name: "forward_copy".into(),
        params: vec![
            GpuParam {
                name: "i".into(),
                ty: GpuType::u32(),
                mutable: false,
                binding: None,
            },
            GpuParam {
                name: "r".into(),
                ty: GpuType::runtime_array(GpuType::f32()),
                mutable: false,
                binding: None,
            },
            GpuParam {
                name: "w".into(),
                ty: GpuType::runtime_array(GpuType::f32()),
                mutable: false,
                binding: None,
            },
        ],
        ret: GpuReturn {
            ty: GpuType::Unit,
            binding: None,
        },
        stage: None,
        workgroup_size: None,
        body: vec![GpuStmt::Expr(GpuExpr::Call {
            func: inner,
            args: vec![GpuExpr::Param(1), GpuExpr::Param(2), GpuExpr::Param(0)],
        })],
    });
    m.set_storage_param(outer, 1, GpuAddressSpace::StorageRead);
    m.set_storage_param(outer, 2, GpuAddressSpace::StorageReadWrite);

    m.add_function(compute_1d(
        "main",
        vec![GpuStmt::Expr(GpuExpr::Call {
            func: outer,
            args: vec![gid_x(), GpuExpr::Global(src), GpuExpr::Global(dst)],
        })],
    ));
    let b = compile_ok(&m);
    assert!(b.shaders.wgsl.contains("copy_elem_g0_g1"));
    assert!(b.shaders.wgsl.contains("forward_copy_g0_g1"));
}

#[test]
fn storage_param_mixed_with_texture_handle_remap() {
    let mut m = GpuModule::new("storage_and_tex");
    let dst = storage_buf(&mut m, "dst", 0, 0, true, GpuType::vec4());
    let tex = tex_2d(&mut m, "tex", 0, 1);
    let smp = sampler_color(&mut m, "smp", 0, 2);
    let bake = m.add_function(GpuFunction {
        name: "bake".into(),
        params: vec![
            GpuParam {
                name: "dst".into(),
                ty: GpuType::runtime_array(GpuType::vec4()),
                mutable: false,
                binding: None,
            },
            GpuParam {
                name: "t".into(),
                ty: GpuType::Texture(GpuTextureKind::Float2d),
                mutable: false,
                binding: None,
            },
            GpuParam {
                name: "s".into(),
                ty: GpuType::Sampler { comparison: false },
                mutable: false,
                binding: None,
            },
            GpuParam {
                name: "idx".into(),
                ty: GpuType::u32(),
                mutable: false,
                binding: None,
            },
        ],
        ret: GpuReturn {
            ty: GpuType::Unit,
            binding: None,
        },
        stage: None,
        workgroup_size: None,
        body: vec![GpuStmt::Assign {
            target: place_param_idx(0, GpuExpr::Param(3)),
            value: GpuExpr::Sample {
                texture: Box::new(GpuExpr::Param(1)),
                sampler: Box::new(GpuExpr::Param(2)),
                mode: GpuSampleMode::Level,
                args: vec![
                    GpuExpr::VectorCompose {
                        size: GpuVecSize::Bi,
                        scalar: GpuScalar::F32,
                        args: vec![f32_lit(0.5), f32_lit(0.5)],
                    },
                    f32_lit(0.0),
                ],
            },
        }],
    });
    m.set_storage_param(bake, 0, GpuAddressSpace::StorageReadWrite);
    m.add_function(compute_1d(
        "main",
        vec![GpuStmt::Expr(GpuExpr::Call {
            func: bake,
            args: vec![
                GpuExpr::Global(dst),
                GpuExpr::Global(tex),
                GpuExpr::Global(smp),
                gid_x(),
            ],
        })],
    ));
    compile_ok(&m);
}

#[test]
fn storage_param_write_to_readonly_rejected() {
    let mut m = GpuModule::new("bad_ro_write");
    let src = storage_buf(&mut m, "src", 0, 0, false, GpuType::f32());
    let h = m.add_function(GpuFunction {
        name: "bad_write".into(),
        params: vec![GpuParam {
            name: "ro".into(),
            ty: GpuType::runtime_array(GpuType::f32()),
            mutable: false,
            binding: None,
        }],
        ret: GpuReturn {
            ty: GpuType::Unit,
            binding: None,
        },
        stage: None,
        workgroup_size: None,
        body: vec![GpuStmt::Assign {
            target: place_param_idx(0, u32_lit(0)),
            value: f32_lit(1.0),
        }],
    });
    m.set_storage_param(h, 0, GpuAddressSpace::StorageRead);
    m.add_function(compute_1d(
        "main",
        vec![GpuStmt::Expr(GpuExpr::Call {
            func: h,
            args: vec![GpuExpr::Global(src)],
        })],
    ));
    let err = validate_gpu_module(&m, &BackendLimits::default()).expect_err("ro write");
    assert_eq!(err.kind, GpuErrorKind::Validation);
    assert!(err.message.contains("read-only"));
}

#[test]
fn storage_param_readonly_passed_to_rw_rejected() {
    let mut m = GpuModule::new("bad_ro_to_rw");
    let src = storage_buf(&mut m, "src", 0, 0, false, GpuType::f32());
    let h = m.add_function(GpuFunction {
        name: "mutate".into(),
        params: vec![GpuParam {
            name: "rw".into(),
            ty: GpuType::runtime_array(GpuType::f32()),
            mutable: false,
            binding: None,
        }],
        ret: GpuReturn {
            ty: GpuType::Unit,
            binding: None,
        },
        stage: None,
        workgroup_size: None,
        body: vec![GpuStmt::Assign {
            target: place_param_idx(0, u32_lit(0)),
            value: f32_lit(1.0),
        }],
    });
    m.set_storage_param(h, 0, GpuAddressSpace::StorageReadWrite);
    m.add_function(compute_1d(
        "main",
        vec![GpuStmt::Expr(GpuExpr::Call {
            func: h,
            args: vec![GpuExpr::Global(src)],
        })],
    ));
    let err = validate_gpu_module(&m, &BackendLimits::default()).expect_err("ro -> rw");
    assert_eq!(err.kind, GpuErrorKind::Validation);
    assert!(err.message.contains("read-only"));
}

#[test]
fn storage_param_uniform_passed_rejected() {
    let mut m = GpuModule::new("bad_uni_to_storage");
    let u = uniform_f32(&mut m, "u", 0, 0);
    let h = m.add_function(GpuFunction {
        name: "take".into(),
        params: vec![GpuParam {
            name: "buf".into(),
            ty: GpuType::f32(),
            mutable: false,
            binding: None,
        }],
        ret: GpuReturn {
            ty: GpuType::Unit,
            binding: None,
        },
        stage: None,
        workgroup_size: None,
        body: vec![],
    });
    m.set_storage_param(h, 0, GpuAddressSpace::StorageRead);
    m.add_function(compute_1d(
        "main",
        vec![GpuStmt::Expr(GpuExpr::Call {
            func: h,
            args: vec![GpuExpr::Global(u)],
        })],
    ));
    let err = validate_gpu_module(&m, &BackendLimits::default()).expect_err("uniform -> storage");
    assert_eq!(err.kind, GpuErrorKind::Validation);
}

#[test]
fn storage_param_on_entry_point_rejected() {
    let mut m = GpuModule::new("bad_entry_storage_param");
    let f = m.add_function(compute_1d("main", vec![]));
    m.set_storage_param(f, 0, GpuAddressSpace::StorageRead);
    let err = validate_gpu_module(&m, &BackendLimits::default()).expect_err("entry storage param");
    assert_eq!(err.kind, GpuErrorKind::Validation);
}

#[test]
fn storage_param_alias_duplicate_rw_rejected() {
    let mut m = GpuModule::new("alias_dup_rw");
    let buf = storage_buf(&mut m, "buf", 0, 0, true, GpuType::f32());
    let h = m.add_function(GpuFunction {
        name: "blend".into(),
        params: vec![
            GpuParam {
                name: "r".into(),
                ty: GpuType::runtime_array(GpuType::f32()),
                mutable: false,
                binding: None,
            },
            GpuParam {
                name: "w".into(),
                ty: GpuType::runtime_array(GpuType::f32()),
                mutable: false,
                binding: None,
            },
        ],
        ret: GpuReturn {
            ty: GpuType::Unit,
            binding: None,
        },
        stage: None,
        workgroup_size: None,
        body: vec![GpuStmt::Assign {
            target: place_param_idx(1, u32_lit(0)),
            value: param_idx(0, u32_lit(0)),
        }],
    });
    m.set_storage_param(h, 0, GpuAddressSpace::StorageRead);
    m.set_storage_param(h, 1, GpuAddressSpace::StorageReadWrite);
    m.add_function(compute_1d(
        "main",
        vec![GpuStmt::Expr(GpuExpr::Call {
            func: h,
            args: vec![GpuExpr::Global(buf), GpuExpr::Global(buf)],
        })],
    ));
    let err = validate_gpu_module(&m, &BackendLimits::default()).expect_err("alias");
    assert_eq!(err.kind, GpuErrorKind::BindingAlias);
    assert_eq!(err.code(), Some("E_GPU_BINDING_ALIAS"));
}

#[test]
fn storage_param_alias_global_vs_rw_param_rejected() {
    let mut m = GpuModule::new("alias_global_rw");
    let buf = storage_buf(&mut m, "buf", 0, 0, true, GpuType::f32());
    let h = m.add_function(GpuFunction {
        name: "sneaky".into(),
        params: vec![GpuParam {
            name: "w".into(),
            ty: GpuType::runtime_array(GpuType::f32()),
            mutable: false,
            binding: None,
        }],
        ret: GpuReturn {
            ty: GpuType::Unit,
            binding: None,
        },
        stage: None,
        workgroup_size: None,
        body: vec![GpuStmt::Assign {
            target: place_param_idx(0, u32_lit(0)),
            value: idx_expr(buf),
        }],
    });
    m.set_storage_param(h, 0, GpuAddressSpace::StorageReadWrite);
    m.add_function(compute_1d(
        "main",
        vec![GpuStmt::Expr(GpuExpr::Call {
            func: h,
            args: vec![GpuExpr::Global(buf)],
        })],
    ));
    let err = validate_gpu_module(&m, &BackendLimits::default()).expect_err("global alias");
    assert_eq!(err.kind, GpuErrorKind::BindingAlias);
}

#[test]
fn storage_param_alias_two_ro_allowed() {
    let mut m = GpuModule::new("alias_two_ro_ok");
    let src = storage_buf(&mut m, "src", 0, 0, false, GpuType::f32());
    let dst = storage_buf(&mut m, "dst", 0, 1, true, GpuType::f32());
    let h = m.add_function(GpuFunction {
        name: "add_pair".into(),
        params: vec![
            GpuParam {
                name: "a".into(),
                ty: GpuType::runtime_array(GpuType::f32()),
                mutable: false,
                binding: None,
            },
            GpuParam {
                name: "b".into(),
                ty: GpuType::runtime_array(GpuType::f32()),
                mutable: false,
                binding: None,
            },
            GpuParam {
                name: "i".into(),
                ty: GpuType::u32(),
                mutable: false,
                binding: None,
            },
        ],
        ret: GpuReturn {
            ty: GpuType::f32(),
            binding: None,
        },
        stage: None,
        workgroup_size: None,
        body: vec![GpuStmt::Return(Some(GpuExpr::Binary {
            op: GpuBinaryOp::Add,
            lhs: Box::new(param_idx(0, GpuExpr::Param(2))),
            rhs: Box::new(param_idx(1, GpuExpr::Param(2))),
        }))],
    });
    m.set_storage_param(h, 0, GpuAddressSpace::StorageRead);
    m.set_storage_param(h, 1, GpuAddressSpace::StorageRead);
    m.add_function(compute_1d(
        "main",
        vec![GpuStmt::Assign {
            target: place_global_idx(dst, gid_x()),
            value: GpuExpr::Call {
                func: h,
                args: vec![GpuExpr::Global(src), GpuExpr::Global(src), gid_x()],
            },
        }],
    ));
    compile_ok(&m);
}

#[test]
fn storage_param_cost_counts_reads_and_writes() {
    let mut m = GpuModule::new("cost_storage_param");
    let src = storage_buf(&mut m, "src", 0, 0, false, GpuType::vec4());
    let dst = storage_buf(&mut m, "dst", 0, 1, true, GpuType::vec4());
    let copy_fn = m.add_function(GpuFunction {
        name: "copy_v4".into(),
        params: vec![
            GpuParam {
                name: "r".into(),
                ty: GpuType::runtime_array(GpuType::vec4()),
                mutable: false,
                binding: None,
            },
            GpuParam {
                name: "w".into(),
                ty: GpuType::runtime_array(GpuType::vec4()),
                mutable: false,
                binding: None,
            },
            GpuParam {
                name: "i".into(),
                ty: GpuType::u32(),
                mutable: false,
                binding: None,
            },
        ],
        ret: GpuReturn {
            ty: GpuType::Unit,
            binding: None,
        },
        stage: None,
        workgroup_size: None,
        body: vec![GpuStmt::Assign {
            target: place_param_idx(1, GpuExpr::Param(2)),
            value: param_idx(0, GpuExpr::Param(2)),
        }],
    });
    m.set_storage_param(copy_fn, 0, GpuAddressSpace::StorageRead);
    m.set_storage_param(copy_fn, 1, GpuAddressSpace::StorageReadWrite);
    m.add_function(compute_1d(
        "copy_pass",
        vec![GpuStmt::Expr(GpuExpr::Call {
            func: copy_fn,
            args: vec![GpuExpr::Global(src), GpuExpr::Global(dst), gid_x()],
        })],
    ));
    let report = analyze_gpu_cost(&m, &GpuCostConfig::default());
    assert_eq!(report.passes[0].memory_read_bytes_per_invocation, 16);
    assert_eq!(report.passes[0].memory_write_bytes_per_invocation, 16);
}

// =============================================================================
// 4. Explicit @binding(group, slot) overrides & cross-stage collisions
// =============================================================================

#[test]
fn explicit_binding_override_emits_across_stages() {
    let mut m = GpuModule::new("binding_override_ok");
    let u = uniform_f32(&mut m, "cam", 0, 0);
    let out = storage_buf(&mut m, "out", 0, 1, true, GpuType::f32());
    m.set_global_binding(u, 2, 5);
    m.set_global_binding(out, 3, 7);
    m.add_function(compute_1d(
        "cs_main",
        vec![GpuStmt::Assign {
            target: place_global_idx(out, gid_x()),
            value: GpuExpr::Field {
                base: Box::new(GpuExpr::Global(u)),
                index: 0,
            },
        }],
    ));
    m.add_function(frag_entry(
        "fs_main",
        vec![],
        vec![GpuStmt::Return(Some(GpuExpr::VectorCompose {
            size: GpuVecSize::Quad,
            scalar: GpuScalar::F32,
            args: vec![GpuExpr::Field {
                base: Box::new(GpuExpr::Global(u)),
                index: 0,
            }],
        }))],
    ));
    let b = compile_ok(&m);
    assert!(b.shaders.wgsl.contains("@group(2) @binding(5)"));
    assert!(b.shaders.wgsl.contains("@group(3) @binding(7)"));
    assert!(b.manifest.uniforms.iter().any(|e| e.group == 2 && e.binding == 5));
    assert!(b.manifest.storage_columns.iter().any(|e| e.group == 3 && e.binding == 7));
}

#[test]
fn explicit_binding_override_collision_across_stages_reports_span() {
    let mut m = GpuModule::new("binding_collision");
    let u_vert = uniform_f32(&mut m, "vert_cam", 0, 0);
    let u_frag = uniform_f32(&mut m, "frag_mat", 0, 1);
    m.set_global_span(u_vert, sp(1, 10, 20));
    m.set_global_span(u_frag, sp(2, 30, 42));
    m.set_global_binding(u_vert, 1, 3);
    m.set_global_binding(u_frag, 1, 3);

    m.add_function(GpuFunction {
        name: "vs_main".into(),
        params: vec![],
        ret: GpuReturn {
            ty: GpuType::vec4(),
            binding: Some(GpuIoBinding::Builtin(GpuBuiltin::Position)),
        },
        stage: Some(GpuStage::Vertex),
        workgroup_size: None,
        body: vec![GpuStmt::Return(Some(GpuExpr::VectorCompose {
            size: GpuVecSize::Quad,
            scalar: GpuScalar::F32,
            args: vec![GpuExpr::Field {
                base: Box::new(GpuExpr::Global(u_vert)),
                index: 0,
            }],
        }))],
    });
    m.add_function(frag_entry(
        "fs_main",
        vec![],
        vec![GpuStmt::Return(Some(GpuExpr::VectorCompose {
            size: GpuVecSize::Quad,
            scalar: GpuScalar::F32,
            args: vec![GpuExpr::Field {
                base: Box::new(GpuExpr::Global(u_frag)),
                index: 0,
            }],
        }))],
    ));

    let err = validate_gpu_module(&m, &BackendLimits::default()).expect_err("collision");
    assert_eq!(err.kind, GpuErrorKind::Validation);
    assert_eq!(err.span, Some(sp(2, 30, 42)));
    assert!(err.message.contains("@group(1) @binding(3)"));
    assert!(err.message.contains("explicit @binding override"));
    assert!(err.message.contains("vert_cam"));
}

#[test]
fn explicit_binding_collision_compute_and_fragment_reports_span() {
    let mut m = GpuModule::new("binding_collision_cf");
    let buf = storage_buf(&mut m, "buf", 0, 0, true, GpuType::f32());
    let tex = tex_2d(&mut m, "albedo", 0, 1);
    m.set_global_span(tex, sp(3, 55, 70));
    m.set_global_binding(tex, 0, 0);
    m.add_function(compute_1d(
        "cs_main",
        vec![GpuStmt::Assign {
            target: place_global_idx(buf, gid_x()),
            value: f32_lit(1.0),
        }],
    ));
    let err = validate_gpu_module(&m, &BackendLimits::default()).expect_err("collision");
    assert_eq!(err.span, Some(sp(3, 55, 70)));
    assert!(err.message.contains("@group(0) @binding(0)"));
}

// =============================================================================
// 5. Pre-Naga derivative-uniformity diagnostics (E_GPU_DIVERGENT_DERIVATIVE)
// =============================================================================

fn assert_divergent_deriv(m: &GpuModule, expected_span: GpuSpan, expected_hint_substr: &str) {
    let err = validate_gpu_module(m, &BackendLimits::default())
        .expect_err("expected E_GPU_DIVERGENT_DERIVATIVE");
    assert_eq!(err.kind, GpuErrorKind::DivergentDerivative, "got: {err}");
    assert_eq!(err.code(), Some("E_GPU_DIVERGENT_DERIVATIVE"));
    assert_eq!(err.span, Some(expected_span), "wrong span in: {err}");
    assert!(
        err.message.contains(expected_hint_substr),
        "missing hint `{expected_hint_substr}` in `{}`",
        err.message
    );
}

#[test]
fn divergent_dpdx_in_if_rejected_pre_naga() {
    let mut m = GpuModule::new("div_dpdx");
    let fs = m.add_function(frag_entry(
        "fs",
        vec![GpuParam {
            name: "uv".into(),
            ty: GpuType::vec2(),
            mutable: false,
            binding: Some(GpuIoBinding::Location(0)),
        }],
        vec![
            GpuStmt::Let {
                id: 0,
                name: "dx".into(),
                ty: GpuType::vec2(),
                mutable: true,
                init: GpuExpr::VectorCompose {
                    size: GpuVecSize::Bi,
                    scalar: GpuScalar::F32,
                    args: vec![f32_lit(0.0)],
                },
            },
            GpuStmt::If {
                cond: gt_f32(
                    GpuExpr::Swizzle {
                        base: Box::new(GpuExpr::Param(0)),
                        components: vec![0],
                    },
                    0.5,
                ),
                then_body: vec![GpuStmt::Assign {
                    target: GpuPlace {
                        root: GpuPlaceRoot::Local(0),
                        projections: vec![],
                    },
                    value: GpuExpr::Math {
                        func: GpuMathFn::Dpdx,
                        args: vec![GpuExpr::Param(0)],
                    },
                }],
                else_body: vec![],
            },
            GpuStmt::Return(Some(GpuExpr::VectorCompose {
                size: GpuVecSize::Quad,
                scalar: GpuScalar::F32,
                args: vec![GpuExpr::Local(0), f32_lit(0.0), f32_lit(1.0)],
            })),
        ],
    ));
    m.set_func_span(fs, sp(1, 100, 200));
    assert_divergent_deriv(&m, sp(1, 100, 200), "uniform control flow before branching");
}

#[test]
fn divergent_dpdy_in_else_rejected() {
    let mut m = GpuModule::new("div_dpdy");
    let fs = m.add_function(frag_entry(
        "fs",
        vec![GpuParam {
            name: "uv".into(),
            ty: GpuType::vec2(),
            mutable: false,
            binding: Some(GpuIoBinding::Location(0)),
        }],
        vec![
            GpuStmt::If {
                cond: gt_f32(
                    GpuExpr::Swizzle {
                        base: Box::new(GpuExpr::Param(0)),
                        components: vec![1],
                    },
                    0.25,
                ),
                then_body: vec![],
                else_body: vec![GpuStmt::Let {
                    id: 0,
                    name: "dy".into(),
                    ty: GpuType::vec2(),
                    mutable: false,
                    init: GpuExpr::Math {
                        func: GpuMathFn::Dpdy,
                        args: vec![GpuExpr::Param(0)],
                    },
                }],
            },
            GpuStmt::Return(Some(GpuExpr::VectorCompose {
                size: GpuVecSize::Quad,
                scalar: GpuScalar::F32,
                args: vec![f32_lit(1.0)],
            })),
        ],
    ));
    m.set_func_span(fs, sp(1, 10, 80));
    assert_divergent_deriv(&m, sp(1, 10, 80), "before branching");
}

#[test]
fn divergent_fwidth_on_flat_varying_rejected() {
    let mut m = GpuModule::new("div_fwidth_flat");
    let fs = m.add_function(frag_entry(
        "fs",
        vec![
            GpuParam {
                name: "flag".into(),
                ty: GpuType::u32(),
                mutable: false,
                binding: Some(GpuIoBinding::FlatLocation(0)),
            },
            GpuParam {
                name: "uv".into(),
                ty: GpuType::vec2(),
                mutable: false,
                binding: Some(GpuIoBinding::Location(1)),
            },
        ],
        vec![
            GpuStmt::If {
                cond: GpuExpr::Binary {
                    op: GpuBinaryOp::Eq,
                    lhs: Box::new(GpuExpr::Param(0)),
                    rhs: Box::new(u32_lit(1)),
                },
                then_body: vec![GpuStmt::Let {
                    id: 0,
                    name: "w".into(),
                    ty: GpuType::vec2(),
                    mutable: false,
                    init: GpuExpr::Math {
                        func: GpuMathFn::Fwidth,
                        args: vec![GpuExpr::Param(1)],
                    },
                }],
                else_body: vec![],
            },
            GpuStmt::Return(Some(GpuExpr::VectorCompose {
                size: GpuVecSize::Quad,
                scalar: GpuScalar::F32,
                args: vec![f32_lit(1.0)],
            })),
        ],
    ));
    m.set_func_span(fs, sp(2, 5, 50));
    assert_divergent_deriv(&m, sp(2, 5, 50), "before branching");
}

#[test]
fn divergent_implicit_sample_rejected_with_lod_hint() {
    let mut m = GpuModule::new("div_sample");
    let tex = tex_2d(&mut m, "t", 0, 0);
    let smp = sampler_color(&mut m, "s", 0, 1);
    let fs = m.add_function(frag_entry(
        "fs",
        vec![GpuParam {
            name: "uv".into(),
            ty: GpuType::vec2(),
            mutable: false,
            binding: Some(GpuIoBinding::Location(0)),
        }],
        vec![
            GpuStmt::If {
                cond: gt_f32(
                    GpuExpr::Swizzle {
                        base: Box::new(GpuExpr::Param(0)),
                        components: vec![0],
                    },
                    0.5,
                ),
                then_body: vec![GpuStmt::Return(Some(GpuExpr::Sample {
                    texture: Box::new(GpuExpr::Global(tex)),
                    sampler: Box::new(GpuExpr::Global(smp)),
                    mode: GpuSampleMode::Auto,
                    args: vec![GpuExpr::Param(0)],
                }))],
                else_body: vec![],
            },
            GpuStmt::Return(Some(GpuExpr::VectorCompose {
                size: GpuVecSize::Quad,
                scalar: GpuScalar::F32,
                args: vec![f32_lit(0.0)],
            })),
        ],
    ));
    m.set_func_span(fs, sp(4, 1, 99));
    assert_divergent_deriv(&m, sp(4, 1, 99), "sample_level or sample_grad");
}

#[test]
fn divergent_derivative_in_loop_after_divergent_break_rejected() {
    let mut m = GpuModule::new("div_loop_break");
    let fs = m.add_function(frag_entry(
        "fs",
        vec![GpuParam {
            name: "x".into(),
            ty: GpuType::f32(),
            mutable: false,
            binding: Some(GpuIoBinding::Location(0)),
        }],
        vec![
            GpuStmt::Loop {
                body: vec![
                    GpuStmt::If {
                        cond: gt_f32(GpuExpr::Param(0), 0.5),
                        then_body: vec![GpuStmt::Break],
                        else_body: vec![],
                    },
                    GpuStmt::Let {
                        id: 0,
                        name: "d".into(),
                        ty: GpuType::f32(),
                        mutable: false,
                        init: GpuExpr::Math {
                            func: GpuMathFn::Dpdx,
                            args: vec![GpuExpr::Param(0)],
                        },
                    },
                    GpuStmt::Break,
                ],
                continuing: vec![],
            },
            GpuStmt::Return(Some(GpuExpr::VectorCompose {
                size: GpuVecSize::Quad,
                scalar: GpuScalar::F32,
                args: vec![f32_lit(0.0)],
            })),
        ],
    ));
    m.set_func_span(fs, sp(5, 2, 60));
    assert_divergent_deriv(&m, sp(5, 2, 60), "before branching");
}

#[test]
fn divergent_derivative_in_for_with_storage_cond_rejected() {
    let mut m = GpuModule::new("div_for_storage");
    let lim = storage_buf(&mut m, "limits", 0, 0, false, GpuType::u32());
    let fs = m.add_function(frag_entry(
        "fs",
        vec![GpuParam {
            name: "x".into(),
            ty: GpuType::f32(),
            mutable: false,
            binding: Some(GpuIoBinding::Location(0)),
        }],
        vec![
            GpuStmt::For {
                init: Some(Box::new(GpuStmt::Let {
                    id: 0,
                    name: "i".into(),
                    ty: GpuType::u32(),
                    mutable: true,
                    init: u32_lit(0),
                })),
                cond: GpuExpr::Binary {
                    op: GpuBinaryOp::Lt,
                    lhs: Box::new(GpuExpr::Local(0)),
                    rhs: Box::new(GpuExpr::Index {
                        base: Box::new(GpuExpr::Global(lim)),
                        index: Box::new(u32_lit(0)),
                    }),
                },
                step: Some(Box::new(GpuStmt::Assign {
                    target: GpuPlace {
                        root: GpuPlaceRoot::Local(0),
                        projections: vec![],
                    },
                    value: GpuExpr::Binary {
                        op: GpuBinaryOp::Add,
                        lhs: Box::new(GpuExpr::Local(0)),
                        rhs: Box::new(u32_lit(1)),
                    },
                })),
                body: vec![GpuStmt::Let {
                    id: 1,
                    name: "d".into(),
                    ty: GpuType::f32(),
                    mutable: false,
                    init: GpuExpr::Math {
                        func: GpuMathFn::Dpdy,
                        args: vec![GpuExpr::Param(0)],
                    },
                }],
            },
            GpuStmt::Return(Some(GpuExpr::VectorCompose {
                size: GpuVecSize::Quad,
                scalar: GpuScalar::F32,
                args: vec![f32_lit(0.0)],
            })),
        ],
    ));
    m.set_func_span(fs, sp(6, 0, 90));
    assert_divergent_deriv(&m, sp(6, 0, 90), "before branching");
}

#[test]
fn divergent_derivative_in_ifelse_expr_rejected() {
    let mut m = GpuModule::new("div_ifelse_expr");
    let fs = m.add_function(frag_entry(
        "fs",
        vec![GpuParam {
            name: "x".into(),
            ty: GpuType::f32(),
            mutable: false,
            binding: Some(GpuIoBinding::Location(0)),
        }],
        vec![GpuStmt::Return(Some(GpuExpr::VectorCompose {
            size: GpuVecSize::Quad,
            scalar: GpuScalar::F32,
            args: vec![GpuExpr::IfElse {
                ty: GpuType::f32(),
                cond: Box::new(gt_f32(GpuExpr::Param(0), 0.0)),
                then_body: vec![],
                then_value: Box::new(GpuExpr::Math {
                    func: GpuMathFn::Fwidth,
                    args: vec![GpuExpr::Param(0)],
                }),
                else_body: vec![],
                else_value: Box::new(f32_lit(0.0)),
            }],
        }))],
    ));
    m.set_func_span(fs, sp(7, 1, 70));
    assert_divergent_deriv(&m, sp(7, 1, 70), "before branching");
}

#[test]
fn divergent_derivative_after_early_return_rejected() {
    let mut m = GpuModule::new("div_after_ret");
    let fs = m.add_function(frag_entry(
        "fs",
        vec![GpuParam {
            name: "x".into(),
            ty: GpuType::f32(),
            mutable: false,
            binding: Some(GpuIoBinding::Location(0)),
        }],
        vec![
            GpuStmt::If {
                cond: gt_f32(GpuExpr::Param(0), 0.5),
                then_body: vec![GpuStmt::Return(Some(GpuExpr::VectorCompose {
                    size: GpuVecSize::Quad,
                    scalar: GpuScalar::F32,
                    args: vec![f32_lit(1.0)],
                }))],
                else_body: vec![],
            },
            GpuStmt::Return(Some(GpuExpr::VectorCompose {
                size: GpuVecSize::Quad,
                scalar: GpuScalar::F32,
                args: vec![GpuExpr::Math {
                    func: GpuMathFn::Dpdx,
                    args: vec![GpuExpr::Param(0)],
                }],
            })),
        ],
    ));
    m.set_func_span(fs, sp(8, 3, 45));
    assert_divergent_deriv(&m, sp(8, 3, 45), "before branching");
}

#[test]
fn divergent_derivative_after_discard_rejected() {
    let mut m = GpuModule::new("div_after_discard");
    let fs = m.add_function(frag_entry(
        "fs",
        vec![GpuParam {
            name: "x".into(),
            ty: GpuType::f32(),
            mutable: false,
            binding: Some(GpuIoBinding::Location(0)),
        }],
        vec![
            GpuStmt::If {
                cond: gt_f32(GpuExpr::Param(0), 0.5),
                then_body: vec![GpuStmt::Discard],
                else_body: vec![],
            },
            GpuStmt::Return(Some(GpuExpr::VectorCompose {
                size: GpuVecSize::Quad,
                scalar: GpuScalar::F32,
                args: vec![GpuExpr::Math {
                    func: GpuMathFn::Dpdx,
                    args: vec![GpuExpr::Param(0)],
                }],
            })),
        ],
    ));
    m.set_func_span(fs, sp(9, 10, 50));
    assert_divergent_deriv(&m, sp(9, 10, 50), "before branching");
}

#[test]
fn divergent_derivative_via_helper_call_reports_caller_span() {
    let mut m = GpuModule::new("div_helper_call");
    let helper = m.add_function(GpuFunction {
        name: "grad_x".into(),
        params: vec![GpuParam {
            name: "x".into(),
            ty: GpuType::f32(),
            mutable: false,
            binding: None,
        }],
        ret: GpuReturn {
            ty: GpuType::f32(),
            binding: None,
        },
        stage: None,
        workgroup_size: None,
        body: vec![GpuStmt::Return(Some(GpuExpr::Math {
            func: GpuMathFn::Dpdx,
            args: vec![GpuExpr::Param(0)],
        }))],
    });
    m.set_func_span(helper, sp(1, 1, 10));
    let fs = m.add_function(frag_entry(
        "fs",
        vec![GpuParam {
            name: "x".into(),
            ty: GpuType::f32(),
            mutable: false,
            binding: Some(GpuIoBinding::Location(0)),
        }],
        vec![
            GpuStmt::If {
                cond: gt_f32(GpuExpr::Param(0), 0.5),
                then_body: vec![GpuStmt::Return(Some(GpuExpr::VectorCompose {
                    size: GpuVecSize::Quad,
                    scalar: GpuScalar::F32,
                    args: vec![GpuExpr::Call {
                        func: helper,
                        args: vec![GpuExpr::Param(0)],
                    }],
                }))],
                else_body: vec![],
            },
            GpuStmt::Return(Some(GpuExpr::VectorCompose {
                size: GpuVecSize::Quad,
                scalar: GpuScalar::F32,
                args: vec![f32_lit(0.0)],
            })),
        ],
    ));
    m.set_func_span(fs, sp(1, 20, 80));
    assert_divergent_deriv(&m, sp(1, 20, 80), "before branching");
}

#[test]
fn divergent_derivative_inside_helper_branching_on_storage_rejected() {
    let mut m = GpuModule::new("div_helper_storage");
    let flags = storage_buf(&mut m, "flags", 0, 0, false, GpuType::u32());
    let helper = m.add_function(GpuFunction {
        name: "maybe_grad".into(),
        params: vec![GpuParam {
            name: "x".into(),
            ty: GpuType::f32(),
            mutable: false,
            binding: None,
        }],
        ret: GpuReturn {
            ty: GpuType::f32(),
            binding: None,
        },
        stage: None,
        workgroup_size: None,
        body: vec![
            GpuStmt::If {
                cond: GpuExpr::Binary {
                    op: GpuBinaryOp::Eq,
                    lhs: Box::new(GpuExpr::Index {
                        base: Box::new(GpuExpr::Global(flags)),
                        index: Box::new(u32_lit(0)),
                    }),
                    rhs: Box::new(u32_lit(1)),
                },
                then_body: vec![GpuStmt::Return(Some(GpuExpr::Math {
                    func: GpuMathFn::Fwidth,
                    args: vec![GpuExpr::Param(0)],
                }))],
                else_body: vec![],
            },
            GpuStmt::Return(Some(f32_lit(0.0))),
        ],
    });
    m.set_func_span(helper, sp(2, 12, 48));
    m.add_function(frag_entry(
        "fs",
        vec![GpuParam {
            name: "x".into(),
            ty: GpuType::f32(),
            mutable: false,
            binding: Some(GpuIoBinding::Location(0)),
        }],
        vec![GpuStmt::Return(Some(GpuExpr::VectorCompose {
            size: GpuVecSize::Quad,
            scalar: GpuScalar::F32,
            args: vec![GpuExpr::Call {
                func: helper,
                args: vec![GpuExpr::Param(0)],
            }],
        }))],
    ));
    assert_divergent_deriv(&m, sp(2, 12, 48), "before branching");
}

#[test]
fn divergent_sample_inside_helper_via_non_uniform_param_rejected() {
    let mut m = GpuModule::new("div_helper_param");
    let tex = tex_2d(&mut m, "t", 0, 0);
    let smp = sampler_color(&mut m, "s", 0, 1);
    let helper = m.add_function(GpuFunction {
        name: "cond_sample".into(),
        params: vec![
            GpuParam {
                name: "cond".into(),
                ty: GpuType::bool(),
                mutable: false,
                binding: None,
            },
            GpuParam {
                name: "uv".into(),
                ty: GpuType::vec2(),
                mutable: false,
                binding: None,
            },
        ],
        ret: GpuReturn {
            ty: GpuType::vec4(),
            binding: None,
        },
        stage: None,
        workgroup_size: None,
        body: vec![
            GpuStmt::If {
                cond: GpuExpr::Param(0),
                then_body: vec![GpuStmt::Return(Some(GpuExpr::Sample {
                    texture: Box::new(GpuExpr::Global(tex)),
                    sampler: Box::new(GpuExpr::Global(smp)),
                    mode: GpuSampleMode::Auto,
                    args: vec![GpuExpr::Param(1)],
                }))],
                else_body: vec![],
            },
            GpuStmt::Return(Some(GpuExpr::VectorCompose {
                size: GpuVecSize::Quad,
                scalar: GpuScalar::F32,
                args: vec![f32_lit(0.0)],
            })),
        ],
    });
    let fs = m.add_function(frag_entry(
        "fs",
        vec![GpuParam {
            name: "uv".into(),
            ty: GpuType::vec2(),
            mutable: false,
            binding: Some(GpuIoBinding::Location(0)),
        }],
        vec![GpuStmt::Return(Some(GpuExpr::Call {
            func: helper,
            args: vec![
                gt_f32(
                    GpuExpr::Swizzle {
                        base: Box::new(GpuExpr::Param(0)),
                        components: vec![0],
                    },
                    0.5,
                ),
                GpuExpr::Param(0),
            ],
        }))],
    ));
    m.set_func_span(fs, sp(3, 5, 55));
    assert_divergent_deriv(&m, sp(3, 5, 55), "sample_level or sample_grad");
}

#[test]
fn uniform_branch_derivative_and_sample_allowed() {
    let mut m = GpuModule::new("uni_deriv_ok");
    let u = uniform_f32(&mut m, "cfg", 0, 0);
    let tex = tex_2d(&mut m, "t", 0, 1);
    let smp = sampler_color(&mut m, "s", 0, 2);
    m.add_function(frag_entry(
        "fs",
        vec![GpuParam {
            name: "uv".into(),
            ty: GpuType::vec2(),
            mutable: false,
            binding: Some(GpuIoBinding::Location(0)),
        }],
        vec![
            GpuStmt::If {
                cond: gt_f32(
                    GpuExpr::Field {
                        base: Box::new(GpuExpr::Global(u)),
                        index: 0,
                    },
                    0.5,
                ),
                then_body: vec![GpuStmt::Return(Some(GpuExpr::Sample {
                    texture: Box::new(GpuExpr::Global(tex)),
                    sampler: Box::new(GpuExpr::Global(smp)),
                    mode: GpuSampleMode::Auto,
                    args: vec![GpuExpr::Param(0)],
                }))],
                else_body: vec![GpuStmt::Return(Some(GpuExpr::VectorCompose {
                    size: GpuVecSize::Quad,
                    scalar: GpuScalar::F32,
                    args: vec![
                        GpuExpr::Math {
                            func: GpuMathFn::Dpdx,
                            args: vec![GpuExpr::Param(0)],
                        },
                        GpuExpr::Math {
                            func: GpuMathFn::Dpdy,
                            args: vec![GpuExpr::Param(0)],
                        },
                    ],
                }))],
            },
            GpuStmt::Return(Some(GpuExpr::VectorCompose {
                size: GpuVecSize::Quad,
                scalar: GpuScalar::F32,
                args: vec![f32_lit(0.0)],
            })),
        ],
    ));
    compile_ok(&m);
}

#[test]
fn explicit_lod_sample_level_and_grad_allowed_in_divergent_branch() {
    let mut m = GpuModule::new("explicit_lod_ok");
    let tex = tex_2d(&mut m, "t", 0, 0);
    let smp = sampler_color(&mut m, "s", 0, 1);
    m.add_function(frag_entry(
        "fs",
        vec![GpuParam {
            name: "uv".into(),
            ty: GpuType::vec2(),
            mutable: false,
            binding: Some(GpuIoBinding::Location(0)),
        }],
        vec![
            GpuStmt::Let {
                id: 0,
                name: "dx".into(),
                ty: GpuType::vec2(),
                mutable: false,
                init: GpuExpr::Math {
                    func: GpuMathFn::Dpdx,
                    args: vec![GpuExpr::Param(0)],
                },
            },
            GpuStmt::Let {
                id: 1,
                name: "dy".into(),
                ty: GpuType::vec2(),
                mutable: false,
                init: GpuExpr::Math {
                    func: GpuMathFn::Dpdy,
                    args: vec![GpuExpr::Param(0)],
                },
            },
            GpuStmt::If {
                cond: gt_f32(
                    GpuExpr::Swizzle {
                        base: Box::new(GpuExpr::Param(0)),
                        components: vec![0],
                    },
                    0.5,
                ),
                then_body: vec![GpuStmt::Return(Some(GpuExpr::Sample {
                    texture: Box::new(GpuExpr::Global(tex)),
                    sampler: Box::new(GpuExpr::Global(smp)),
                    mode: GpuSampleMode::Level,
                    args: vec![GpuExpr::Param(0), f32_lit(0.0)],
                }))],
                else_body: vec![GpuStmt::Return(Some(GpuExpr::Sample {
                    texture: Box::new(GpuExpr::Global(tex)),
                    sampler: Box::new(GpuExpr::Global(smp)),
                    mode: GpuSampleMode::Gradient,
                    args: vec![GpuExpr::Param(0), GpuExpr::Local(0), GpuExpr::Local(1)],
                }))],
            },
            GpuStmt::Return(Some(GpuExpr::VectorCompose {
                size: GpuVecSize::Quad,
                scalar: GpuScalar::F32,
                args: vec![f32_lit(0.0)],
            })),
        ],
    ));
    compile_ok(&m);
}

#[test]
fn derivative_hoisted_before_divergent_branch_allowed() {
    let mut m = GpuModule::new("hoisted_deriv_ok");
    m.add_function(frag_entry(
        "fs",
        vec![GpuParam {
            name: "uv".into(),
            ty: GpuType::vec2(),
            mutable: false,
            binding: Some(GpuIoBinding::Location(0)),
        }],
        vec![
            GpuStmt::Let {
                id: 0,
                name: "w".into(),
                ty: GpuType::vec2(),
                mutable: false,
                init: GpuExpr::Math {
                    func: GpuMathFn::Fwidth,
                    args: vec![GpuExpr::Param(0)],
                },
            },
            GpuStmt::If {
                cond: gt_f32(
                    GpuExpr::Swizzle {
                        base: Box::new(GpuExpr::Param(0)),
                        components: vec![0],
                    },
                    0.5,
                ),
                then_body: vec![GpuStmt::Return(Some(GpuExpr::VectorCompose {
                    size: GpuVecSize::Quad,
                    scalar: GpuScalar::F32,
                    args: vec![GpuExpr::Local(0), f32_lit(0.0), f32_lit(1.0)],
                }))],
                else_body: vec![],
            },
            GpuStmt::Return(Some(GpuExpr::VectorCompose {
                size: GpuVecSize::Quad,
                scalar: GpuScalar::F32,
                args: vec![f32_lit(0.0)],
            })),
        ],
    ));
    compile_ok(&m);
}

#[test]
fn derivative_uniformity_ignores_unused_compute_helper() {
    // Non-uniform derivative inside a helper NOT called by any fragment stage is ignored by
    // validate_derivative_uniformity (validate_gpu_module rejects vertex/compute separately).
    let mut m = GpuModule::new("unused_helper");
    let lim = storage_buf(&mut m, "lim", 0, 0, false, GpuType::u32());
    m.add_function(GpuFunction {
        name: "dead_helper".into(),
        params: vec![GpuParam {
            name: "x".into(),
            ty: GpuType::f32(),
            mutable: false,
            binding: None,
        }],
        ret: GpuReturn {
            ty: GpuType::f32(),
            binding: None,
        },
        stage: None,
        workgroup_size: None,
        body: vec![
            GpuStmt::If {
                cond: GpuExpr::Binary {
                    op: GpuBinaryOp::Eq,
                    lhs: Box::new(GpuExpr::Index {
                        base: Box::new(GpuExpr::Global(lim)),
                        index: Box::new(u32_lit(0)),
                    }),
                    rhs: Box::new(u32_lit(1)),
                },
                then_body: vec![GpuStmt::Return(Some(GpuExpr::Math {
                    func: GpuMathFn::Dpdx,
                    args: vec![GpuExpr::Param(0)],
                }))],
                else_body: vec![],
            },
            GpuStmt::Return(Some(f32_lit(0.0))),
        ],
    });
    assert!(validate_derivative_uniformity(&m).is_ok());
}

#[test]
fn sample_compare_allowed_in_divergent_branch() {
    let mut m = GpuModule::new("cmp_div_ok");
    let depth = m.add_global(GpuGlobalVar {
        name: "shadow".into(),
        group: 0,
        binding: 0,
        space: GpuAddressSpace::Handle,
        ty: GpuType::Texture(GpuTextureKind::Depth2d),
        source_table: None,
        source_column: None,
    });
    let smp = m.add_global(GpuGlobalVar {
        name: "shadow_smp".into(),
        group: 0,
        binding: 1,
        space: GpuAddressSpace::Handle,
        ty: GpuType::Sampler { comparison: true },
        source_table: None,
        source_column: None,
    });
    m.add_function(frag_entry(
        "fs",
        vec![GpuParam {
            name: "uv".into(),
            ty: GpuType::vec2(),
            mutable: false,
            binding: Some(GpuIoBinding::Location(0)),
        }],
        vec![
            GpuStmt::If {
                cond: bool_lit(true),
                then_body: vec![GpuStmt::Return(Some(GpuExpr::VectorCompose {
                    size: GpuVecSize::Quad,
                    scalar: GpuScalar::F32,
                    args: vec![GpuExpr::Sample {
                        texture: Box::new(GpuExpr::Global(depth)),
                        sampler: Box::new(GpuExpr::Global(smp)),
                        mode: GpuSampleMode::Compare,
                        args: vec![GpuExpr::Param(0), f32_lit(0.5)],
                    }],
                }))],
                else_body: vec![],
            },
            GpuStmt::Return(Some(GpuExpr::VectorCompose {
                size: GpuVecSize::Quad,
                scalar: GpuScalar::F32,
                args: vec![f32_lit(0.0)],
            })),
        ],
    ));
    compile_ok(&m);
}

// =============================================================================
// 6. 20-scene GPU cost-model benchmark suite
// =============================================================================

fn build_memory_heavy_pass(m: &mut GpuModule, name: &str, reads: usize, elem: GpuType, loop_wrap: bool) {
    let mut srcs = Vec::new();
    let base = m.globals.len() as u32;
    for i in 0..reads {
        srcs.push(storage_buf(m, &format!("{name}_r{i}"), 0, base + i as u32, false, elem.clone()));
    }
    let dst = storage_buf(m, &format!("{name}_w"), 0, base + reads as u32, true, elem);
    let mut sum = idx_expr(srcs[0]);
    for &s in &srcs[1..] {
        sum = GpuExpr::Binary {
            op: GpuBinaryOp::Add,
            lhs: Box::new(sum),
            rhs: Box::new(idx_expr(s)),
        };
    }
    let write_stmt = GpuStmt::Assign {
        target: place_global_idx(dst, gid_x()),
        value: sum,
    };
    let body = if loop_wrap {
        vec![GpuStmt::Loop {
            body: vec![write_stmt, GpuStmt::Break],
            continuing: vec![],
        }]
    } else {
        vec![write_stmt]
    };
    m.add_function(compute_1d(name, body));
}

fn build_compute_heavy_pass(m: &mut GpuModule, name: &str, iters: usize, sfu_depth: usize) {
    let base = m.globals.len() as u32;
    let dst = storage_buf(m, &format!("{name}_w"), 0, base, true, GpuType::vec4());
    let mut stmts = vec![GpuStmt::Let {
        id: 0,
        name: "acc".into(),
        ty: GpuType::vec4(),
        mutable: true,
        init: GpuExpr::VectorCompose {
            size: GpuVecSize::Quad,
            scalar: GpuScalar::F32,
            args: vec![f32_lit(0.5)],
        },
    }];
    let mut inner = Vec::new();
    for _ in 0..sfu_depth {
        inner.push(GpuStmt::Assign {
            target: GpuPlace {
                root: GpuPlaceRoot::Local(0),
                projections: vec![],
            },
            value: GpuExpr::Math {
                func: GpuMathFn::Sin,
                args: vec![GpuExpr::Math {
                    func: GpuMathFn::Exp2,
                    args: vec![GpuExpr::Math {
                        func: GpuMathFn::Acos,
                        args: vec![GpuExpr::Math {
                            func: GpuMathFn::Log,
                            args: vec![GpuExpr::Math {
                                func: GpuMathFn::Asin,
                                args: vec![GpuExpr::Local(0)],
                            }],
                        }],
                    }],
                }],
            },
        });
    }
    for _ in 0..iters {
        stmts.push(GpuStmt::Loop {
            body: inner.clone(),
            continuing: vec![],
        });
    }
    stmts.push(GpuStmt::Assign {
        target: place_global_idx(dst, gid_x()),
        value: GpuExpr::Local(0),
    });
    m.add_function(compute_1d(name, stmts));
}

fn build_texture_heavy_pass(m: &mut GpuModule, name: &str, taps: usize) {
    let base = m.globals.len() as u32;
    let tex = tex_2d(m, &format!("{name}_t"), 0, base);
    let smp = sampler_color(m, &format!("{name}_s"), 0, base + 1);
    let mut body = Vec::new();
    let mut acc = GpuExpr::VectorCompose {
        size: GpuVecSize::Quad,
        scalar: GpuScalar::F32,
        args: vec![f32_lit(0.0)],
    };
    for _ in 0..taps {
        acc = GpuExpr::Binary {
            op: GpuBinaryOp::Add,
            lhs: Box::new(acc),
            rhs: Box::new(GpuExpr::Sample {
                texture: Box::new(GpuExpr::Global(tex)),
                sampler: Box::new(GpuExpr::Global(smp)),
                mode: GpuSampleMode::Auto,
                args: vec![GpuExpr::Param(0)],
            }),
        };
    }
    body.push(GpuStmt::Return(Some(acc)));
    m.add_function(frag_entry(
        name,
        vec![GpuParam {
            name: "uv".into(),
            ty: GpuType::vec2(),
            mutable: false,
            binding: Some(GpuIoBinding::Location(0)),
        }],
        body,
    ));
}

fn build_occupancy_limited_pass(m: &mut GpuModule, name: &str, live_vec4s: usize, shared_len: u32) {
    let base = m.globals.len() as u32;
    let dst = storage_buf(m, &format!("{name}_w"), 0, base, true, GpuType::vec4());
    let mut body = Vec::new();
    let shared_id = if shared_len > 0 {
        Some(m.add_workgroup_var(
            format!("{name}_sh"),
            GpuType::array(GpuType::vec4(), shared_len),
        ))
    } else {
        None
    };
    for i in 0..live_vec4s {
        body.push(GpuStmt::Let {
            id: i as u32,
            name: format!("r{i}"),
            ty: GpuType::vec4(),
            mutable: false,
            init: GpuExpr::VectorCompose {
                size: GpuVecSize::Quad,
                scalar: GpuScalar::F32,
                args: vec![f32_lit(i as f32)],
            },
        });
    }
    let mut acc = if live_vec4s > 0 {
        GpuExpr::Local(0)
    } else {
        GpuExpr::VectorCompose {
            size: GpuVecSize::Quad,
            scalar: GpuScalar::F32,
            args: vec![f32_lit(1.0)],
        }
    };
    for i in 1..live_vec4s {
        acc = GpuExpr::Binary {
            op: GpuBinaryOp::Add,
            lhs: Box::new(acc),
            rhs: Box::new(GpuExpr::Local(i as u32)),
        };
    }
    if let Some(sh) = shared_id {
        acc = GpuExpr::Binary {
            op: GpuBinaryOp::Add,
            lhs: Box::new(acc),
            rhs: Box::new(GpuExpr::Index {
                base: Box::new(GpuExpr::Global(sh)),
                index: Box::new(u32_lit(0)),
            }),
        };
    }
    body.push(GpuStmt::Assign {
        target: place_global_idx(dst, gid_x()),
        value: acc,
    });
    let mut f = compute_1d(name, body);
    f.workgroup_size = Some([256, 1, 1]);
    m.add_function(f);
}

#[test]
fn cost_model_20_scenes_ranking_and_bottleneck_accuracy() {
    struct Scene {
        name: &'static str,
        module: GpuModule,
        config: GpuCostConfig,
        expected: GpuBottleneckKind,
    }

    let mut scenes = Vec::new();

    // Scenes 1-4: Memory-bound (high global bandwidth, minimal ALU) on fast-transfer config
    for (idx, (reads, loop_wrap)) in [(4, false), (6, false), (3, true), (5, true)].into_iter().enumerate() {
        let mut m = GpuModule::new(format!("mem_{idx}"));
        build_memory_heavy_pass(&mut m, "pass", reads, GpuType::vec4(), loop_wrap);
        let cfg = GpuCostConfig {
            transfer_bandwidth_bps: 1.0e12, // isolate GPU pipe bottleneck
            ..GpuCostConfig::default()
        };
        scenes.push(Scene {
            name: match idx {
                0 => "mem_stream_4x_vec4",
                1 => "mem_stream_6x_vec4",
                2 => "mem_gather_3x_loop",
                _ => "mem_gather_5x_loop",
            },
            module: m,
            config: cfg,
            expected: GpuBottleneckKind::MemoryBound,
        });
    }

    // Scenes 5-8: Compute-bound (deep transcendental SFU loops)
    for (idx, (iters, depth)) in [(2, 12), (4, 8), (3, 10), (5, 6)].into_iter().enumerate() {
        let mut m = GpuModule::new(format!("cmp_{idx}"));
        build_compute_heavy_pass(&mut m, "pass", iters, depth);
        let cfg = GpuCostConfig {
            transfer_bandwidth_bps: 1.0e12,
            ..GpuCostConfig::default()
        };
        scenes.push(Scene {
            name: match idx {
                0 => "cmp_sfu_2x12",
                1 => "cmp_sfu_4x8",
                2 => "cmp_sfu_3x10",
                _ => "cmp_sfu_5x6",
            },
            module: m,
            config: cfg,
            expected: GpuBottleneckKind::ComputeBound,
        });
    }

    // Scenes 9-12: Texture-bound (heavy multi-tap fragment sampling)
    for (idx, taps) in [12, 16, 20, 24].into_iter().enumerate() {
        let mut m = GpuModule::new(format!("tex_{idx}"));
        build_texture_heavy_pass(&mut m, "pass", taps);
        let cfg = GpuCostConfig {
            transfer_bandwidth_bps: 1.0e12,
            gpu_tex_samples_per_s: 20.0e9,
            ..GpuCostConfig::default()
        };
        scenes.push(Scene {
            name: match idx {
                0 => "tex_blur_12tap",
                1 => "tex_ssao_16tap",
                2 => "tex_bloom_20tap",
                _ => "tex_vol_24tap",
            },
            module: m,
            config: cfg,
            expected: GpuBottleneckKind::TextureBound,
        });
    }

    // Scenes 13-16: Transfer-bound (huge staging buffers, tiny shader work, slow PCIe link)
    for (idx, reads) in [2, 3, 4, 6].into_iter().enumerate() {
        let mut m = GpuModule::new(format!("xfer_{idx}"));
        build_memory_heavy_pass(&mut m, "pass", reads, GpuType::mat4(), false);
        let cfg = GpuCostConfig {
            transfer_bandwidth_bps: 6.0e9,
            gpu_mem_bandwidth_bps: 800.0e9,
            ..GpuCostConfig::default()
        };
        scenes.push(Scene {
            name: match idx {
                0 => "xfer_mat4_2x",
                1 => "xfer_mat4_3x",
                2 => "xfer_mat4_4x",
                _ => "xfer_mat4_6x",
            },
            module: m,
            config: cfg,
            expected: GpuBottleneckKind::TransferBound,
        });
    }

    // Scenes 17-20: Occupancy-limited (high live registers or massive shared memory)
    for (idx, (regs, shared)) in [(32, 0), (40, 0), (6, 2560), (4, 3072)].into_iter().enumerate() {
        let mut m = GpuModule::new(format!("occ_{idx}"));
        build_occupancy_limited_pass(&mut m, "pass", regs, shared);
        let cfg = GpuCostConfig {
            transfer_bandwidth_bps: 1.0e12,
            ..GpuCostConfig::default()
        };
        scenes.push(Scene {
            name: match idx {
                0 => "occ_regs_131",
                1 => "occ_regs_163",
                2 => "occ_shared_40kb",
                _ => "occ_shared_48kb",
            },
            module: m,
            config: cfg,
            expected: GpuBottleneckKind::OccupancyLimited,
        });
    }

    assert_eq!(scenes.len(), 20);
    let mut hits = 0usize;
    for scene in &scenes {
        let report = analyze_gpu_cost(&scene.module, &scene.config);
        assert!(report.is_estimate);
        assert_eq!(report.passes.len(), 1);
        let p = &report.passes[0];
        assert!(p.is_estimate);
        if p.bottleneck == scene.expected {
            hits += 1;
        } else {
            eprintln!(
                "scene {} predicted {:?} expected {:?} (mem={:.1} cmp={:.1} tex={:.1} xfer={:.1} occ={:.2} regs={} sh={})",
                scene.name, p.bottleneck, scene.expected, p.est_memory_ns, p.est_compute_ns, p.est_texture_ns, p.est_transfer_ns, p.estimated_occupancy, p.estimated_live_registers, p.workgroup_shared_bytes
            );
        }
    }
    assert!(
        hits >= 18,
        "20-scene bottleneck accuracy {hits}/20 below 18/20 target"
    );
}

#[test]
fn cost_model_multipass_ranking_pruning_json_table_and_timestamp_hook() {
    let mut m = GpuModule::new("multi_pass_cost");
    m.add_soa_vertex_column(GpuSoaVertexColumn {
        table_name: "verts".into(),
        column_name: "pos".into(),
        elem_ty: GpuType::vec3(),
        vertex_location: Some(0),
        referenced: true,
    });
    m.add_soa_vertex_column(GpuSoaVertexColumn {
        table_name: "verts".into(),
        column_name: "unused_uv".into(),
        elem_ty: GpuType::vec2(),
        vertex_location: None,
        referenced: false,
    });
    m.add_soa_vertex_column(GpuSoaVertexColumn {
        table_name: "verts".into(),
        column_name: "unused_tangent".into(),
        elem_ty: GpuType::vec4(),
        vertex_location: None,
        referenced: false,
    });

    build_memory_heavy_pass(&mut m, "light_copy", 1, GpuType::f32(), false);
    build_compute_heavy_pass(&mut m, "heavy_raymarch", 3, 12);

    let mut report = analyze_gpu_cost(&m, &GpuCostConfig::default());
    let ranked = report.rank_bottlenecks();
    assert_eq!(ranked[0].pass_name, "heavy_raymarch");
    assert_eq!(ranked[1].pass_name, "light_copy");
    assert_eq!(ranked[0].pruned_columns, 2);
    assert_eq!(ranked[0].pruned_bytes_saved_per_vertex, 24);
    assert!(ranked[0].breakeven_dispatch_invocations < ranked[1].breakeven_dispatch_invocations);

    let json = report.to_json();
    assert!(json.contains("\"estimate\":true"));
    assert!(json.contains("\"measured_gpu_ns\":null"));
    assert!(json.contains("\"pruned_bytes_saved_per_vertex\":24"));

    assert!(report.attach_timestamp_ns("light_copy", 9_999_999));
    assert!(!report.attach_timestamp_ns("missing_pass", 1));
    let reranked = report.rank_bottlenecks();
    assert_eq!(reranked[0].pass_name, "light_copy");
    let json2 = report.to_json();
    assert!(json2.contains("\"measured_gpu_ns\":9999999"));

    let table = report.render_table();
    assert!(table.contains("static estimate=true"));
    assert!(table.contains("light_copy"));
    assert!(table.contains("heavy_raymarch"));
    assert!(table.contains("10000.0"));
}

#[test]
fn cost_model_loop_multiplier_scales_ops_and_bandwidth() {
    let mut m = GpuModule::new("loop_scale");
    build_memory_heavy_pass(&mut m, "p", 1, GpuType::vec4(), true);
    let r1 = analyze_gpu_cost(
        &m,
        &GpuCostConfig {
            loop_trip_estimate: 1,
            ..GpuCostConfig::default()
        },
    );
    let r8 = analyze_gpu_cost(
        &m,
        &GpuCostConfig {
            loop_trip_estimate: 8,
            ..GpuCostConfig::default()
        },
    );
    assert_eq!(
        r8.passes[0].memory_read_bytes_per_invocation,
        r1.passes[0].memory_read_bytes_per_invocation * 8
    );
    assert_eq!(
        r8.passes[0].memory_write_bytes_per_invocation,
        r1.passes[0].memory_write_bytes_per_invocation * 8
    );
}
