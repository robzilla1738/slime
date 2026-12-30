//! Integration tests for workgroup memory, barriers, static uniformity analysis
//! (`E_GPU_DIVERGENT_BARRIER`), multi-backend Naga 24 emission (WGSL, SPIR-V 1.3,
//! MSL 2.1, HLSL SM 6.0), and `GpuBindingExclusivity` hazard/dirty-mask planning.

use naga::back::hlsl::ShaderModel;
use slime_gpu::*;

fn sm60_options() -> CompileOptions {
    CompileOptions {
        hlsl_shader_model: ShaderModel::V6_0,
        ..CompileOptions::default()
    }
}

fn lid_param(name: &str) -> GpuParam {
    GpuParam {
        mutable: false,
        name: name.into(),
        ty: GpuType::vec3u(),
        binding: Some(GpuIoBinding::Builtin(GpuBuiltin::LocalInvocationId)),
    }
}

fn gid_param(name: &str) -> GpuParam {
    GpuParam {
        mutable: false,
        name: name.into(),
        ty: GpuType::vec3u(),
        binding: Some(GpuIoBinding::Builtin(GpuBuiltin::GlobalInvocationId)),
    }
}

fn wgid_param(name: &str) -> GpuParam {
    GpuParam {
        mutable: false,
        name: name.into(),
        ty: GpuType::vec3u(),
        binding: Some(GpuIoBinding::Builtin(GpuBuiltin::WorkgroupId)),
    }
}

fn local_idx_param(name: &str) -> GpuParam {
    GpuParam {
        mutable: false,
        name: name.into(),
        ty: GpuType::u32(),
        binding: Some(GpuIoBinding::Builtin(GpuBuiltin::LocalInvocationIndex)),
    }
}

fn vec_x(expr: GpuExpr) -> GpuExpr {
    GpuExpr::Swizzle {
        base: Box::new(expr),
        components: vec![0],
    }
}

fn bin(op: GpuBinaryOp, lhs: GpuExpr, rhs: GpuExpr) -> GpuExpr {
    GpuExpr::Binary {
        op,
        lhs: Box::new(lhs),
        rhs: Box::new(rhs),
    }
}

fn load_idx(global: GpuGlobalId, idx: GpuExpr) -> GpuExpr {
    GpuExpr::Index {
        base: Box::new(GpuExpr::Global(global)),
        index: Box::new(idx),
    }
}

fn store_idx(global: GpuGlobalId, idx: GpuExpr, value: GpuExpr) -> GpuStmt {
    GpuStmt::Assign {
        target: GpuPlace::global(global).index(idx),
        value,
    }
}

fn make_tiled_reduce_module() -> GpuModule {
    let mut m = GpuModule::new("tiled_reduce");
    let input = m.add_global(GpuGlobalVar {
        name: "input".into(),
        group: 0,
        binding: 0,
        space: GpuAddressSpace::StorageRead,
        ty: GpuType::runtime_array(GpuType::f32()),
        source_table: None,
        source_column: None,
    });
    let output = m.add_global(GpuGlobalVar {
        name: "output".into(),
        group: 0,
        binding: 1,
        space: GpuAddressSpace::StorageReadWrite,
        ty: GpuType::runtime_array(GpuType::f32()),
        source_table: None,
        source_column: None,
    });
    let tile = m.add_workgroup_var("tile", GpuType::array(GpuType::f32(), 64));

    m.add_function(GpuFunction {
        name: "tiled_reduce".into(),
        params: vec![lid_param("lid"), gid_param("gid"), wgid_param("wg")],
        ret: GpuReturn {
            ty: GpuType::Unit,
            binding: None,
        },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([64, 1, 1]),
        body: vec![
            GpuStmt::Let {
                id: 0,
                name: "li".into(),
                ty: GpuType::u32(),
                init: vec_x(GpuExpr::Param(0)),
                mutable: false,
            },
            GpuStmt::Let {
                id: 1,
                name: "gi".into(),
                ty: GpuType::u32(),
                init: vec_x(GpuExpr::Param(1)),
                mutable: false,
            },
            store_idx(tile, GpuExpr::Local(0), load_idx(input, GpuExpr::Local(1))),
            GpuStmt::barrier(GpuBarrier::WorkGroup),
            GpuStmt::For {
                init: Some(Box::new(GpuStmt::Let {
                    id: 2,
                    name: "stride".into(),
                    ty: GpuType::u32(),
                    init: GpuExpr::Literal(GpuLiteral::U32(32)),
                    mutable: true,
                })),
                cond: bin(
                    GpuBinaryOp::Gt,
                    GpuExpr::Local(2),
                    GpuExpr::Literal(GpuLiteral::U32(0)),
                ),
                step: Some(Box::new(GpuStmt::Assign {
                    target: GpuPlace::local(2),
                    value: bin(
                        GpuBinaryOp::Shr,
                        GpuExpr::Local(2),
                        GpuExpr::Literal(GpuLiteral::U32(1)),
                    ),
                })),
                body: vec![
                    GpuStmt::If {
                        cond: bin(GpuBinaryOp::Lt, GpuExpr::Local(0), GpuExpr::Local(2)),
                        then_body: vec![store_idx(
                            tile,
                            GpuExpr::Local(0),
                            bin(
                                GpuBinaryOp::Add,
                                load_idx(tile, GpuExpr::Local(0)),
                                load_idx(tile, bin(GpuBinaryOp::Add, GpuExpr::Local(0), GpuExpr::Local(2))),
                            ),
                        )],
                        else_body: Vec::new(),
                    },
                    GpuStmt::barrier(GpuBarrier::WorkGroup),
                ],
            },
            GpuStmt::If {
                cond: bin(
                    GpuBinaryOp::Eq,
                    GpuExpr::Local(0),
                    GpuExpr::Literal(GpuLiteral::U32(0)),
                ),
                then_body: vec![store_idx(
                    output,
                    vec_x(GpuExpr::Param(2)),
                    load_idx(tile, GpuExpr::Literal(GpuLiteral::U32(0))),
                )],
                else_body: Vec::new(),
            },
        ],
    });
    m
}

