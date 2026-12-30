//! Integration tests for `slime-gpu` layouts, validation, SoA manifests, and Naga emission.

use slime_gpu::*;

fn make_particle_arena_graphics_module() -> (GpuModule, GpuFuncId, GpuFuncId) {
    let mut m = GpuModule::new("particle_arena_gfx");

    // Camera { view_proj: mat4, time: f32 }
    let camera_ty = m.add_struct(GpuStructDef {
        name: "Camera".into(),
        is_copy: true,
        fields: vec![
            GpuStructField {
                name: "view_proj".into(),
                ty: GpuType::mat4(),
                binding: None,
            },
            GpuStructField {
                name: "time".into(),
                ty: GpuType::f32(),
                binding: None,
            },
        ],
    });

    // ParticleVarying { @builtin(position) clip_pos: vec4, @location(0) uv: vec2, @location(1) color: vec4 }
    let varying_ty = m.add_struct(GpuStructDef {
        name: "ParticleVarying".into(),
        is_copy: true,
        fields: vec![
            GpuStructField {
                name: "clip_pos".into(),
                ty: GpuType::vec4(),
                binding: Some(GpuIoBinding::Builtin(GpuBuiltin::Position)),
            },
            GpuStructField {
                name: "uv".into(),
                ty: GpuType::vec2(),
                binding: Some(GpuIoBinding::Location(0)),
            },
            GpuStructField {
                name: "color".into(),
                ty: GpuType::vec4(),
                binding: Some(GpuIoBinding::Location(1)),
            },
        ],
    });

    // @uniform cam: Camera
    let cam_global = m.add_global(GpuGlobalVar {
        name: "cam".into(),
        group: 0,
        binding: 0,
        space: GpuAddressSpace::Uniform,
        ty: GpuType::Struct(camera_ty),
        source_table: None,
        source_column: None,
    });

    // Zero-copy SoA vertex columns from table<Particle> (`vel` pruned!).
    m.add_soa_vertex_column(GpuSoaVertexColumn {
        table_name: "particles".into(),
        column_name: "pos".into(),
        elem_ty: GpuType::vec2(),
        vertex_location: Some(0),
        referenced: true,
    });
    m.add_soa_vertex_column(GpuSoaVertexColumn {
        table_name: "particles".into(),
        column_name: "vel".into(),
        elem_ty: GpuType::vec2(),
        vertex_location: None,
        referenced: false,
    });
    m.add_soa_vertex_column(GpuSoaVertexColumn {
        table_name: "particles".into(),
        column_name: "life".into(),
        elem_ty: GpuType::f32(),
        vertex_location: Some(1),
        referenced: true,
    });
    m.add_soa_vertex_column(GpuSoaVertexColumn {
        table_name: "particles".into(),
        column_name: "color".into(),
        elem_ty: GpuType::vec4(),
        vertex_location: Some(2),
        referenced: true,
    });

    // Shared pure helper: fn fade_color(color: vec4, opacity: f32) -> vec4
    let fade_color = m.add_function(GpuFunction {
        name: "fade_color".into(),
        params: vec![
            GpuParam {
                mutable: false,
                name: "color".into(),
                ty: GpuType::vec4(),
                binding: None,
            },
            GpuParam {
                mutable: false,
                name: "opacity".into(),
                ty: GpuType::f32(),
                binding: None,
            },
        ],
        ret: GpuReturn {
            ty: GpuType::vec4(),
            binding: None,
        },
        stage: None,
        workgroup_size: None,
        body: vec![GpuStmt::Return(Some(GpuExpr::VectorCompose {
            size: GpuVecSize::Quad,
            scalar: GpuScalar::F32,
            args: vec![
                GpuExpr::Swizzle {
                    base: Box::new(GpuExpr::Param(0)),
                    components: vec![0, 1, 2],
                },
                GpuExpr::Math {
                    func: GpuMathFn::Clamp,
                    args: vec![
                        GpuExpr::Binary {
                            op: GpuBinaryOp::Mul,
                            lhs: Box::new(GpuExpr::Swizzle {
                                base: Box::new(GpuExpr::Param(0)),
                                components: vec![3],
                            }),
                            rhs: Box::new(GpuExpr::Param(1)),
                        },
                        GpuExpr::Literal(GpuLiteral::F32(0.0)),
                        GpuExpr::Literal(GpuLiteral::F32(1.0)),
                    ],
                },
            ],
        }))],
    });

    // @gpu(vertex) particle_vert
    let vert_id = m.add_function(GpuFunction {
        name: "particle_vert".into(),
        params: vec![
            GpuParam {
                mutable: false,
                name: "p_pos".into(),
                ty: GpuType::vec2(),
                binding: Some(GpuIoBinding::Location(0)),
            },
            GpuParam {
                mutable: false,
                name: "p_life".into(),
                ty: GpuType::f32(),
                binding: Some(GpuIoBinding::Location(1)),
            },
            GpuParam {
                mutable: false,
                name: "p_color".into(),
                ty: GpuType::vec4(),
                binding: Some(GpuIoBinding::Location(2)),
            },
            GpuParam {
                mutable: false,
                name: "vi".into(),
                ty: GpuType::u32(),
                binding: Some(GpuIoBinding::Builtin(GpuBuiltin::VertexIndex)),
            },
        ],
        ret: GpuReturn {
            ty: GpuType::Struct(varying_ty),
            binding: None,
        },
        stage: Some(GpuStage::Vertex),
        workgroup_size: None,
        body: vec![
            GpuStmt::Let {
                id: 0,
                name: "corners".into(),
                ty: GpuType::array(GpuType::vec2(), 4),
                mutable: false,
                init: GpuExpr::ArrayCompose {
                    elem: GpuType::vec2(),
                    args: vec![
                        GpuExpr::VectorCompose {
                            size: GpuVecSize::Bi,
                            scalar: GpuScalar::F32,
                            args: vec![
                                GpuExpr::Literal(GpuLiteral::F32(-1.0)),
                                GpuExpr::Literal(GpuLiteral::F32(-1.0)),
                            ],
                        },
                        GpuExpr::VectorCompose {
                            size: GpuVecSize::Bi,
                            scalar: GpuScalar::F32,
                            args: vec![
                                GpuExpr::Literal(GpuLiteral::F32(1.0)),
                                GpuExpr::Literal(GpuLiteral::F32(-1.0)),
                            ],
                        },
                        GpuExpr::VectorCompose {
                            size: GpuVecSize::Bi,
                            scalar: GpuScalar::F32,
                            args: vec![
                                GpuExpr::Literal(GpuLiteral::F32(-1.0)),
                                GpuExpr::Literal(GpuLiteral::F32(1.0)),
                            ],
                        },
                        GpuExpr::VectorCompose {
                            size: GpuVecSize::Bi,
                            scalar: GpuScalar::F32,
                            args: vec![
                                GpuExpr::Literal(GpuLiteral::F32(1.0)),
                                GpuExpr::Literal(GpuLiteral::F32(1.0)),
                            ],
                        },
                    ],
                },
            },
            GpuStmt::Let {
                id: 1,
                name: "uv".into(),
                ty: GpuType::vec2(),
                mutable: false,
                init: GpuExpr::Index {
                    base: Box::new(GpuExpr::Local(0)),
                    index: Box::new(GpuExpr::Binary {
                        op: GpuBinaryOp::Rem,
                        lhs: Box::new(GpuExpr::Param(3)),
                        rhs: Box::new(GpuExpr::Literal(GpuLiteral::U32(4))),
                    }),
                },
            },
            GpuStmt::Let {
                id: 2,
                name: "world_pos".into(),
                ty: GpuType::vec2(),
                mutable: false,
                init: GpuExpr::Binary {
                    op: GpuBinaryOp::Add,
                    lhs: Box::new(GpuExpr::Param(0)),
                    rhs: Box::new(GpuExpr::Binary {
                        op: GpuBinaryOp::Mul,
                        lhs: Box::new(GpuExpr::Local(1)),
                        rhs: Box::new(GpuExpr::Literal(GpuLiteral::F32(4.0))),
                    }),
                },
            },
            GpuStmt::Return(Some(GpuExpr::StructCompose {
                struct_id: varying_ty,
                args: vec![
                    GpuExpr::Binary {
                        op: GpuBinaryOp::Mul,
                        lhs: Box::new(GpuExpr::Field {
                            base: Box::new(GpuExpr::Global(cam_global)),
                            index: 0,
                        }),
                        rhs: Box::new(GpuExpr::VectorCompose {
                            size: GpuVecSize::Quad,
                            scalar: GpuScalar::F32,
                            args: vec![
                                GpuExpr::Local(2),
                                GpuExpr::Literal(GpuLiteral::F32(0.0)),
                                GpuExpr::Literal(GpuLiteral::F32(1.0)),
                            ],
                        }),
                    },
                    GpuExpr::Local(1),
                    GpuExpr::Call {
                        func: fade_color,
                        args: vec![
                            GpuExpr::Param(2),
                            GpuExpr::Math {
                                func: GpuMathFn::Clamp,
                                args: vec![
                                    GpuExpr::Param(1),
                                    GpuExpr::Literal(GpuLiteral::F32(0.0)),
                                    GpuExpr::Literal(GpuLiteral::F32(1.0)),
                                ],
                            },
                        ],
                    },
                ],
            })),
        ],
    });

    // @gpu(fragment) particle_frag
    let frag_id = m.add_function(GpuFunction {
        name: "particle_frag".into(),
        params: vec![GpuParam {
            mutable: false,
            name: "input".into(),
            ty: GpuType::Struct(varying_ty),
            binding: None,
        }],
        ret: GpuReturn {
            ty: GpuType::vec4(),
            binding: Some(GpuIoBinding::Location(0)),
        },
        stage: Some(GpuStage::Fragment),
        workgroup_size: None,
        body: vec![
            GpuStmt::Let {
                id: 0,
                name: "edge".into(),
                ty: GpuType::f32(),
                mutable: false,
                init: GpuExpr::Math {
                    func: GpuMathFn::Clamp,
                    args: vec![
                        GpuExpr::Binary {
                            op: GpuBinaryOp::Sub,
                            lhs: Box::new(GpuExpr::Literal(GpuLiteral::F32(1.0))),
                            rhs: Box::new(GpuExpr::Math {
                                func: GpuMathFn::LengthSq,
                                args: vec![GpuExpr::Field {
                                    base: Box::new(GpuExpr::Param(0)),
                                    index: 1,
                                }],
                            }),
                        },
                        GpuExpr::Literal(GpuLiteral::F32(0.0)),
                        GpuExpr::Literal(GpuLiteral::F32(1.0)),
                    ],
                },
            },
            GpuStmt::Return(Some(GpuExpr::Call {
                func: fade_color,
                args: vec![
                    GpuExpr::Field {
                        base: Box::new(GpuExpr::Param(0)),
                        index: 2,
                    },
                    GpuExpr::Local(0),
                ],
            })),
        ],
    });

    (m, vert_id, frag_id)
}

#[test]
fn std140_and_std430_layouts_match_spec() {
    let mut m = GpuModule::new("layouts");

    let scalar = compute_type_layout(&m, &GpuType::f32(), LayoutRule::Std140).expect("f32");
    assert_eq!((scalar.size, scalar.align), (Some(4), 4));

    let v2 = compute_type_layout(&m, &GpuType::vec2(), LayoutRule::Std140).expect("vec2");
    assert_eq!((v2.size, v2.align), (Some(8), 8));

    let v3 = compute_type_layout(&m, &GpuType::vec3(), LayoutRule::Std430).expect("vec3");
    assert_eq!((v3.size, v3.align), (Some(12), 16));

    let v4 = compute_type_layout(&m, &GpuType::vec4(), LayoutRule::Std140).expect("vec4");
    assert_eq!((v4.size, v4.align), (Some(16), 16));

    // mat2: std430 = 8 B/col (size 16), std140 = 16 B/col (size 32, classic GLSL rounding).
    let m2_430 = compute_type_layout(&m, &GpuType::mat2(), LayoutRule::Std430).expect("mat2 430");
    let m2_140 = compute_type_layout(&m, &GpuType::mat2(), LayoutRule::Std140).expect("mat2 140");
    assert_eq!((m2_430.size, m2_430.align, m2_430.stride), (Some(16), 8, Some(8)));
    assert_eq!((m2_140.size, m2_140.align, m2_140.stride), (Some(32), 16, Some(16)));

    let m3 = compute_type_layout(&m, &GpuType::mat3(), LayoutRule::Std430).expect("mat3");
    assert_eq!((m3.size, m3.align, m3.stride), (Some(48), 16, Some(16)));

    let m4 = compute_type_layout(&m, &GpuType::mat4(), LayoutRule::Std140).expect("mat4");
    assert_eq!((m4.size, m4.align, m4.stride), (Some(64), 16, Some(16)));

    let arr_140 = compute_type_layout(&m, &GpuType::array(GpuType::f32(), 4), LayoutRule::Std140)
        .expect("arr 140");
    let arr_430 = compute_type_layout(&m, &GpuType::array(GpuType::f32(), 4), LayoutRule::Std430)
        .expect("arr 430");
    assert_eq!((arr_140.size, arr_140.stride), (Some(64), Some(16)));
    assert_eq!((arr_430.size, arr_430.stride), (Some(16), Some(4)));

    let cam_id = m.add_struct(GpuStructDef {
        name: "Camera".into(),
        is_copy: true,
        fields: vec![
            GpuStructField {
                name: "view_proj".into(),
                ty: GpuType::mat4(),
                binding: None,
            },
            GpuStructField {
                name: "time".into(),
                ty: GpuType::f32(),
                binding: None,
            },
        ],
    });
    let cam_140 = compute_struct_layout(&m, cam_id, LayoutRule::Std140).expect("cam std140");
    assert_eq!(cam_140.align, 16);
    assert_eq!(cam_140.size, Some(80));
    assert_eq!(cam_140.fields[0].offset, 0);
    assert_eq!(cam_140.fields[1].offset, 64);

    let pair_id = m.add_struct(GpuStructDef {
        name: "Pair".into(),
        is_copy: true,
        fields: vec![
            GpuStructField {
                name: "a".into(),
                ty: GpuType::f32(),
                binding: None,
            },
            GpuStructField {
                name: "b".into(),
                ty: GpuType::vec2(),
                binding: None,
            },
        ],
    });
    let pair_430 = compute_struct_layout(&m, pair_id, LayoutRule::Std430).expect("pair 430");
    assert_eq!((pair_430.size, pair_430.align), (Some(16), 8));
    assert_eq!(pair_430.fields[1].offset, 8);
    let pair_140 = compute_struct_layout(&m, pair_id, LayoutRule::Std140).expect("pair 140");
    assert_eq!((pair_140.size, pair_140.align), (Some(16), 16));
}