fn make_tiled_prefix_sum_module() -> GpuModule {
    let mut m = GpuModule::new("tiled_prefix_sum");
    let input = m.add_global(GpuGlobalVar {
        name: "input".into(),
        group: 0,
        binding: 0,
        space: GpuAddressSpace::StorageRead,
        ty: GpuType::runtime_array(GpuType::u32()),
        source_table: None,
        source_column: None,
    });
    let output = m.add_global(GpuGlobalVar {
        name: "output".into(),
        group: 0,
        binding: 1,
        space: GpuAddressSpace::StorageReadWrite,
        ty: GpuType::runtime_array(GpuType::u32()),
        source_table: None,
        source_column: None,
    });
    let tile_a = m.add_workgroup_var("tile_a", GpuType::array(GpuType::u32(), 64));
    let tile_b = m.add_workgroup_var("tile_b", GpuType::array(GpuType::u32(), 64));

    m.add_function(GpuFunction {
        name: "tiled_prefix_sum".into(),
        params: vec![lid_param("lid"), gid_param("gid")],
        ret: GpuReturn {
            ty: GpuType::Unit,
            binding: None,
        },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([64, 1, 1]),
        body: vec![
            GpuStmt::Let {
                id: 0,
                name: "li".into(),
                ty: GpuType::u32(),
                init: vec_x(GpuExpr::Param(0)),
                mutable: false,
            },
            GpuStmt::Let {
                id: 1,
                name: "gi".into(),
                ty: GpuType::u32(),
                init: vec_x(GpuExpr::Param(1)),
                mutable: false,
            },
            store_idx(tile_a, GpuExpr::Local(0), load_idx(input, GpuExpr::Local(1))),
            GpuStmt::barrier(GpuBarrier::WorkGroup),
            GpuStmt::For {
                init: Some(Box::new(GpuStmt::Let {
                    id: 2,
                    name: "offset".into(),
                    ty: GpuType::u32(),
                    init: GpuExpr::Literal(GpuLiteral::U32(1)),
                    mutable: true,
                })),
                cond: bin(
                    GpuBinaryOp::Lt,
                    GpuExpr::Local(2),
                    GpuExpr::Literal(GpuLiteral::U32(64)),
                ),
                step: Some(Box::new(GpuStmt::Assign {
                    target: GpuPlace::local(2),
                    value: bin(
                        GpuBinaryOp::Shl,
                        GpuExpr::Local(2),
                        GpuExpr::Literal(GpuLiteral::U32(1)),
                    ),
                })),
                body: vec![
                    GpuStmt::If {
                        cond: bin(GpuBinaryOp::Ge, GpuExpr::Local(0), GpuExpr::Local(2)),
                        then_body: vec![store_idx(
                            tile_b,
                            GpuExpr::Local(0),
                            bin(
                                GpuBinaryOp::Add,
                                load_idx(tile_a, GpuExpr::Local(0)),
                                load_idx(tile_a, bin(GpuBinaryOp::Sub, GpuExpr::Local(0), GpuExpr::Local(2))),
                            ),
                        )],
                        else_body: vec![store_idx(
                            tile_b,
                            GpuExpr::Local(0),
                            load_idx(tile_a, GpuExpr::Local(0)),
                        )],
                    },
                    GpuStmt::barrier(GpuBarrier::WorkGroup),
                    store_idx(tile_a, GpuExpr::Local(0), load_idx(tile_b, GpuExpr::Local(0))),
                    GpuStmt::barrier(GpuBarrier::WorkGroup),
                ],
            },
            store_idx(output, GpuExpr::Local(1), load_idx(tile_a, GpuExpr::Local(0))),
        ],
    });
    m
}