#[test]
fn particle_arena_vert_frag_emits_all_four_backends() {
    let (module, vert_id, frag_id) = make_particle_arena_graphics_module();
    validate_stage_link(&module, vert_id, frag_id).expect("stage link valid");

    let bundle = compile_gpu_module(&module, &BackendLimits::default(), &CompileOptions::default())
        .expect("particle arena graphics compile");

    // SoA manifest checks (`vel` pruned; pos=8 + life=4 + color=16 = 28 B/instance).
    assert_eq!(bundle.manifest.uniforms.len(), 1);
    assert_eq!(bundle.manifest.uniforms[0].byte_size, 80);
    assert_eq!(bundle.manifest.active_vertex_row_bytes(), 28);
    assert_eq!(bundle.manifest.logical_vertex_upload_bytes(100_000), 2_800_000);
    assert_eq!(bundle.manifest.dirty_vertex_upload_bytes(100_000, &["pos"]), 800_000);
    assert!(bundle
        .manifest
        .vertex_columns
        .iter()
        .any(|c| c.column_name == "vel" && !c.active));

    // Verify RFC 8259 JSON export matches runtime/slime-rt-web/slime_app.mjs schema.
    let manifest_json = bundle.manifest.to_json();
    assert!(manifest_json.contains("\"module_name\":\"particle_arena_gfx\""));
    assert!(manifest_json.contains("\"byte_size\":80"));
    assert!(manifest_json.contains("\"column_name\":\"vel\""));
    assert!(manifest_json.contains("\"active\":false"));
    assert!(manifest_json.contains("\"active_vertex_row_bytes\":28"));
    let escaped = serde_free_json_check(&manifest_json);
    assert!(escaped, "manifest.to_json() must be valid RFC 8259 JSON: {manifest_json}");

    // WGSL validated & round-tripped.
    assert!(bundle.shaders.wgsl.contains("fn fade_color("));
    assert!(bundle.shaders.wgsl.contains("@vertex"));
    assert!(bundle.shaders.wgsl.contains("@fragment"));

    // SPIR-V magic number 0x07230203.
    let spv = &bundle.shaders.spirv_words;
    assert!(spv.len() > 20);
    assert_eq!(spv[0], 0x0723_0203);
    assert_eq!(bundle.shaders.spirv_bytes().len(), spv.len() * 4);

    // MSL & HLSL emitted non-empty.
    assert!(bundle.shaders.msl.contains("vertex"));
    assert!(bundle.shaders.msl.contains("fragment"));
    assert!(bundle.shaders.hlsl.contains("particle_vert"));
    assert!(bundle.shaders.hlsl.contains("particle_frag"));
}

#[test]
fn compute_advect_particles_emits_all_four_backends() {
    let mut m = GpuModule::new("advect_compute");

    let sim_uniform = m.add_struct(GpuStructDef {
        name: "SimUniform".into(),
        is_copy: true,
        fields: vec![
            GpuStructField {
                name: "dt".into(),
                ty: GpuType::f32(),
                binding: None,
            },
            GpuStructField {
                name: "count".into(),
                ty: GpuType::u32(),
                binding: None,
            },
        ],
    });

    let cfg = m.add_global(GpuGlobalVar {
        name: "cfg".into(),
        group: 0,
        binding: 0,
        space: GpuAddressSpace::Uniform,
        ty: GpuType::Struct(sim_uniform),
        source_table: None,
        source_column: None,
    });
    let pos = m.add_global(GpuGlobalVar {
        name: "pos".into(),
        group: 0,
        binding: 1,
        space: GpuAddressSpace::StorageReadWrite,
        ty: GpuType::runtime_array(GpuType::vec2()),
        source_table: Some("particles".into()),
        source_column: Some("pos".into()),
    });
    let vel = m.add_global(GpuGlobalVar {
        name: "vel".into(),
        group: 0,
        binding: 2,
        space: GpuAddressSpace::StorageRead,
        ty: GpuType::runtime_array(GpuType::vec2()),
        source_table: Some("particles".into()),
        source_column: Some("vel".into()),
    });

    // @gpu(compute) @workgroup_size(64, 1, 1)
    // fn advect_particles(@builtin(global_invocation_id) gid: vec3u)
    m.add_function(GpuFunction {
        name: "advect_particles".into(),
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
        body: vec![
            GpuStmt::Let {
                id: 0,
                name: "i".into(),
                ty: GpuType::u32(),
                mutable: false,
                init: GpuExpr::Swizzle {
                    base: Box::new(GpuExpr::Param(0)),
                    components: vec![0],
                },
            },
            GpuStmt::If {
                cond: GpuExpr::Binary {
                    op: GpuBinaryOp::Ge,
                    lhs: Box::new(GpuExpr::Local(0)),
                    rhs: Box::new(GpuExpr::Field {
                        base: Box::new(GpuExpr::Global(cfg)),
                        index: 1,
                    }),
                },
                then_body: vec![GpuStmt::Return(None)],
                else_body: vec![],
            },
            GpuStmt::Assign {
                target: GpuPlace::global(pos).index(GpuExpr::Local(0)),
                value: GpuExpr::Binary {
                    op: GpuBinaryOp::Add,
                    lhs: Box::new(GpuExpr::Index {
                        base: Box::new(GpuExpr::Global(pos)),
                        index: Box::new(GpuExpr::Local(0)),
                    }),
                    rhs: Box::new(GpuExpr::Binary {
                        op: GpuBinaryOp::Mul,
                        lhs: Box::new(GpuExpr::Index {
                            base: Box::new(GpuExpr::Global(vel)),
                            index: Box::new(GpuExpr::Local(0)),
                        }),
                        rhs: Box::new(GpuExpr::Field {
                            base: Box::new(GpuExpr::Global(cfg)),
                            index: 0,
                        }),
                    }),
                },
            },
        ],
    });

    let bundle = compile_gpu_module(&m, &BackendLimits::default(), &CompileOptions::default())
        .expect("compute shader compile");

    assert_eq!(bundle.manifest.storage_columns.len(), 2);
    assert!(bundle.manifest.storage_columns.iter().all(|c| c.referenced));
    assert_eq!(bundle.manifest.logical_storage_upload_bytes(100_000), 1_600_000);
    assert!(bundle.shaders.wgsl.contains("@compute"));
    assert!(bundle.shaders.wgsl.contains("@workgroup_size(64, 1, 1)"));
    assert_eq!(bundle.shaders.spirv_words[0], 0x0723_0203);
    assert!(bundle.shaders.msl.contains("kernel"));
    assert!(bundle.shaders.hlsl.contains("[numthreads(64, 1, 1)]"));
}