fn make_tiled_matmul_module() -> GpuModule {
    let mut m = GpuModule::new("tiled_matmul");
    let dims_ty = m.add_struct(GpuStructDef {
        name: "MatDims".into(),
        is_copy: true,
        fields: vec![
            GpuStructField {
                name: "n".into(),
                ty: GpuType::u32(),
                binding: None,
            },
            GpuStructField {
                name: "pad0".into(),
                ty: GpuType::u32(),
                binding: None,
            },
            GpuStructField {
                name: "pad1".into(),
                ty: GpuType::u32(),
                binding: None,
            },
            GpuStructField {
                name: "pad2".into(),
                ty: GpuType::u32(),
                binding: None,
            },
        ],
    });
    let dims = m.add_global(GpuGlobalVar {
        name: "dims".into(),
        group: 0,
        binding: 0,
        space: GpuAddressSpace::Uniform,
        ty: GpuType::Struct(dims_ty),
        source_table: None,
        source_column: None,
    });
    let mat_a = m.add_global(GpuGlobalVar {
        name: "mat_a".into(),
        group: 0,
        binding: 1,
        space: GpuAddressSpace::StorageRead,
        ty: GpuType::runtime_array(GpuType::f32()),
        source_table: None,
        source_column: None,
    });
    let mat_b = m.add_global(GpuGlobalVar {
        name: "mat_b".into(),
        group: 0,
        binding: 2,
        space: GpuAddressSpace::StorageRead,
        ty: GpuType::runtime_array(GpuType::f32()),
        source_table: None,
        source_column: None,
    });
    let mat_c = m.add_global(GpuGlobalVar {
        name: "mat_c".into(),
        group: 0,
        binding: 3,
        space: GpuAddressSpace::StorageReadWrite,
        ty: GpuType::runtime_array(GpuType::f32()),
        source_table: None,
        source_column: None,
    });
    let tile_a = m.add_workgroup_var("tile_a", GpuType::array(GpuType::f32(), 64));
    let tile_b = m.add_workgroup_var("tile_b", GpuType::array(GpuType::f32(), 64));

    let swizzle_y = |e: GpuExpr| GpuExpr::Swizzle {
        base: Box::new(e),
        components: vec![1],
    };

    m.add_function(GpuFunction {
        name: "tiled_matmul".into(),
        params: vec![lid_param("lid"), gid_param("gid")],
        ret: GpuReturn {
            ty: GpuType::Unit,
            binding: None,
        },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([8, 8, 1]),
        body: vec![
            GpuStmt::Let {
                id: 0,
                name: "n".into(),
                ty: GpuType::u32(),
                init: GpuExpr::Field {
                    base: Box::new(GpuExpr::Global(dims)),
                    index: 0,
                },
                mutable: false,
            },
            GpuStmt::Let {
                id: 1,
                name: "lx".into(),
                ty: GpuType::u32(),
                init: vec_x(GpuExpr::Param(0)),
                mutable: false,
            },
            GpuStmt::Let {
                id: 2,
                name: "ly".into(),
                ty: GpuType::u32(),
                init: swizzle_y(GpuExpr::Param(0)),
                mutable: false,
            },
            GpuStmt::Let {
                id: 3,
                name: "col".into(),
                ty: GpuType::u32(),
                init: vec_x(GpuExpr::Param(1)),
                mutable: false,
            },
            GpuStmt::Let {
                id: 4,
                name: "row".into(),
                ty: GpuType::u32(),
                init: swizzle_y(GpuExpr::Param(1)),
                mutable: false,
            },
            GpuStmt::Let {
                id: 5,
                name: "acc".into(),
                ty: GpuType::f32(),
                init: GpuExpr::Literal(GpuLiteral::F32(0.0)),
                mutable: true,
            },
            GpuStmt::Let {
                id: 6,
                name: "num_tiles".into(),
                ty: GpuType::u32(),
                init: bin(
                    GpuBinaryOp::Div,
                    GpuExpr::Local(0),
                    GpuExpr::Literal(GpuLiteral::U32(8)),
                ),
                mutable: false,
            },
            GpuStmt::For {
                init: Some(Box::new(GpuStmt::Let {
                    id: 7,
                    name: "t".into(),
                    ty: GpuType::u32(),
                    init: GpuExpr::Literal(GpuLiteral::U32(0)),
                    mutable: true,
                })),
                cond: bin(GpuBinaryOp::Lt, GpuExpr::Local(7), GpuExpr::Local(6)),
                step: Some(Box::new(GpuStmt::Assign {
                    target: GpuPlace::local(7),
                    value: bin(
                        GpuBinaryOp::Add,
                        GpuExpr::Local(7),
                        GpuExpr::Literal(GpuLiteral::U32(1)),
                    ),
                })),
                body: vec![
                    GpuStmt::Let {
                        id: 8,
                        name: "t_slot".into(),
                        ty: GpuType::u32(),
                        init: bin(
                            GpuBinaryOp::Add,
                            bin(
                                GpuBinaryOp::Mul,
                                GpuExpr::Local(2),
                                GpuExpr::Literal(GpuLiteral::U32(8)),
                            ),
                            GpuExpr::Local(1),
                        ),
                        mutable: false,
                    },
                    store_idx(
                        tile_a,
                        GpuExpr::Local(8),
                        load_idx(
                            mat_a,
                            bin(
                                GpuBinaryOp::Add,
                                bin(GpuBinaryOp::Mul, GpuExpr::Local(4), GpuExpr::Local(0)),
                                bin(
                                    GpuBinaryOp::Add,
                                    bin(
                                        GpuBinaryOp::Mul,
                                        GpuExpr::Local(7),
                                        GpuExpr::Literal(GpuLiteral::U32(8)),
                                    ),
                                    GpuExpr::Local(1),
                                ),
                            ),
                        ),
                    ),
                    store_idx(
                        tile_b,
                        GpuExpr::Local(8),
                        load_idx(
                            mat_b,
                            bin(
                                GpuBinaryOp::Add,
                                bin(
                                    GpuBinaryOp::Mul,
                                    bin(
                                        GpuBinaryOp::Add,
                                        bin(
                                            GpuBinaryOp::Mul,
                                            GpuExpr::Local(7),
                                            GpuExpr::Literal(GpuLiteral::U32(8)),
                                        ),
                                        GpuExpr::Local(2),
                                    ),
                                    GpuExpr::Local(0),
                                ),
                                GpuExpr::Local(3),
                            ),
                        ),
                    ),
                    GpuStmt::barrier(GpuBarrier::WorkGroup),
                    GpuStmt::For {
                        init: Some(Box::new(GpuStmt::Let {
                            id: 9,
                            name: "k".into(),
                            ty: GpuType::u32(),
                            init: GpuExpr::Literal(GpuLiteral::U32(0)),
                            mutable: true,
                        })),
                        cond: bin(
                            GpuBinaryOp::Lt,
                            GpuExpr::Local(9),
                            GpuExpr::Literal(GpuLiteral::U32(8)),
                        ),
                        step: Some(Box::new(GpuStmt::Assign {
                            target: GpuPlace::local(9),
                            value: bin(
                                GpuBinaryOp::Add,
                                GpuExpr::Local(9),
                                GpuExpr::Literal(GpuLiteral::U32(1)),
                            ),
                        })),
                        body: vec![GpuStmt::Assign {
                            target: GpuPlace::local(5),
                            value: bin(
                                GpuBinaryOp::Add,
                                GpuExpr::Local(5),
                                bin(
                                    GpuBinaryOp::Mul,
                                    load_idx(
                                        tile_a,
                                        bin(
                                            GpuBinaryOp::Add,
                                            bin(
                                                GpuBinaryOp::Mul,
                                                GpuExpr::Local(2),
                                                GpuExpr::Literal(GpuLiteral::U32(8)),
                                            ),
                                            GpuExpr::Local(9),
                                        ),
                                    ),
                                    load_idx(
                                        tile_b,
                                        bin(
                                            GpuBinaryOp::Add,
                                            bin(
                                                GpuBinaryOp::Mul,
                                                GpuExpr::Local(9),
                                                GpuExpr::Literal(GpuLiteral::U32(8)),
                                            ),
                                            GpuExpr::Local(1),
                                        ),
                                    ),
                                ),
                            ),
                        }],
                    },
                    GpuStmt::barrier(GpuBarrier::WorkGroup),
                ],
            },
            store_idx(
                mat_c,
                bin(
                    GpuBinaryOp::Add,
                    bin(GpuBinaryOp::Mul, GpuExpr::Local(4), GpuExpr::Local(0)),
                    GpuExpr::Local(3),
                ),
                GpuExpr::Local(5),
            ),
        ],
    });
    m
}

fn assert_divergent(module: &GpuModule, label: &str) {
    let err = validate_gpu_module(module, &BackendLimits::default())
        .expect_err(&format!("{label}: expected E_GPU_DIVERGENT_BARRIER"));
    assert_eq!(
        err.kind,
        GpuErrorKind::DivergentBarrier,
        "{label}: wrong error kind: {err}"
    );
    assert_eq!(err.code(), Some("E_GPU_DIVERGENT_BARRIER"));
    assert!(
        err.to_string().contains("E_GPU_DIVERGENT_BARRIER"),
        "{label}: Display missing code: {err}"
    );
}

#[test]
fn workgroup_tiled_kernels_emit_all_four_backends_sm60() {
    for (name, module, expected_wg_bytes) in [
        ("tiled_reduce", make_tiled_reduce_module(), 256u32),
        ("tiled_prefix_sum", make_tiled_prefix_sum_module(), 512u32),
        ("tiled_matmul", make_tiled_matmul_module(), 512u32),
    ] {
        let bundle = compile_gpu_module(&module, &BackendLimits::default(), &sm60_options())
            .unwrap_or_else(|e| panic!("{name} failed: {e}"));
        assert_eq!(bundle.manifest.workgroup_storage_bytes, expected_wg_bytes, "{name}");
        assert!(bundle.shaders.wgsl.contains("var<workgroup>"), "{name} WGSL missing workgroup var");
        assert!(bundle.shaders.wgsl.contains("workgroupBarrier()"), "{name} WGSL missing barrier");
        assert!(bundle.shaders.msl.contains("threadgroup "), "{name} MSL missing threadgroup");
        assert!(bundle.shaders.msl.contains("threadgroup_barrier"), "{name} MSL missing barrier");
        assert!(bundle.shaders.hlsl.contains("groupshared "), "{name} HLSL missing groupshared");
        assert!(bundle.shaders.hlsl.contains("GroupMemoryBarrierWithGroupSync"), "{name} HLSL missing barrier");
        assert!(!bundle.shaders.spirv_words.is_empty(), "{name} SPIR-V empty");
        assert_eq!(bundle.shaders.spirv_words[0], 0x0723_0203, "{name} SPIR-V magic");
        assert!(
            bundle.manifest.metal_bindings.iter().all(|b| b.namespace == "buffer"),
            "{name} workgroup var leaked into Metal bindings: {:?}",
            bundle.manifest.metal_bindings
        );
    }
}

#[test]
fn workgroup_scalar_struct_and_storage_barrier_compile() {
    let mut m = GpuModule::new("wg_scalar_struct_storage");
    let acc_ty = m.add_struct(GpuStructDef {
        name: "TileAcc".into(),
        is_copy: true,
        fields: vec![
            GpuStructField {
                name: "sum".into(),
                ty: GpuType::u32(),
                binding: None,
            },
            GpuStructField {
                name: "count".into(),
                ty: GpuType::u32(),
                binding: None,
            },
        ],
    });
    let out = m.add_global(GpuGlobalVar {
        name: "out".into(),
        group: 0,
        binding: 0,
        space: GpuAddressSpace::StorageReadWrite,
        ty: GpuType::runtime_array(GpuType::u32()),
        source_table: None,
        source_column: None,
    });
    let shared_scalar = m.add_workgroup_var("shared_flag", GpuType::u32());
    let shared_struct = m.add_workgroup_var("shared_acc", GpuType::Struct(acc_ty));

    m.add_function(GpuFunction {
        name: "main".into(),
        params: vec![
            lid_param("lid"),
            GpuParam {
                mutable: false,
                name: "gid".into(),
                ty: GpuType::vec3u(),
                binding: Some(GpuIoBinding::Builtin(GpuBuiltin::GlobalInvocationId)),
            },
        ],
        ret: GpuReturn {
            ty: GpuType::Unit,
            binding: None,
        },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([32, 1, 1]),
        body: vec![
            // Guard scalar/struct workgroup initialization to lane 0 and index
            // storage output by global_invocation_id so the fixture is race-free.
            GpuStmt::If {
                cond: bin(GpuBinaryOp::Eq, vec_x(GpuExpr::Param(0)), GpuExpr::Literal(GpuLiteral::U32(0))),
                then_body: vec![
                    GpuStmt::Assign {
                        target: GpuPlace::global(shared_scalar),
                        value: GpuExpr::Literal(GpuLiteral::U32(1)),
                    },
                    GpuStmt::Assign {
                        target: GpuPlace::global(shared_struct).field(0),
                        value: GpuExpr::Literal(GpuLiteral::U32(42)),
                    },
                ],
                else_body: Vec::new(),
            },
            GpuStmt::barrier(GpuBarrier::All),
            GpuStmt::barrier(GpuBarrier::Storage),
            store_idx(
                out,
                vec_x(GpuExpr::Param(1)),
                bin(
                    GpuBinaryOp::Add,
                    GpuExpr::Global(shared_scalar),
                    GpuExpr::Field {
                        base: Box::new(GpuExpr::Global(shared_struct)),
                        index: 0,
                    },
                ),
            ),
        ],
    });

    let bundle = compile_gpu_module(&m, &BackendLimits::default(), &sm60_options())
        .expect("scalar/struct workgroup + storage barrier");
    assert_eq!(bundle.manifest.workgroup_storage_bytes, 12);
    assert!(bundle.shaders.wgsl.contains("storageBarrier()"));
    assert!(bundle.shaders.wgsl.contains("workgroupBarrier()"));
}