#[test]
fn compute_control_flow_math_and_mat2_storage() {
    let mut m = GpuModule::new("math_and_loops");
    let out_buf = m.add_global(GpuGlobalVar {
        name: "out_vals".into(),
        group: 0,
        binding: 0,
        space: GpuAddressSpace::StorageReadWrite,
        ty: GpuType::runtime_array(GpuType::f32()),
        source_table: None,
        source_column: None,
    });
    let mats = m.add_global(GpuGlobalVar {
        name: "mats".into(),
        group: 0,
        binding: 1,
        space: GpuAddressSpace::StorageRead,
        ty: GpuType::runtime_array(GpuType::mat2()),
        source_table: None,
        source_column: None,
    });

    m.add_function(GpuFunction {
        name: "kernel_math".into(),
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
        workgroup_size: Some([16, 1, 1]),
        body: vec![
            GpuStmt::Let {
                id: 0,
                name: "acc".into(),
                ty: GpuType::f32(),
                mutable: true,
                init: GpuExpr::Literal(GpuLiteral::F32(0.0)),
            },
            GpuStmt::For {
                init: Some(Box::new(GpuStmt::Let {
                    id: 1,
                    name: "k".into(),
                    ty: GpuType::u32(),
                    mutable: true,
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
                    GpuStmt::Let {
                        id: 2,
                        name: "kf".into(),
                        ty: GpuType::f32(),
                        mutable: false,
                        init: GpuExpr::Cast {
                            expr: Box::new(GpuExpr::Local(1)),
                            to: GpuScalar::F32,
                        },
                    },
                    GpuStmt::Assign {
                        target: GpuPlace::local(0),
                        value: GpuExpr::Binary {
                            op: GpuBinaryOp::Add,
                            lhs: Box::new(GpuExpr::Local(0)),
                            rhs: Box::new(GpuExpr::Math {
                                func: GpuMathFn::Sin,
                                args: vec![GpuExpr::Local(2)],
                            }),
                        },
                    },
                ],
            },
            GpuStmt::Let {
                id: 3,
                name: "idx".into(),
                ty: GpuType::u32(),
                mutable: false,
                init: GpuExpr::Swizzle {
                    base: Box::new(GpuExpr::Param(0)),
                    components: vec![0],
                },
            },
            GpuStmt::Let {
                id: 4,
                name: "m_v".into(),
                ty: GpuType::vec2(),
                mutable: false,
                init: GpuExpr::Binary {
                    op: GpuBinaryOp::Mul,
                    lhs: Box::new(GpuExpr::Index {
                        base: Box::new(GpuExpr::Global(mats)),
                        index: Box::new(GpuExpr::Local(3)),
                    }),
                    rhs: Box::new(GpuExpr::VectorCompose {
                        size: GpuVecSize::Bi,
                        scalar: GpuScalar::F32,
                        args: vec![GpuExpr::Literal(GpuLiteral::F32(1.0))],
                    }),
                },
            },
            GpuStmt::Assign {
                target: GpuPlace::global(out_buf).index(GpuExpr::Local(3)),
                value: GpuExpr::Select {
                    cond: Box::new(GpuExpr::Binary {
                        op: GpuBinaryOp::Gt,
                        lhs: Box::new(GpuExpr::Local(0)),
                        rhs: Box::new(GpuExpr::Literal(GpuLiteral::F32(0.0))),
                    }),
                    then_val: Box::new(GpuExpr::Math {
                        func: GpuMathFn::Sqrt,
                        args: vec![GpuExpr::Math {
                            func: GpuMathFn::Length,
                            args: vec![GpuExpr::Math {
                                func: GpuMathFn::Normalize,
                                args: vec![GpuExpr::Local(4)],
                            }],
                        }],
                    }),
                    else_val: Box::new(GpuExpr::Math {
                        func: GpuMathFn::Mix,
                        args: vec![
                            GpuExpr::Math {
                                func: GpuMathFn::Cos,
                                args: vec![GpuExpr::Local(0)],
                            },
                            GpuExpr::Math {
                                func: GpuMathFn::Abs,
                                args: vec![GpuExpr::Local(0)],
                            },
                            GpuExpr::Literal(GpuLiteral::F32(0.5)),
                        ],
                    }),
                },
            },
        ],
    });

    let bundle = compile_gpu_module(&m, &BackendLimits::default(), &CompileOptions::default())
        .expect("math_and_loops compile");
    assert_eq!(bundle.shaders.spirv_words[0], 0x0723_0203);
    assert!(bundle.shaders.wgsl.contains("mat2x2"));
    assert!(bundle.shaders.msl.contains("float2x2"));
    assert!(bundle.shaders.hlsl.contains("float2x2"));
}

#[test]
fn negative_validation_rejects_illegal_gpu_programs() {
    // 1. Direct recursion.
    let mut rec = GpuModule::new("rec");
    rec.add_function(GpuFunction {
        name: "self_rec".into(),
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
        body: vec![GpuStmt::Return(Some(GpuExpr::Call {
            func: GpuFuncId(0),
            args: vec![GpuExpr::Param(0)],
        }))],
    });
    assert!(validate_gpu_module(&rec, &BackendLimits::default())
        .expect_err("recursion must fail")
        .message
        .contains("recursion"));

    // 2. Mutual recursion.
    let mut mrec = GpuModule::new("mrec");
    mrec.add_function(GpuFunction {
        name: "a".into(),
        params: vec![],
        ret: GpuReturn {
            ty: GpuType::Unit,
            binding: None,
        },
        stage: None,
        workgroup_size: None,
        body: vec![GpuStmt::Expr(GpuExpr::Call {
            func: GpuFuncId(1),
            args: vec![],
        })],
    });
    mrec.add_function(GpuFunction {
        name: "b".into(),
        params: vec![],
        ret: GpuReturn {
            ty: GpuType::Unit,
            binding: None,
        },
        stage: None,
        workgroup_size: None,
        body: vec![GpuStmt::Expr(GpuExpr::Call {
            func: GpuFuncId(0),
            args: vec![],
        })],
    });
    assert!(validate_gpu_module(&mrec, &BackendLimits::default()).is_err());

    // 3. Non-@copy struct.
    let mut nc = GpuModule::new("non_copy");
    nc.add_struct(GpuStructDef {
        name: "Heap".into(),
        is_copy: false,
        fields: vec![GpuStructField {
            name: "x".into(),
            ty: GpuType::f32(),
            binding: None,
        }],
    });
    assert!(validate_gpu_module(&nc, &BackendLimits::default())
        .expect_err("non-copy struct must fail")
        .message
        .contains("@copy"));

    // 4. RuntimeArray in @uniform.
    let mut u_rt = GpuModule::new("uniform_runtime_arr");
    u_rt.add_global(GpuGlobalVar {
        name: "bad".into(),
        group: 0,
        binding: 0,
        space: GpuAddressSpace::Uniform,
        ty: GpuType::runtime_array(GpuType::f32()),
        source_table: None,
        source_column: None,
    });
    assert!(validate_gpu_module(&u_rt, &BackendLimits::default()).is_err());

    // 5. Assign to read-only @storage(read).
    let mut ro = GpuModule::new("ro_write");
    let g = ro.add_global(GpuGlobalVar {
        name: "ro_buf".into(),
        group: 0,
        binding: 0,
        space: GpuAddressSpace::StorageRead,
        ty: GpuType::runtime_array(GpuType::f32()),
        source_table: None,
        source_column: None,
    });
    ro.add_function(GpuFunction {
        name: "cs".into(),
        params: vec![],
        ret: GpuReturn {
            ty: GpuType::Unit,
            binding: None,
        },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([1, 1, 1]),
        body: vec![GpuStmt::Assign {
            target: GpuPlace::global(g).index(GpuExpr::Literal(GpuLiteral::U32(0))),
            value: GpuExpr::Literal(GpuLiteral::F32(1.0)),
        }],
    });
    assert!(validate_gpu_module(&ro, &BackendLimits::default())
        .expect_err("write to read-only buffer must fail")
        .message
        .contains("read-only"));

    // 6. Oversized workgroup_size.
    let mut wg = GpuModule::new("bad_wg");
    wg.add_function(GpuFunction {
        name: "cs".into(),
        params: vec![],
        ret: GpuReturn {
            ty: GpuType::Unit,
            binding: None,
        },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([512, 1, 1]),
        body: vec![],
    });
    assert!(validate_gpu_module(&wg, &BackendLimits::default())
        .expect_err("oversized workgroup must fail")
        .message
        .contains("exceeds limits"));

    // 7. Duplicate binding slot.
    let mut dup_b = GpuModule::new("dup_bind");
    dup_b.add_global(GpuGlobalVar {
        name: "a".into(),
        group: 0,
        binding: 0,
        space: GpuAddressSpace::Uniform,
        ty: GpuType::vec4(),
        source_table: None,
        source_column: None,
    });
    dup_b.add_global(GpuGlobalVar {
        name: "b".into(),
        group: 0,
        binding: 0,
        space: GpuAddressSpace::Uniform,
        ty: GpuType::vec4(),
        source_table: None,
        source_column: None,
    });
    assert!(validate_gpu_module(&dup_b, &BackendLimits::default())
        .expect_err("duplicate binding must fail")
        .message
        .contains("duplicate"));

    // 8. Stage interface mismatch (vertex outputs vec2 @location(0), fragment expects vec4 @location(0)).
    let mut stage = GpuModule::new("mismatch");
    let v_out = stage.add_struct(GpuStructDef {
        name: "VOut".into(),
        is_copy: true,
        fields: vec![
            GpuStructField {
                name: "pos".into(),
                ty: GpuType::vec4(),
                binding: Some(GpuIoBinding::Builtin(GpuBuiltin::Position)),
            },
            GpuStructField {
                name: "uv".into(),
                ty: GpuType::vec2(),
                binding: Some(GpuIoBinding::Location(0)),
            },
        ],
    });
    let vid = stage.add_function(GpuFunction {
        name: "vs".into(),
        params: vec![],
        ret: GpuReturn {
            ty: GpuType::Struct(v_out),
            binding: None,
        },
        stage: Some(GpuStage::Vertex),
        workgroup_size: None,
        body: vec![],
    });
    let fid = stage.add_function(GpuFunction {
        name: "fs".into(),
        params: vec![GpuParam {
            mutable: false,
            name: "uv".into(),
            ty: GpuType::vec4(),
            binding: Some(GpuIoBinding::Location(0)),
        }],
        ret: GpuReturn {
            ty: GpuType::vec4(),
            binding: Some(GpuIoBinding::Location(0)),
        },
        stage: Some(GpuStage::Fragment),
        workgroup_size: None,
        body: vec![],
    });
    validate_gpu_module(&stage, &BackendLimits::default()).expect("individual stages valid");
    assert!(validate_stage_link(&stage, vid, fid)
        .expect_err("stage mismatch must fail")
        .message
        .contains("mismatch"));

    // 9. Missing @builtin(position) on vertex output.
    let mut no_pos = GpuModule::new("no_pos");
    no_pos.add_function(GpuFunction {
        name: "vs".into(),
        params: vec![],
        ret: GpuReturn {
            ty: GpuType::vec4(),
            binding: Some(GpuIoBinding::Location(0)),
        },
        stage: Some(GpuStage::Vertex),
        workgroup_size: None,
        body: vec![],
    });
    assert!(validate_gpu_module(&no_pos, &BackendLimits::default())
        .expect_err("missing position must fail")
        .message
        .contains("position"));

    // 10. Calling @gpu entry point as helper.
    let mut call_ep = GpuModule::new("call_ep");
    let ep = call_ep.add_function(GpuFunction {
        name: "cs".into(),
        params: vec![],
        ret: GpuReturn {
            ty: GpuType::Unit,
            binding: None,
        },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([1, 1, 1]),
        body: vec![],
    });
    call_ep.add_function(GpuFunction {
        name: "helper".into(),
        params: vec![],
        ret: GpuReturn {
            ty: GpuType::Unit,
            binding: None,
        },
        stage: None,
        workgroup_size: None,
        body: vec![GpuStmt::Expr(GpuExpr::Call {
            func: ep,
            args: vec![],
        })],
    });
    assert!(validate_gpu_module(&call_ep, &BackendLimits::default()).is_err());

    // 11. Recursive struct layout rejected.
    let mut r_st = GpuModule::new("r_st");
    r_st.add_struct(GpuStructDef {
        name: "Node".into(),
        is_copy: true,
        fields: vec![GpuStructField {
            name: "next".into(),
            ty: GpuType::Struct(GpuStructId(0)),
            binding: None,
        }],
    });
    assert!(validate_gpu_module(&r_st, &BackendLimits::default())
        .expect_err("recursive struct must fail")
        .message
        .contains("recursive"));
}

#[test]
fn mat2_uniform_dual_layout_and_direct_lower_safety() {
    let mut m = GpuModule::new("mat2_uniform");
    let st = m.add_struct(GpuStructDef {
        name: "Xform2D".into(),
        is_copy: true,
        fields: vec![GpuStructField {
            name: "m".into(),
            ty: GpuType::mat2(),
            binding: None,
        }],
    });
    let u = m.add_global(GpuGlobalVar {
        name: "u_xform".into(),
        group: 0,
        binding: 0,
        space: GpuAddressSpace::Uniform,
        ty: GpuType::Struct(st),
        source_table: None,
        source_column: None,
    });
    let s = m.add_global(GpuGlobalVar {
        name: "s_xform".into(),
        group: 0,
        binding: 1,
        space: GpuAddressSpace::StorageRead,
        ty: GpuType::Struct(st),
        source_table: None,
        source_column: None,
    });
    let out = m.add_global(GpuGlobalVar {
        name: "out_v".into(),
        group: 0,
        binding: 2,
        space: GpuAddressSpace::StorageReadWrite,
        ty: GpuType::runtime_array(GpuType::vec2()),
        source_table: None,
        source_column: None,
    });
    m.add_function(GpuFunction {
        name: "apply_xform".into(),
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
        workgroup_size: Some([8, 1, 1]),
        body: vec![
            GpuStmt::Let {
                id: 0,
                name: "v".into(),
                ty: GpuType::vec2(),
                mutable: false,
                init: GpuExpr::Binary {
                    op: GpuBinaryOp::Mul,
                    lhs: Box::new(GpuExpr::Field {
                        base: Box::new(GpuExpr::Global(u)),
                        index: 0,
                    }),
                    rhs: Box::new(GpuExpr::VectorCompose {
                        size: GpuVecSize::Bi,
                        scalar: GpuScalar::F32,
                        args: vec![
                            GpuExpr::Literal(GpuLiteral::F32(1.0)),
                            GpuExpr::Literal(GpuLiteral::F32(2.0)),
                        ],
                    }),
                },
            },
            GpuStmt::Let {
                id: 1,
                name: "v2".into(),
                ty: GpuType::vec2(),
                mutable: false,
                init: GpuExpr::Binary {
                    op: GpuBinaryOp::Mul,
                    lhs: Box::new(GpuExpr::Field {
                        base: Box::new(GpuExpr::Global(s)),
                        index: 0,
                    }),
                    rhs: Box::new(GpuExpr::Local(0)),
                },
            },
            GpuStmt::Assign {
                target: GpuPlace::global(out).index(GpuExpr::Swizzle {
                    base: Box::new(GpuExpr::Param(0)),
                    components: vec![0],
                }),
                value: GpuExpr::Local(1),
            },
        ],
    });

    let bundle = compile_gpu_module(&m, &BackendLimits::default(), &CompileOptions::default())
        .expect("mat2 uniform + storage dual-layout compile");
    assert_eq!(bundle.manifest.uniforms[0].byte_size, 32);
    assert_eq!(bundle.manifest.storage_columns[0].elem_size, 16);
    assert_eq!(bundle.shaders.spirv_words[0], 0x0723_0203);
    assert!(bundle.shaders.wgsl.contains("struct Xform2D {"));
    assert!(bundle.shaders.wgsl.contains("struct Xform2D_std430"));
    assert!(bundle.shaders.wgsl.contains("mat2x2<f32>"));

    // Verify vec3 + f32 tight packing (size 16) vs f32 + vec3 padding (offset 16, size 32).
    let mut pm = GpuModule::new("vec3_pack");
    let vf = pm.add_struct(GpuStructDef {
        name: "Vec3F32".into(),
        is_copy: true,
        fields: vec![
            GpuStructField { name: "a".into(), ty: GpuType::vec3(), binding: None },
            GpuStructField { name: "b".into(), ty: GpuType::f32(), binding: None },
        ],
    });
    let fv = pm.add_struct(GpuStructDef {
        name: "F32Vec3".into(),
        is_copy: true,
        fields: vec![
            GpuStructField { name: "a".into(), ty: GpuType::f32(), binding: None },
            GpuStructField { name: "b".into(), ty: GpuType::vec3(), binding: None },
        ],
    });
    for rule in [LayoutRule::Std140, LayoutRule::Std430] {
        let l1 = compute_struct_layout(&pm, vf, rule).expect("vec3+f32");
        assert_eq!((l1.size, l1.align, l1.fields[1].offset), (Some(16), 16, 12));
        let l2 = compute_struct_layout(&pm, fv, rule).expect("f32+vec3");
        assert_eq!((l2.size, l2.align, l2.fields[1].offset), (Some(32), 16, 16));
    }

    // Direct call to lower_and_emit with invalid callee must return Err, never panic.
    let mut bad = GpuModule::new("bad_call");
    bad.add_function(GpuFunction {
        name: "cs".into(),
        params: vec![],
        ret: GpuReturn {
            ty: GpuType::Unit,
            binding: None,
        },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([1, 1, 1]),
        body: vec![GpuStmt::Expr(GpuExpr::Call {
            func: GpuFuncId(99),
            args: vec![],
        })],
    });
    assert!(lower_and_emit(&bad, &CompileOptions::default()).is_err());
}

fn serde_free_json_check(json: &str) -> bool {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let Ok(mut child) = Command::new("python3")
        .args(["-c", "import json,sys; d=json.loads(sys.stdin.read()); assert isinstance(d, dict)"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(json.as_bytes());
    }
    child.wait().map(|s| s.success()).unwrap_or(false)
}

fn run_spirv_val(spv_bytes: &[u8]) -> Option<Result<(), String>> {
    use std::io::Write;
    use std::process::{Command, Stdio};

    let mut child = match Command::new("spirv-val")
        .args(["--target-env", "vulkan1.1", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(c) => c,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
        Err(e) => panic!("failed to spawn spirv-val: {e}"),
    };
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(spv_bytes)
            .expect("write spirv bytes to spirv-val");
    }
    let out = child.wait_with_output().expect("wait spirv-val");
    if out.status.success() {
        Some(Ok(()))
    } else {
        Some(Err(format!(
            "stdout: {}\nstderr: {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        )))
    }
}

#[test]
fn external_spirv_val_validates_graphics_and_compute_shaders() {
    let (gfx_mod, _, _) = make_particle_arena_graphics_module();
    let gfx = compile_gpu_module(&gfx_mod, &BackendLimits::default(), &CompileOptions::default())
        .expect("compile graphics module");
    if let Some(res) = run_spirv_val(&gfx.shaders.spirv_bytes()) {
        res.expect("spirv-val must accept particle_arena_gfx SPIR-V");
    }

    let mut cm = GpuModule::new("spirv_compute_check");
    let buf = cm.add_global(GpuGlobalVar {
        name: "data".into(),
        group: 0,
        binding: 0,
        space: GpuAddressSpace::StorageReadWrite,
        ty: GpuType::runtime_array(GpuType::f32()),
        source_table: Some("buf".into()),
        source_column: Some("val".into()),
    });
    cm.add_function(GpuFunction {
        name: "double_elems".into(),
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
        body: vec![
            GpuStmt::Let {
                id: 0,
                name: "i".into(),
                ty: GpuType::u32(),
                mutable: false,
                init: GpuExpr::Swizzle {
                    base: Box::new(GpuExpr::Param(0)),
                    components: vec![0],
                },
            },
            GpuStmt::Assign {
                target: GpuPlace {
                    root: GpuPlaceRoot::Global(buf),
                    projections: vec![GpuPlaceProj::Index(GpuExpr::Local(0))],
                },
                value: GpuExpr::Binary {
                    op: GpuBinaryOp::Mul,
                    lhs: Box::new(GpuExpr::Index {
                        base: Box::new(GpuExpr::Global(buf)),
                        index: Box::new(GpuExpr::Local(0)),
                    }),
                    rhs: Box::new(GpuExpr::Literal(GpuLiteral::F32(2.0))),
                },
            },
        ],
    });
    let cmp = compile_gpu_module(&cm, &BackendLimits::default(), &CompileOptions::default())
        .expect("compile compute module");
    if let Some(res) = run_spirv_val(&cmp.shaders.spirv_bytes()) {
        res.expect("spirv-val must accept compute SPIR-V");
        // Non-vacuous check: corrupted SPIR-V magic/stream must be rejected.
        let mut bad = cmp.shaders.spirv_bytes();
        bad[0] ^= 0xFF;
        assert!(
            run_spirv_val(&bad)
                .expect("spirv-val available")
                .is_err(),
            "spirv-val must reject corrupted SPIR-V"
        );
    }
}





#[test]
fn typed_texture_bindings_are_manifested_and_validated() {
    let mut module = GpuModule::new("typed_textures");
    let texture = module.add_global(GpuGlobalVar {
        name: "albedo".into(), group: 1, binding: 2,
        space: GpuAddressSpace::Handle,
        ty: GpuType::Texture(GpuTextureKind::Float2d),
        source_table: None, source_column: None,
    });
    let sampler = module.add_global(GpuGlobalVar {
        name: "linear".into(), group: 1, binding: 3,
        space: GpuAddressSpace::Handle,
        ty: GpuType::Sampler { comparison: false },
        source_table: None, source_column: None,
    });
    module.add_function(GpuFunction {
        name: "shade".into(),
        params: vec![GpuParam { mutable: false, name: "uv".into(),
            ty: GpuType::vec2(), binding: Some(GpuIoBinding::Location(0)) }],
        ret: GpuReturn { ty: GpuType::vec4(), binding: Some(GpuIoBinding::Location(0)) },
        stage: Some(GpuStage::Fragment), workgroup_size: None,
        body: vec![GpuStmt::Return(Some(GpuExpr::Sample {
            texture: Box::new(GpuExpr::Global(texture)), sampler: Box::new(GpuExpr::Global(sampler)),
            mode: GpuSampleMode::Auto, args: vec![GpuExpr::Param(0)],
        }))],
    });
    let output = compile_gpu_module(&module, &BackendLimits::default(), &CompileOptions::default())
        .expect("typed resource shader");
    assert!(output.shaders.wgsl.contains("textureSample("));
    assert_eq!(output.manifest.resources.len(), 2);
    let json = output.manifest.to_json();
    assert!(json.contains("\"kind\":\"texture2d<float>\""));
    assert!(json.contains("\"stages\":[\"fragment\"]"));

    module.globals[sampler.0 as usize].binding = 2;
    assert!(validate_gpu_module(&module, &BackendLimits::default())
        .expect_err("duplicate texture/sampler slot")
        .message.contains("duplicate"));
}

#[test]
fn typed_handles_forward_through_shader_helpers() {
    let mut module = GpuModule::new("handle_helper");
    let texture = module.add_global(GpuGlobalVar { name: "tex".into(), group: 1, binding: 0,
        space: GpuAddressSpace::Handle, ty: GpuType::Texture(GpuTextureKind::Float2d),
        source_table: None, source_column: None });
    let sampler = module.add_global(GpuGlobalVar { name: "smp".into(), group: 1, binding: 1,
        space: GpuAddressSpace::Handle, ty: GpuType::Sampler { comparison: false },
        source_table: None, source_column: None });
    let helper = module.add_function(GpuFunction {
        name: "lookup".into(),
        params: vec![
            GpuParam { name: "texture".into(), mutable: false,
                ty: GpuType::Texture(GpuTextureKind::Float2d), binding: None },
            GpuParam { name: "sampler".into(), mutable: false,
                ty: GpuType::Sampler { comparison: false }, binding: None },
            GpuParam { name: "uv".into(), mutable: false, ty: GpuType::vec2(), binding: None },
        ],
        ret: GpuReturn { ty: GpuType::vec4(), binding: None },
        stage: None, workgroup_size: None,
        body: vec![GpuStmt::Return(Some(GpuExpr::Sample {
            texture: Box::new(GpuExpr::Param(0)), sampler: Box::new(GpuExpr::Param(1)),
            mode: GpuSampleMode::Auto, args: vec![GpuExpr::Param(2)],
        }))],
    });
    module.add_function(GpuFunction {
        name: "shade".into(),
        params: vec![GpuParam { name: "uv".into(), mutable: false,
            ty: GpuType::vec2(), binding: Some(GpuIoBinding::Location(0)) }],
        ret: GpuReturn { ty: GpuType::vec4(), binding: Some(GpuIoBinding::Location(0)) },
        stage: Some(GpuStage::Fragment), workgroup_size: None,
        body: vec![GpuStmt::Return(Some(GpuExpr::Call { func: helper,
            args: vec![GpuExpr::Global(texture), GpuExpr::Global(sampler), GpuExpr::Param(0)] }))],
    });
    let output = compile_gpu_module(&module, &BackendLimits::default(), &CompileOptions::default())
        .expect("forwarded typed handles");
    assert!(output.shaders.wgsl.contains("textureSample("));
    assert_eq!(output.manifest.entry_points[0].source_name, "shade");
    let shader_name = &output.manifest.entry_points[0].shader_name;
    assert_eq!(output.manifest.resources[0].entries, vec![shader_name.clone()]);
    assert_eq!(output.manifest.resources[1].entries, vec![shader_name.clone()]);
    assert!(output.shaders.wgsl.contains(&format!("fn {shader_name}(")));
}

#[test]
fn disjoint_entries_have_independent_metal_and_stage_limits() {
    let mut module = GpuModule::new("disjoint_bindings");
    for index in 0..31 {
        let global = module.add_global(GpuGlobalVar {
            name: format!("color_{index}"), group: 0, binding: index,
            space: GpuAddressSpace::Uniform, ty: GpuType::vec4(),
            source_table: None, source_column: None,
        });
        module.add_function(GpuFunction {
            name: format!("pass_{index}"), params: Vec::new(),
            ret: GpuReturn { ty: GpuType::vec4(), binding: Some(GpuIoBinding::Location(0)) },
            stage: Some(GpuStage::Fragment), workgroup_size: None,
            body: vec![GpuStmt::Return(Some(GpuExpr::Global(global)))],
        });
    }
    let output = compile_gpu_module(&module, &BackendLimits::default(), &CompileOptions::default())
        .expect("each entry reaches only its own binding");
    assert_eq!(output.manifest.entry_points.len(), 31);
    assert_eq!(output.manifest.metal_bindings.len(), 31);
    assert!(output.manifest.metal_bindings.iter().all(|binding|
        binding.namespace == "buffer" && binding.slot == 0));
}

#[test]
fn broadcast_math_infers_vector_type_across_all_backends() {
    let mut module = GpuModule::new("broadcast_math");
    module.add_function(GpuFunction {
        name: "frag_broadcast".into(),
        params: vec![GpuParam {
            mutable: false,
            name: "uv".into(),
            ty: GpuType::vec2(),
            binding: Some(GpuIoBinding::Location(0)),
        }],
        ret: GpuReturn {
            ty: GpuType::vec4(),
            binding: Some(GpuIoBinding::Location(0)),
        },
        stage: Some(GpuStage::Fragment),
        workgroup_size: None,
        body: vec![
            // smoothstep(0.0, 1.0, uv) + 0.5 previously mis-inferred f32 and emitted Splat(vec2).
            GpuStmt::Let {
                id: 0,
                name: "curved".into(),
                ty: GpuType::vec2(),
                mutable: false,
                init: GpuExpr::Binary {
                    op: GpuBinaryOp::Add,
                    lhs: Box::new(GpuExpr::Math {
                        func: GpuMathFn::Smoothstep,
                        args: vec![
                            GpuExpr::Literal(GpuLiteral::F32(0.0)),
                            GpuExpr::Literal(GpuLiteral::F32(1.0)),
                            GpuExpr::Param(0),
                        ],
                    }),
                    rhs: Box::new(GpuExpr::Literal(GpuLiteral::F32(0.5))),
                },
            },
            GpuStmt::Return(Some(GpuExpr::VectorCompose {
                size: GpuVecSize::Quad,
                scalar: GpuScalar::F32,
                args: vec![
                    GpuExpr::Local(0),
                    GpuExpr::Math {
                        func: GpuMathFn::Min,
                        args: vec![
                            GpuExpr::Literal(GpuLiteral::F32(0.0)),
                            GpuExpr::Literal(GpuLiteral::F32(1.0)),
                        ],
                    },
                    GpuExpr::Literal(GpuLiteral::F32(1.0)),
                ],
            })),
        ],
    });
    let compiled = compile_gpu_module(&module, &BackendLimits::default(), &CompileOptions::default())
        .expect("broadcast smoothstep + scalar must compile across WGSL/SPIR-V/MSL/HLSL");
    assert!(compiled.shaders.wgsl.contains("smoothstep("));
    assert!(!compiled.shaders.spirv_words.is_empty());
    assert!(!compiled.shaders.msl.is_empty());
    assert!(!compiled.shaders.hlsl.is_empty());
}

#[test]
fn validator_enforces_fragment_only_ops_duplicate_entries_and_handle_positions() {
    let make_tex_mod = |stage: GpuStage, use_helper: bool, body_stmt: GpuStmt| -> GpuModule {
        let mut m = GpuModule::new("stage_check");
        let helper = if use_helper {
            Some(m.add_function(GpuFunction {
                name: "frag_only_helper".into(),
                params: Vec::new(),
                ret: GpuReturn { ty: GpuType::Unit, binding: None },
                stage: None,
                workgroup_size: None,
                body: vec![body_stmt.clone()],
            }))
        } else {
            None
        };
        let body = if let Some(fid) = helper {
            vec![GpuStmt::Expr(GpuExpr::Call { func: fid, args: Vec::new() })]
        } else {
            vec![body_stmt]
        };
        let mut entry_body = body;
        let ret = if stage == GpuStage::Vertex {
            entry_body.push(GpuStmt::Return(Some(GpuExpr::VectorCompose {
                size: GpuVecSize::Quad,
                scalar: GpuScalar::F32,
                args: vec![GpuExpr::Literal(GpuLiteral::F32(0.0))],
            })));
            GpuReturn { ty: GpuType::vec4(), binding: Some(GpuIoBinding::Builtin(GpuBuiltin::Position)) }
        } else {
            GpuReturn { ty: GpuType::Unit, binding: None }
        };
        m.add_function(GpuFunction {
            name: "entry".into(),
            params: Vec::new(),
            ret,
            stage: Some(stage),
            workgroup_size: (stage == GpuStage::Compute).then_some([1, 1, 1]),
            body: entry_body,
        });
        m
    };

    // Discard and derivatives rejected in vertex/compute (directly and via helpers), allowed in fragment.
    for stmt in [
        GpuStmt::Discard,
        GpuStmt::Expr(GpuExpr::Math {
            func: GpuMathFn::Dpdx,
            args: vec![GpuExpr::Literal(GpuLiteral::F32(1.0))],
        }),
    ] {
        assert!(validate_gpu_module(&make_tex_mod(GpuStage::Fragment, true, stmt.clone()), &BackendLimits::default()).is_ok());
        assert!(validate_gpu_module(&make_tex_mod(GpuStage::Vertex, false, stmt.clone()), &BackendLimits::default()).is_err());
        assert!(validate_gpu_module(&make_tex_mod(GpuStage::Compute, true, stmt), &BackendLimits::default()).is_err());
    }

    // Implicit-derivative sample rejected in compute helper.
    let mut auto_mod = GpuModule::new("auto_sample_compute");
    let tex = auto_mod.add_global(GpuGlobalVar {
        name: "t".into(), group: 0, binding: 0, space: GpuAddressSpace::Handle,
        ty: GpuType::Texture(GpuTextureKind::Float2d), source_table: None, source_column: None,
    });
    let smp = auto_mod.add_global(GpuGlobalVar {
        name: "s".into(), group: 0, binding: 1, space: GpuAddressSpace::Handle,
        ty: GpuType::Sampler { comparison: false }, source_table: None, source_column: None,
    });
    let sample_helper = auto_mod.add_function(GpuFunction {
        name: "do_sample".into(), params: Vec::new(),
        ret: GpuReturn { ty: GpuType::vec4(), binding: None },
        stage: None, workgroup_size: None,
        body: vec![GpuStmt::Return(Some(GpuExpr::Sample {
            texture: Box::new(GpuExpr::Global(tex)),
            sampler: Box::new(GpuExpr::Global(smp)),
            mode: GpuSampleMode::Auto,
            args: vec![GpuExpr::VectorCompose {
                size: GpuVecSize::Bi, scalar: GpuScalar::F32,
                args: vec![GpuExpr::Literal(GpuLiteral::F32(0.5))],
            }],
        }))],
    });
    auto_mod.add_function(GpuFunction {
        name: "cs".into(), params: Vec::new(),
        ret: GpuReturn { ty: GpuType::Unit, binding: None },
        stage: Some(GpuStage::Compute), workgroup_size: Some([1, 1, 1]),
        body: vec![GpuStmt::Expr(GpuExpr::Call { func: sample_helper, args: Vec::new() })],
    });
    assert!(validate_gpu_module(&auto_mod, &BackendLimits::default())
        .expect_err("implicit-derivative sample in compute helper")
        .message
        .contains("sample_level"));

    // Duplicate entry point names rejected before lowering.
    let mut dup = GpuModule::new("dup_entries");
    for _ in 0..2 {
        dup.add_function(GpuFunction {
            name: "same".into(), params: Vec::new(),
            ret: GpuReturn { ty: GpuType::Unit, binding: None },
            stage: Some(GpuStage::Compute), workgroup_size: Some([1, 1, 1]),
            body: Vec::new(),
        });
    }
    assert!(validate_gpu_module(&dup, &BackendLimits::default())
        .expect_err("duplicate entry name")
        .message
        .contains("duplicate"));

    // Opaque handles rejected in return types, mutable params, locals, and @location IO.
    let mut bad_ret = GpuModule::new("bad_handle_ret");
    bad_ret.add_function(GpuFunction {
        name: "ret_tex".into(), params: Vec::new(),
        ret: GpuReturn { ty: GpuType::Texture(GpuTextureKind::Float2d), binding: None },
        stage: None, workgroup_size: None, body: Vec::new(),
    });
    assert!(validate_gpu_module(&bad_ret, &BackendLimits::default()).is_err());

    let mut bad_mut = GpuModule::new("bad_handle_mut");
    bad_mut.add_function(GpuFunction {
        name: "mut_smp".into(),
        params: vec![GpuParam {
            mutable: true, name: "s".into(),
            ty: GpuType::Sampler { comparison: false }, binding: None,
        }],
        ret: GpuReturn { ty: GpuType::Unit, binding: None },
        stage: None, workgroup_size: None, body: Vec::new(),
    });
    assert!(validate_gpu_module(&bad_mut, &BackendLimits::default()).is_err());

    let mut bad_local = GpuModule::new("bad_handle_local");
    let lt = bad_local.add_global(GpuGlobalVar {
        name: "t".into(), group: 0, binding: 0, space: GpuAddressSpace::Handle,
        ty: GpuType::Texture(GpuTextureKind::Float2d), source_table: None, source_column: None,
    });
    bad_local.add_function(GpuFunction {
        name: "loc_tex".into(), params: Vec::new(),
        ret: GpuReturn { ty: GpuType::Unit, binding: None },
        stage: Some(GpuStage::Fragment), workgroup_size: None,
        body: vec![GpuStmt::Let {
            id: 0, name: "x".into(), ty: GpuType::Texture(GpuTextureKind::Float2d),
            mutable: false, init: GpuExpr::Global(lt),
        }],
    });
    assert!(validate_gpu_module(&bad_local, &BackendLimits::default()).is_err());
}

#[test]
fn structured_uniform_layout_pack_unpack_and_mat2_ranges() {
    let mut m = GpuModule::new("uniform_pack_test");
    let inner = m.add_struct(GpuStructDef {
        name: "Tail".into(),
        is_copy: true,
        fields: vec![GpuStructField {
            name: "s".into(),
            ty: GpuType::f32(),
            binding: None,
        }],
    });
    let params = m.add_struct(GpuStructDef {
        name: "Params".into(),
        is_copy: true,
        fields: vec![
            GpuStructField {
                name: "values".into(),
                ty: GpuType::array(GpuType::f32(), 4),
                binding: None,
            },
            GpuStructField {
                name: "axis".into(),
                ty: GpuType::vec3(),
                binding: None,
            },
            GpuStructField {
                name: "xform".into(),
                ty: GpuType::mat2(),
                binding: None,
            },
            GpuStructField {
                name: "tail".into(),
                ty: GpuType::Struct(inner),
                binding: None,
            },
        ],
    });
    let u = m.add_global(GpuGlobalVar {
        name: "u".into(),
        group: 0,
        binding: 0,
        space: GpuAddressSpace::Uniform,
        ty: GpuType::Struct(params),
        source_table: None,
        source_column: None,
    });
    let out = m.add_global(GpuGlobalVar {
        name: "out_buf".into(),
        group: 0,
        binding: 1,
        space: GpuAddressSpace::StorageReadWrite,
        ty: GpuType::runtime_array(GpuType::f32()),
        source_table: None,
        source_column: None,
    });
    m.add_function(GpuFunction {
        name: "main_cs".into(),
        params: vec![GpuParam {
            mutable: false,
            name: "gid".into(),
            ty: GpuType::vec3u(),
            binding: Some(GpuIoBinding::Builtin(GpuBuiltin::GlobalInvocationId)),
        }],
        ret: GpuReturn { ty: GpuType::Unit, binding: None },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([1, 1, 1]),
        body: vec![GpuStmt::Assign {
            target: GpuPlace::global(out).index(GpuExpr::Swizzle {
                base: Box::new(GpuExpr::Param(0)),
                components: vec![0],
            }),
            value: GpuExpr::Binary {
                op: GpuBinaryOp::Add,
                lhs: Box::new(GpuExpr::Index {
                    base: Box::new(GpuExpr::Field {
                        base: Box::new(GpuExpr::Global(u)),
                        index: 0,
                    }),
                    index: Box::new(GpuExpr::Literal(GpuLiteral::U32(3))),
                }),
                rhs: Box::new(GpuExpr::Field {
                    base: Box::new(GpuExpr::Field {
                        base: Box::new(GpuExpr::Global(u)),
                        index: 3,
                    }),
                    index: 0,
                }),
            },
        }],
    });
    let bundle = compile_gpu_module(&m, &BackendLimits::default(), &CompileOptions::default())
        .expect("structured uniform compile");
    let layout = bundle.buffer_layout(0, 0).expect("canonical layout");
    assert_eq!(layout.byte_size, 128);
    assert_eq!(layout.align, 16);
    assert_eq!(layout.packed_size, 48);
    // values: 0,16,32,48; axis: 64..76; mat2 cols: 80..88, 96..104; tail.s: 112..116
    assert_eq!(
        layout.live_ranges,
        [0..4, 16..20, 32..36, 48..52, 64..76, 80..88, 96..104, 112..116]
    );
    assert_eq!(bundle.element_ranges(0, 0).expect("first element ranges"), layout.live_ranges);
    let packed: Vec<u8> = (1u32..=12).flat_map(|v| (v as f32).to_ne_bytes()).collect();
    let gpu = layout.pack(&packed).expect("pack fixture");
    assert_eq!(gpu.len(), 128);
    assert_eq!(layout.unpack(&gpu).expect("unpack GPU layout"), packed);
    assert_eq!(bundle.shaders.spirv_words[0], 0x0723_0203);
}

#[test]
fn mangled_entry_point_resolves_resource_and_metal_manifest_names() {
    let mut m = GpuModule::new("mangled_entry_manifest");
    let frame = m.add_global(GpuGlobalVar {
        name: "frame".into(),
        group: 0,
        binding: 0,
        space: GpuAddressSpace::Uniform,
        ty: GpuType::vec4(),
        source_table: None,
        source_column: None,
    });
    m.add_function(GpuFunction {
        name: "__pkg_vela_shade__shade".into(),
        params: vec![GpuParam {
            name: "uv".into(),
            mutable: false,
            ty: GpuType::vec2(),
            binding: Some(GpuIoBinding::Location(0)),
        }],
        ret: GpuReturn { ty: GpuType::vec4(), binding: Some(GpuIoBinding::Location(0)) },
        stage: Some(GpuStage::Fragment),
        workgroup_size: None,
        body: vec![GpuStmt::Return(Some(GpuExpr::Global(frame)))],
    });
    let bundle = compile_gpu_module(&m, &BackendLimits::default(), &CompileOptions::default())
        .expect("mangled entry point resolves readable resource bindings");
    let entry = &bundle.manifest.entry_points[0];
    assert_eq!(entry.source_name, "shade");
    assert_eq!(bundle.manifest.uniforms[0].entries, vec![entry.shader_name.clone()]);
    assert!(!bundle.manifest.metal_bindings.is_empty());
    assert!(
        bundle
            .manifest
            .metal_bindings
            .iter()
            .all(|binding| binding.entry == entry.msl_name),
        "{:?}",
        bundle.manifest.metal_bindings
    );
}