#[test]
fn positive_uniform_control_flow_barriers_pass() {
    let mut m = GpuModule::new("uniform_positive");
    let cfg_ty = m.add_struct(GpuStructDef {
        name: "Cfg".into(),
        is_copy: true,
        fields: vec![GpuStructField {
            name: "iters".into(),
            ty: GpuType::u32(),
            binding: None,
        }],
    });
    let cfg = m.add_global(GpuGlobalVar {
        name: "cfg".into(),
        group: 0,
        binding: 0,
        space: GpuAddressSpace::Uniform,
        ty: GpuType::Struct(cfg_ty),
        source_table: None,
        source_column: None,
    });
    let sync_helper = m.add_function(GpuFunction {
        name: "sync_step".into(),
        params: vec![GpuParam {
            mutable: false,
            name: "do_sync".into(),
            ty: GpuType::bool(),
            binding: None,
        }],
        ret: GpuReturn {
            ty: GpuType::Unit,
            binding: None,
        },
        stage: None,
        workgroup_size: None,
        body: vec![GpuStmt::If {
            cond: GpuExpr::Param(0),
            then_body: vec![GpuStmt::barrier(GpuBarrier::WorkGroup)],
            else_body: Vec::new(),
        }],
    });
    m.add_function(GpuFunction {
        name: "main".into(),
        params: vec![lid_param("lid"), wgid_param("wg")],
        ret: GpuReturn {
            ty: GpuType::Unit,
            binding: None,
        },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([32, 1, 1]),
        body: vec![
            // Uniform return on uniform condition keeps surviving threads uniform.
            GpuStmt::If {
                cond: bin(
                    GpuBinaryOp::Eq,
                    vec_x(GpuExpr::Param(1)),
                    GpuExpr::Literal(GpuLiteral::U32(99)),
                ),
                then_body: vec![GpuStmt::Return(None)],
                else_body: Vec::new(),
            },
            // Divergent branch without return/break/continue reconverges before barrier.
            GpuStmt::If {
                cond: bin(
                    GpuBinaryOp::Eq,
                    vec_x(GpuExpr::Param(0)),
                    GpuExpr::Literal(GpuLiteral::U32(0)),
                ),
                then_body: vec![GpuStmt::Let {
                    id: 0,
                    name: "tmp".into(),
                    ty: GpuType::u32(),
                    init: GpuExpr::Literal(GpuLiteral::U32(1)),
                    mutable: false,
                }],
                else_body: Vec::new(),
            },
            GpuStmt::barrier(GpuBarrier::WorkGroup),
            // Uniform loop with uniform continue and uniform helper barrier call.
            GpuStmt::For {
                init: Some(Box::new(GpuStmt::Let {
                    id: 1,
                    name: "i".into(),
                    ty: GpuType::u32(),
                    init: GpuExpr::Literal(GpuLiteral::U32(0)),
                    mutable: true,
                })),
                cond: bin(
                    GpuBinaryOp::Lt,
                    GpuExpr::Local(1),
                    GpuExpr::Field {
                        base: Box::new(GpuExpr::Global(cfg)),
                        index: 0,
                    },
                ),
                step: Some(Box::new(GpuStmt::Assign {
                    target: GpuPlace::local(1),
                    value: bin(
                        GpuBinaryOp::Add,
                        GpuExpr::Local(1),
                        GpuExpr::Literal(GpuLiteral::U32(1)),
                    ),
                })),
                body: vec![
                    GpuStmt::If {
                        cond: bin(
                            GpuBinaryOp::Eq,
                            GpuExpr::Local(1),
                            GpuExpr::Literal(GpuLiteral::U32(2)),
                        ),
                        then_body: vec![GpuStmt::Continue],
                        else_body: Vec::new(),
                    },
                    GpuStmt::Expr(GpuExpr::Call {
                        func: sync_helper,
                        args: vec![GpuExpr::Literal(GpuLiteral::Bool(true))],
                    }),
                ],
            },
        ],
    });
    validate_gpu_module(&m, &BackendLimits::default()).expect("uniform control flow should pass");
}

#[test]
fn divergent_barriers_rejected_with_diagnostic_code() {
    // 1. Divergent if on local_invocation_id.
    let mut m1 = GpuModule::new("div_lid");
    m1.add_function(GpuFunction {
        name: "main".into(),
        params: vec![lid_param("lid")],
        ret: GpuReturn { ty: GpuType::Unit, binding: None },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([32, 1, 1]),
        body: vec![GpuStmt::If {
            cond: bin(GpuBinaryOp::Eq, vec_x(GpuExpr::Param(0)), GpuExpr::Literal(GpuLiteral::U32(0))),
            then_body: vec![GpuStmt::barrier(GpuBarrier::WorkGroup)],
            else_body: Vec::new(),
        }],
    });
    assert_divergent(&m1, "if lid.x == 0");

    // 2. Divergent if on local_invocation_index.
    let mut m2 = GpuModule::new("div_lidx");
    m2.add_function(GpuFunction {
        name: "main".into(),
        params: vec![local_idx_param("idx")],
        ret: GpuReturn { ty: GpuType::Unit, binding: None },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([32, 1, 1]),
        body: vec![GpuStmt::If {
            cond: bin(GpuBinaryOp::Lt, GpuExpr::Param(0), GpuExpr::Literal(GpuLiteral::U32(16))),
            then_body: vec![GpuStmt::barrier(GpuBarrier::WorkGroup)],
            else_body: Vec::new(),
        }],
    });
    assert_divergent(&m2, "if local_idx < 16");

    // 3. Divergent if on global_invocation_id.
    let mut m3 = GpuModule::new("div_gid");
    m3.add_function(GpuFunction {
        name: "main".into(),
        params: vec![gid_param("gid")],
        ret: GpuReturn { ty: GpuType::Unit, binding: None },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([32, 1, 1]),
        body: vec![GpuStmt::If {
            cond: bin(GpuBinaryOp::Lt, vec_x(GpuExpr::Param(0)), GpuExpr::Literal(GpuLiteral::U32(10))),
            then_body: vec![GpuStmt::barrier(GpuBarrier::Storage)],
            else_body: Vec::new(),
        }],
    });
    assert_divergent(&m3, "if gid.x < 10 storage_barrier");

    // 4. Divergent if on storage buffer load.
    let mut m4 = GpuModule::new("div_storage");
    let buf = m4.add_global(GpuGlobalVar {
        name: "buf".into(),
        group: 0,
        binding: 0,
        space: GpuAddressSpace::StorageRead,
        ty: GpuType::runtime_array(GpuType::u32()),
        source_table: None,
        source_column: None,
    });
    m4.add_function(GpuFunction {
        name: "main".into(),
        params: vec![lid_param("lid")],
        ret: GpuReturn { ty: GpuType::Unit, binding: None },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([32, 1, 1]),
        body: vec![GpuStmt::If {
            cond: bin(
                GpuBinaryOp::Gt,
                load_idx(buf, GpuExpr::Literal(GpuLiteral::U32(0))),
                GpuExpr::Literal(GpuLiteral::U32(0)),
            ),
            then_body: vec![GpuStmt::barrier(GpuBarrier::WorkGroup)],
            else_body: Vec::new(),
        }],
    });
    assert_divergent(&m4, "if storage[0] > 0");

    // 5. Divergent if on workgroup memory load.
    let mut m5 = GpuModule::new("div_wg_mem");
    let tile = m5.add_workgroup_var("tile", GpuType::array(GpuType::u32(), 32));
    m5.add_function(GpuFunction {
        name: "main".into(),
        params: vec![lid_param("lid")],
        ret: GpuReturn { ty: GpuType::Unit, binding: None },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([32, 1, 1]),
        body: vec![GpuStmt::If {
            cond: bin(
                GpuBinaryOp::Gt,
                load_idx(tile, GpuExpr::Literal(GpuLiteral::U32(0))),
                GpuExpr::Literal(GpuLiteral::U32(0)),
            ),
            then_body: vec![GpuStmt::barrier(GpuBarrier::WorkGroup)],
            else_body: Vec::new(),
        }],
    });
    assert_divergent(&m5, "if tile[0] > 0");

    // 6. Divergent for-loop condition.
    let mut m6 = GpuModule::new("div_loop");
    m6.add_function(GpuFunction {
        name: "main".into(),
        params: vec![lid_param("lid")],
        ret: GpuReturn { ty: GpuType::Unit, binding: None },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([32, 1, 1]),
        body: vec![GpuStmt::For {
            init: Some(Box::new(GpuStmt::Let {
                id: 0,
                name: "i".into(),
                ty: GpuType::u32(),
                init: GpuExpr::Literal(GpuLiteral::U32(0)),
                mutable: true,
            })),
            cond: bin(GpuBinaryOp::Lt, GpuExpr::Local(0), vec_x(GpuExpr::Param(0))),
            step: Some(Box::new(GpuStmt::Assign {
                target: GpuPlace::local(0),
                value: bin(GpuBinaryOp::Add, GpuExpr::Local(0), GpuExpr::Literal(GpuLiteral::U32(1))),
            })),
            body: vec![GpuStmt::barrier(GpuBarrier::WorkGroup)],
        }],
    });
    assert_divergent(&m6, "for i < lid.x");

    // 7. Nested uniform if inside divergent if.
    let mut m7 = GpuModule::new("div_nested");
    m7.add_function(GpuFunction {
        name: "main".into(),
        params: vec![lid_param("lid")],
        ret: GpuReturn { ty: GpuType::Unit, binding: None },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([32, 1, 1]),
        body: vec![GpuStmt::If {
            cond: bin(GpuBinaryOp::Lt, vec_x(GpuExpr::Param(0)), GpuExpr::Literal(GpuLiteral::U32(8))),
            then_body: vec![GpuStmt::If {
                cond: GpuExpr::Literal(GpuLiteral::Bool(true)),
                then_body: vec![GpuStmt::barrier(GpuBarrier::WorkGroup)],
                else_body: Vec::new(),
            }],
            else_body: Vec::new(),
        }],
    });
    assert_divergent(&m7, "nested uniform inside divergent");

    // 8. Divergent early return before barrier.
    let mut m8 = GpuModule::new("div_early_return");
    m8.add_function(GpuFunction {
        name: "main".into(),
        params: vec![lid_param("lid")],
        ret: GpuReturn { ty: GpuType::Unit, binding: None },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([32, 1, 1]),
        body: vec![
            GpuStmt::If {
                cond: bin(GpuBinaryOp::Eq, vec_x(GpuExpr::Param(0)), GpuExpr::Literal(GpuLiteral::U32(0))),
                then_body: vec![GpuStmt::Return(None)],
                else_body: Vec::new(),
            },
            GpuStmt::barrier(GpuBarrier::WorkGroup),
        ],
    });
    assert_divergent(&m8, "early return before barrier");

    // 9. Divergent break in loop before barrier.
    let mut m9 = GpuModule::new("div_break");
    m9.add_function(GpuFunction {
        name: "main".into(),
        params: vec![lid_param("lid")],
        ret: GpuReturn { ty: GpuType::Unit, binding: None },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([32, 1, 1]),
        body: vec![GpuStmt::Loop {
            body: vec![
                GpuStmt::If {
                    cond: bin(GpuBinaryOp::Eq, vec_x(GpuExpr::Param(0)), GpuExpr::Literal(GpuLiteral::U32(0))),
                    then_body: vec![GpuStmt::Break],
                    else_body: Vec::new(),
                },
                GpuStmt::barrier(GpuBarrier::WorkGroup),
            ],
            continuing: Vec::new(),
        }],
    });
    assert_divergent(&m9, "divergent break in loop");

    // 10. Divergent continue in loop before barrier.
    let mut m10 = GpuModule::new("div_continue");
    m10.add_function(GpuFunction {
        name: "main".into(),
        params: vec![lid_param("lid")],
        ret: GpuReturn { ty: GpuType::Unit, binding: None },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([32, 1, 1]),
        body: vec![GpuStmt::Loop {
            body: vec![
                GpuStmt::If {
                    cond: bin(GpuBinaryOp::Eq, vec_x(GpuExpr::Param(0)), GpuExpr::Literal(GpuLiteral::U32(0))),
                    then_body: vec![GpuStmt::Continue],
                    else_body: Vec::new(),
                },
                GpuStmt::barrier(GpuBarrier::WorkGroup),
            ],
            continuing: Vec::new(),
        }],
    });
    assert_divergent(&m10, "divergent continue in loop");

    // 11. Local tainted by assignment in divergent branch.
    let mut m11 = GpuModule::new("div_tainted_local");
    m11.add_function(GpuFunction {
        name: "main".into(),
        params: vec![lid_param("lid")],
        ret: GpuReturn { ty: GpuType::Unit, binding: None },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([32, 1, 1]),
        body: vec![
            GpuStmt::Let {
                id: 0,
                name: "flag".into(),
                ty: GpuType::bool(),
                init: GpuExpr::Literal(GpuLiteral::Bool(false)),
                mutable: true,
            },
            GpuStmt::If {
                cond: bin(GpuBinaryOp::Eq, vec_x(GpuExpr::Param(0)), GpuExpr::Literal(GpuLiteral::U32(0))),
                then_body: vec![GpuStmt::Assign {
                    target: GpuPlace::local(0),
                    value: GpuExpr::Literal(GpuLiteral::Bool(true)),
                }],
                else_body: Vec::new(),
            },
            GpuStmt::If {
                cond: GpuExpr::Local(0),
                then_body: vec![GpuStmt::barrier(GpuBarrier::WorkGroup)],
                else_body: Vec::new(),
            },
        ],
    });
    assert_divergent(&m11, "local tainted in divergent branch");

    // 12. Loop-carried divergence (fixed-point required).
    let mut m12 = GpuModule::new("div_loop_carried");
    m12.add_function(GpuFunction {
        name: "main".into(),
        params: vec![lid_param("lid")],
        ret: GpuReturn { ty: GpuType::Unit, binding: None },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([32, 1, 1]),
        body: vec![
            GpuStmt::Let {
                id: 0,
                name: "done".into(),
                ty: GpuType::bool(),
                init: GpuExpr::Literal(GpuLiteral::Bool(false)),
                mutable: true,
            },
            GpuStmt::Loop {
                body: vec![
                    GpuStmt::If {
                        cond: GpuExpr::Local(0),
                        then_body: vec![GpuStmt::Break],
                        else_body: Vec::new(),
                    },
                    GpuStmt::barrier(GpuBarrier::WorkGroup),
                    GpuStmt::If {
                        cond: bin(GpuBinaryOp::Eq, vec_x(GpuExpr::Param(0)), GpuExpr::Literal(GpuLiteral::U32(0))),
                        then_body: vec![GpuStmt::Assign {
                            target: GpuPlace::local(0),
                            value: GpuExpr::Literal(GpuLiteral::Bool(true)),
                        }],
                        else_body: Vec::new(),
                    },
                ],
                continuing: Vec::new(),
            },
        ],
    });
    assert_divergent(&m12, "loop-carried divergence");

    // 13. Helper containing conditional barrier invoked with non-uniform arg.
    let mut m13 = GpuModule::new("div_helper_arg");
    let helper = m13.add_function(GpuFunction {
        name: "maybe_sync".into(),
        params: vec![GpuParam {
            mutable: false,
            name: "cond".into(),
            ty: GpuType::bool(),
            binding: None,
        }],
        ret: GpuReturn { ty: GpuType::Unit, binding: None },
        stage: None,
        workgroup_size: None,
        body: vec![GpuStmt::If {
            cond: GpuExpr::Param(0),
            then_body: vec![GpuStmt::barrier(GpuBarrier::WorkGroup)],
            else_body: Vec::new(),
        }],
    });
    m13.add_function(GpuFunction {
        name: "main".into(),
        params: vec![lid_param("lid")],
        ret: GpuReturn { ty: GpuType::Unit, binding: None },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([32, 1, 1]),
        body: vec![GpuStmt::Expr(GpuExpr::Call {
            func: helper,
            args: vec![bin(
                GpuBinaryOp::Eq,
                vec_x(GpuExpr::Param(0)),
                GpuExpr::Literal(GpuLiteral::U32(0)),
            )],
        })],
    });
    assert_divergent(&m13, "helper conditional barrier with non-uniform arg");
}

#[test]
fn workgroup_stage_size_and_value_position_limits_enforced() {
    // Workgroup var in vertex shader rejected.
    let mut m_vert = GpuModule::new("wg_in_vert");
    let tile = m_vert.add_workgroup_var("tile", GpuType::f32());
    m_vert.add_function(GpuFunction {
        name: "vs".into(),
        params: Vec::new(),
        ret: GpuReturn {
            ty: GpuType::vec4(),
            binding: Some(GpuIoBinding::Builtin(GpuBuiltin::Position)),
        },
        stage: Some(GpuStage::Vertex),
        workgroup_size: None,
        body: vec![GpuStmt::Return(Some(GpuExpr::VectorCompose {
            size: GpuVecSize::Quad,
            scalar: GpuScalar::F32,
            args: vec![GpuExpr::Global(tile)],
        }))],
    });
    assert!(validate_gpu_module(&m_vert, &BackendLimits::default()).is_err());

    // Barrier in fragment shader rejected.
    let mut m_frag = GpuModule::new("barrier_in_frag");
    m_frag.add_function(GpuFunction {
        name: "fs".into(),
        params: Vec::new(),
        ret: GpuReturn {
            ty: GpuType::vec4(),
            binding: Some(GpuIoBinding::Location(0)),
        },
        stage: Some(GpuStage::Fragment),
        workgroup_size: None,
        body: vec![
            GpuStmt::barrier(GpuBarrier::WorkGroup),
            GpuStmt::Return(Some(GpuExpr::VectorCompose {
                size: GpuVecSize::Quad,
                scalar: GpuScalar::F32,
                args: vec![GpuExpr::Literal(GpuLiteral::F32(1.0))],
            })),
        ],
    });
    assert!(validate_gpu_module(&m_frag, &BackendLimits::default()).is_err());

    // Barrier in value position rejected.
    let mut m_val = GpuModule::new("barrier_as_value");
    m_val.add_function(GpuFunction {
        name: "cs".into(),
        params: Vec::new(),
        ret: GpuReturn { ty: GpuType::Unit, binding: None },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([1, 1, 1]),
        body: vec![GpuStmt::Let {
            id: 0,
            name: "bad".into(),
            ty: GpuType::Unit,
            init: GpuExpr::Barrier(GpuBarrier::WorkGroup),
            mutable: false,
        }],
    });
    assert!(validate_gpu_module(&m_val, &BackendLimits::default()).is_err());

    // Exceeding max_workgroup_storage_bytes rejected.
    let mut m_big = GpuModule::new("wg_too_big");
    let big = m_big.add_workgroup_var("big", GpuType::array(GpuType::f32(), 4097));
    m_big.add_function(GpuFunction {
        name: "cs".into(),
        params: Vec::new(),
        ret: GpuReturn { ty: GpuType::Unit, binding: None },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([1, 1, 1]),
        body: vec![store_idx(
            big,
            GpuExpr::Literal(GpuLiteral::U32(0)),
            GpuExpr::Literal(GpuLiteral::F32(1.0)),
        )],
    });
    assert!(validate_gpu_module(&m_big, &BackendLimits::default()).is_err());
}

#[test]
fn gpu_binding_exclusivity_hazards_and_dirty_masks() {
    let mut planner = GpuBindingExclusivity::new();
    let col0 = GpuResourceTarget::Column { buffer_id: 7, column_index: 0 };
    let col1 = GpuResourceTarget::Column { buffer_id: 7, column_index: 1 };
    let whole = GpuResourceTarget::Buffer { buffer_id: 7 };

    // Multiple reads on same column allowed.
    let p_ro = planner
        .record_dispatch(&GpuDispatchSpec {
            name: "dual_read".into(),
            bindings: vec![
                GpuResourceBinding { resource: col0, group: 0, binding: 0, access: GpuAccessMode::Read },
                GpuResourceBinding { resource: col0, group: 0, binding: 1, access: GpuAccessMode::Read },
            ],
        })
        .expect("shared reads allowed");
    assert!(p_ro.hazards.is_empty());

    // Disjoint columns (col0 RW + col1 R) allowed; WAR hazard on col0 from prior read.
    let p_disjoint = planner
        .record_dispatch(&GpuDispatchSpec {
            name: "disjoint_cols".into(),
            bindings: vec![
                GpuResourceBinding { resource: col0, group: 0, binding: 0, access: GpuAccessMode::ReadWrite },
                GpuResourceBinding { resource: col1, group: 0, binding: 1, access: GpuAccessMode::Read },
            ],
        })
        .expect("disjoint columns allowed");
    assert_eq!(
        p_disjoint.hazards,
        vec![GpuResourceHazard {
            resource: col0,
            kind: GpuHazardKind::WriteAfterRead,
        }]
    );
    assert_eq!(planner.gpu_dirty_mask(7), DirtyMask { columns: 1, whole: false });

    // Same column with ReadWrite + Read rejected.
    let alias_err = planner
        .record_dispatch(&GpuDispatchSpec {
            name: "alias_col".into(),
            bindings: vec![
                GpuResourceBinding { resource: col0, group: 0, binding: 0, access: GpuAccessMode::ReadWrite },
                GpuResourceBinding { resource: col0, group: 0, binding: 1, access: GpuAccessMode::Read },
            ],
        })
        .expect_err("aliased RW+R must fail");
    assert_eq!(alias_err.kind, GpuErrorKind::BindingAlias);
    assert_eq!(alias_err.code(), Some("E_GPU_BINDING_ALIAS"));

    // Whole buffer Read + Column ReadWrite rejected.
    let whole_err = planner
        .record_dispatch(&GpuDispatchSpec {
            name: "alias_whole".into(),
            bindings: vec![
                GpuResourceBinding { resource: whole, group: 0, binding: 0, access: GpuAccessMode::Read },
                GpuResourceBinding { resource: col1, group: 0, binding: 1, access: GpuAccessMode::ReadWrite },
            ],
        })
        .expect_err("whole buffer + column RW must fail");
    assert_eq!(whole_err.kind, GpuErrorKind::BindingAlias);

    // Subsequent read of col0 emits RAW; subsequent write of col0 emits WAW.
    let p_raw = planner
        .record_dispatch(&GpuDispatchSpec {
            name: "read_after_write".into(),
            bindings: vec![GpuResourceBinding {
                resource: col0,
                group: 0,
                binding: 0,
                access: GpuAccessMode::Read,
            }],
        })
        .expect("raw dispatch");
    assert_eq!(
        p_raw.hazards,
        vec![GpuResourceHazard {
            resource: col0,
            kind: GpuHazardKind::ReadAfterWrite,
        }]
    );
    let _ = planner
        .record_dispatch(&GpuDispatchSpec {
            name: "write_again".into(),
            bindings: vec![GpuResourceBinding {
                resource: col0,
                group: 0,
                binding: 0,
                access: GpuAccessMode::ReadWrite,
            }],
        })
        .expect("write again");
    let p_waw = planner
        .record_dispatch(&GpuDispatchSpec {
            name: "waw".into(),
            bindings: vec![GpuResourceBinding {
                resource: col0,
                group: 0,
                binding: 0,
                access: GpuAccessMode::ReadWrite,
            }],
        })
        .expect("waw dispatch");
    assert_eq!(
        p_waw.hazards,
        vec![GpuResourceHazard {
            resource: col0,
            kind: GpuHazardKind::WriteAfterWrite,
        }]
    );

    // CPU dirty column masks.
    planner.mark_cpu_dirty(col0);
    planner.mark_cpu_dirty(GpuResourceTarget::Column { buffer_id: 7, column_index: 3 });
    assert_eq!(
        planner.take_upload_mask(7),
        DirtyMask { columns: 0b1001, whole: false }
    );
    assert!(planner.take_upload_mask(7).is_clean());

    // validate_entry_access rejects binding a shader's read_write slot as Read
    // and rejects binding a shader's read-only slot as ReadWrite.
    let reduce = make_tiled_reduce_module();
    let bad_access = validate_entry_access(
        &reduce,
        "tiled_reduce",
        &[
            GpuResourceBinding { resource: col0, group: 0, binding: 0, access: GpuAccessMode::Read },
            GpuResourceBinding { resource: col1, group: 0, binding: 1, access: GpuAccessMode::Read },
        ],
    )
    .expect_err("read_write slot bound Read must fail");
    assert_eq!(bad_access.kind, GpuErrorKind::BindingAlias);
    let bad_rw_on_ro = validate_entry_access(
        &reduce,
        "tiled_reduce",
        &[
            GpuResourceBinding { resource: col0, group: 0, binding: 0, access: GpuAccessMode::ReadWrite },
            GpuResourceBinding { resource: col1, group: 0, binding: 1, access: GpuAccessMode::ReadWrite },
        ],
    )
    .expect_err("read-only slot bound ReadWrite must fail");
    assert_eq!(bad_rw_on_ro.kind, GpuErrorKind::BindingAlias);
}

#[test]
fn divergent_ifelse_expr_and_continuing_break_rejected() {
    // 1. GpuExpr::IfElse with divergent early return followed by workgroup_barrier().
    let mut m_ifelse = GpuModule::new("div_ifelse_return");
    m_ifelse.add_function(GpuFunction {
        name: "main".into(),
        params: vec![lid_param("lid")],
        ret: GpuReturn { ty: GpuType::Unit, binding: None },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([32, 1, 1]),
        body: vec![
            GpuStmt::Let {
                id: 0,
                name: "x".into(),
                ty: GpuType::u32(),
                mutable: false,
                init: GpuExpr::IfElse {
                    ty: GpuType::u32(),
                    cond: Box::new(bin(
                        GpuBinaryOp::Eq,
                        vec_x(GpuExpr::Param(0)),
                        GpuExpr::Literal(GpuLiteral::U32(0)),
                    )),
                    then_body: vec![GpuStmt::Return(None)],
                    then_value: Box::new(GpuExpr::Literal(GpuLiteral::U32(0))),
                    else_body: Vec::new(),
                    else_value: Box::new(GpuExpr::Literal(GpuLiteral::U32(1))),
                },
            },
            GpuStmt::barrier(GpuBarrier::WorkGroup),
        ],
    });
    assert_divergent(&m_ifelse, "IfElse divergent early return before barrier");

    // 2. Divergent break in Loop continuing block before barrier on next iteration.
    let mut m_cont_break = GpuModule::new("div_cont_break");
    m_cont_break.add_function(GpuFunction {
        name: "main".into(),
        params: vec![lid_param("lid")],
        ret: GpuReturn { ty: GpuType::Unit, binding: None },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([32, 1, 1]),
        body: vec![GpuStmt::Loop {
            body: vec![GpuStmt::barrier(GpuBarrier::WorkGroup)],
            continuing: vec![GpuStmt::If {
                cond: bin(
                    GpuBinaryOp::Eq,
                    vec_x(GpuExpr::Param(0)),
                    GpuExpr::Literal(GpuLiteral::U32(0)),
                ),
                then_body: vec![GpuStmt::Break],
                else_body: Vec::new(),
            }],
        }],
    });
    assert_divergent(&m_cont_break, "divergent break in loop continuing block");
}
