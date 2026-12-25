//! Emits real Slime `slime-gpu` shaders (WGSL, SPIR-V 1.3, MSL 2.1, HLSL SM 6.0,
//! and BindingManifest JSON) for the Metal 3, Chrome WebGPU, and Vulkan 1.2 harnesses
//! under `tools/gpu/`.

use std::env;
use std::fs;
use std::path::PathBuf;

use naga::back::hlsl::ShaderModel;
use slime_gpu::*;

fn lid_param() -> GpuParam {
    GpuParam {
        mutable: false,
        name: "lid".into(),
        ty: GpuType::vec3u(),
        binding: Some(GpuIoBinding::Builtin(GpuBuiltin::LocalInvocationId)),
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

fn wgid_param() -> GpuParam {
    GpuParam {
        mutable: false,
        name: "wg".into(),
        ty: GpuType::vec3u(),
        binding: Some(GpuIoBinding::Builtin(GpuBuiltin::WorkgroupId)),
    }
}

fn swizzle(expr: GpuExpr, comp: u8) -> GpuExpr {
    GpuExpr::Swizzle {
        base: Box::new(expr),
        components: vec![comp],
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

fn tiled_reduce() -> GpuModule {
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
        params: vec![lid_param(), gid_param(), wgid_param()],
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
                init: swizzle(GpuExpr::Param(0), 0),
                mutable: false,
            },
            GpuStmt::Let {
                id: 1,
                name: "gi".into(),
                ty: GpuType::u32(),
                init: swizzle(GpuExpr::Param(1), 0),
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
                                load_idx(
                                    tile,
                                    bin(GpuBinaryOp::Add, GpuExpr::Local(0), GpuExpr::Local(2)),
                                ),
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
                    swizzle(GpuExpr::Param(2), 0),
                    load_idx(tile, GpuExpr::Literal(GpuLiteral::U32(0))),
                )],
                else_body: Vec::new(),
            },
        ],
    });
    m
}

fn tiled_prefix_sum() -> GpuModule {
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
        params: vec![lid_param(), gid_param()],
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
                init: swizzle(GpuExpr::Param(0), 0),
                mutable: false,
            },
            GpuStmt::Let {
                id: 1,
                name: "gi".into(),
                ty: GpuType::u32(),
                init: swizzle(GpuExpr::Param(1), 0),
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
                                load_idx(
                                    tile_a,
                                    bin(GpuBinaryOp::Sub, GpuExpr::Local(0), GpuExpr::Local(2)),
                                ),
                            ),
                        )],
                        else_body: vec![store_idx(
                            tile_b,
                            GpuExpr::Local(0),
                            load_idx(tile_a, GpuExpr::Local(0)),
                        )],
                    },
                    GpuStmt::barrier(GpuBarrier::WorkGroup),
                    store_idx(
                        tile_a,
                        GpuExpr::Local(0),
                        load_idx(tile_b, GpuExpr::Local(0)),
                    ),
                    GpuStmt::barrier(GpuBarrier::WorkGroup),
                ],
            },
            store_idx(
                output,
                GpuExpr::Local(1),
                load_idx(tile_a, GpuExpr::Local(0)),
            ),
        ],
    });
    m
}

fn tiled_matmul() -> GpuModule {
    let mut m = GpuModule::new("tiled_matmul");
    let dims_ty = m.add_struct(GpuStructDef {
        name: "MatDims".into(),
        is_copy: true,
        fields: vec![
            GpuStructField { name: "n".into(), ty: GpuType::u32(), binding: None },
            GpuStructField { name: "pad0".into(), ty: GpuType::u32(), binding: None },
            GpuStructField { name: "pad1".into(), ty: GpuType::u32(), binding: None },
            GpuStructField { name: "pad2".into(), ty: GpuType::u32(), binding: None },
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

    m.add_function(GpuFunction {
        name: "tiled_matmul".into(),
        params: vec![lid_param(), gid_param()],
        ret: GpuReturn { ty: GpuType::Unit, binding: None },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([8, 8, 1]),
        body: vec![
            GpuStmt::Let {
                id: 0,
                name: "n".into(),
                ty: GpuType::u32(),
                init: GpuExpr::Field { base: Box::new(GpuExpr::Global(dims)), index: 0 },
                mutable: false,
            },
            GpuStmt::Let { id: 1, name: "lx".into(), ty: GpuType::u32(), init: swizzle(GpuExpr::Param(0), 0), mutable: false },
            GpuStmt::Let { id: 2, name: "ly".into(), ty: GpuType::u32(), init: swizzle(GpuExpr::Param(0), 1), mutable: false },
            GpuStmt::Let { id: 3, name: "col".into(), ty: GpuType::u32(), init: swizzle(GpuExpr::Param(1), 0), mutable: false },
            GpuStmt::Let { id: 4, name: "row".into(), ty: GpuType::u32(), init: swizzle(GpuExpr::Param(1), 1), mutable: false },
            GpuStmt::Let { id: 5, name: "acc".into(), ty: GpuType::f32(), init: GpuExpr::Literal(GpuLiteral::F32(0.0)), mutable: true },
            GpuStmt::Let {
                id: 6,
                name: "num_tiles".into(),
                ty: GpuType::u32(),
                init: bin(GpuBinaryOp::Div, GpuExpr::Local(0), GpuExpr::Literal(GpuLiteral::U32(8))),
                mutable: false,
            },
            GpuStmt::For {
                init: Some(Box::new(GpuStmt::Let {
                    id: 7, name: "t".into(), ty: GpuType::u32(),
                    init: GpuExpr::Literal(GpuLiteral::U32(0)), mutable: true,
                })),
                cond: bin(GpuBinaryOp::Lt, GpuExpr::Local(7), GpuExpr::Local(6)),
                step: Some(Box::new(GpuStmt::Assign {
                    target: GpuPlace::local(7),
                    value: bin(GpuBinaryOp::Add, GpuExpr::Local(7), GpuExpr::Literal(GpuLiteral::U32(1))),
                })),
                body: vec![
                    GpuStmt::Let {
                        id: 8, name: "slot".into(), ty: GpuType::u32(),
                        init: bin(GpuBinaryOp::Add, bin(GpuBinaryOp::Mul, GpuExpr::Local(2), GpuExpr::Literal(GpuLiteral::U32(8))), GpuExpr::Local(1)),
                        mutable: false,
                    },
                    store_idx(
                        tile_a, GpuExpr::Local(8),
                        load_idx(mat_a, bin(GpuBinaryOp::Add, bin(GpuBinaryOp::Mul, GpuExpr::Local(4), GpuExpr::Local(0)), bin(GpuBinaryOp::Add, bin(GpuBinaryOp::Mul, GpuExpr::Local(7), GpuExpr::Literal(GpuLiteral::U32(8))), GpuExpr::Local(1)))),
                    ),
                    store_idx(
                        tile_b, GpuExpr::Local(8),
                        load_idx(mat_b, bin(GpuBinaryOp::Add, bin(GpuBinaryOp::Mul, bin(GpuBinaryOp::Add, bin(GpuBinaryOp::Mul, GpuExpr::Local(7), GpuExpr::Literal(GpuLiteral::U32(8))), GpuExpr::Local(2)), GpuExpr::Local(0)), GpuExpr::Local(3))),
                    ),
                    GpuStmt::barrier(GpuBarrier::WorkGroup),
                    GpuStmt::For {
                        init: Some(Box::new(GpuStmt::Let {
                            id: 9, name: "k".into(), ty: GpuType::u32(),
                            init: GpuExpr::Literal(GpuLiteral::U32(0)), mutable: true,
                        })),
                        cond: bin(GpuBinaryOp::Lt, GpuExpr::Local(9), GpuExpr::Literal(GpuLiteral::U32(8))),
                        step: Some(Box::new(GpuStmt::Assign {
                            target: GpuPlace::local(9),
                            value: bin(GpuBinaryOp::Add, GpuExpr::Local(9), GpuExpr::Literal(GpuLiteral::U32(1))),
                        })),
                        body: vec![GpuStmt::Assign {
                            target: GpuPlace::local(5),
                            value: bin(
                                GpuBinaryOp::Add,
                                GpuExpr::Local(5),
                                bin(
                                    GpuBinaryOp::Mul,
                                    load_idx(tile_a, bin(GpuBinaryOp::Add, bin(GpuBinaryOp::Mul, GpuExpr::Local(2), GpuExpr::Literal(GpuLiteral::U32(8))), GpuExpr::Local(9))),
                                    load_idx(tile_b, bin(GpuBinaryOp::Add, bin(GpuBinaryOp::Mul, GpuExpr::Local(9), GpuExpr::Literal(GpuLiteral::U32(8))), GpuExpr::Local(1))),
                                ),
                            ),
                        }],
                    },
                    GpuStmt::barrier(GpuBarrier::WorkGroup),
                ],
            },
            store_idx(mat_c, bin(GpuBinaryOp::Add, bin(GpuBinaryOp::Mul, GpuExpr::Local(4), GpuExpr::Local(0)), GpuExpr::Local(3)), GpuExpr::Local(5)),
        ],
    });
    m
}

fn particles_draw() -> GpuModule {
    let mut m = GpuModule::new("particles_draw");
    let frame_ty = m.add_struct(GpuStructDef {
        name: "FrameUniform".into(),
        is_copy: true,
        fields: vec![
            GpuStructField { name: "phase".into(), ty: GpuType::f32(), binding: None },
            GpuStructField { name: "scale".into(), ty: GpuType::f32(), binding: None },
            GpuStructField { name: "aspect".into(), ty: GpuType::f32(), binding: None },
            GpuStructField { name: "pad".into(), ty: GpuType::f32(), binding: None },
        ],
    });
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
    let frame = m.add_global(GpuGlobalVar {
        name: "frame".into(),
        group: 0,
        binding: 0,
        space: GpuAddressSpace::Uniform,
        ty: GpuType::Struct(frame_ty),
        source_table: None,
        source_column: None,
    });
    // Zero-copy instanced quad drawing directly from SoA particle columns.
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
        column_name: "color".into(),
        elem_ty: GpuType::vec4(),
        vertex_location: Some(1),
        referenced: true,
    });

    m.add_function(GpuFunction {
        name: "particles_vs".into(),
        params: vec![
            GpuParam {
                mutable: false,
                name: "pos".into(),
                ty: GpuType::vec2(),
                binding: Some(GpuIoBinding::Location(0)),
            },
            GpuParam {
                mutable: false,
                name: "color".into(),
                ty: GpuType::vec4(),
                binding: Some(GpuIoBinding::Location(1)),
            },
            GpuParam {
                mutable: false,
                name: "vi".into(),
                ty: GpuType::u32(),
                binding: Some(GpuIoBinding::Builtin(GpuBuiltin::VertexIndex)),
            },
            GpuParam {
                mutable: false,
                name: "ii".into(),
                ty: GpuType::u32(),
                binding: Some(GpuIoBinding::Builtin(GpuBuiltin::InstanceIndex)),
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
                    args: [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)]
                        .into_iter()
                        .map(|(x, y)| GpuExpr::VectorCompose {
                            size: GpuVecSize::Bi,
                            scalar: GpuScalar::F32,
                            args: vec![
                                GpuExpr::Literal(GpuLiteral::F32(x)),
                                GpuExpr::Literal(GpuLiteral::F32(y)),
                            ],
                        })
                        .collect(),
                },
            },
            GpuStmt::Let {
                id: 1,
                name: "uv".into(),
                ty: GpuType::vec2(),
                mutable: false,
                init: GpuExpr::Index {
                    base: Box::new(GpuExpr::Local(0)),
                    index: Box::new(bin(
                        GpuBinaryOp::Rem,
                        GpuExpr::Param(2),
                        GpuExpr::Literal(GpuLiteral::U32(4)),
                    )),
                },
            },
            GpuStmt::Let {
                id: 2,
                name: "phase".into(),
                ty: GpuType::f32(),
                mutable: false,
                init: GpuExpr::Field { base: Box::new(GpuExpr::Global(frame)), index: 0 },
            },
            GpuStmt::Let {
                id: 3,
                name: "scale".into(),
                ty: GpuType::f32(),
                mutable: false,
                init: GpuExpr::Field { base: Box::new(GpuExpr::Global(frame)), index: 1 },
            },
            GpuStmt::Let {
                id: 4,
                name: "aspect".into(),
                ty: GpuType::f32(),
                mutable: false,
                init: GpuExpr::Field { base: Box::new(GpuExpr::Global(frame)), index: 2 },
            },
            GpuStmt::Let {
                id: 5,
                name: "ang".into(),
                ty: GpuType::f32(),
                mutable: false,
                init: bin(
                    GpuBinaryOp::Add,
                    GpuExpr::Local(2),
                    bin(
                        GpuBinaryOp::Mul,
                        GpuExpr::Cast { expr: Box::new(GpuExpr::Param(3)), to: GpuScalar::F32 },
                        GpuExpr::Literal(GpuLiteral::F32(0.013)),
                    ),
                ),
            },
            GpuStmt::Let {
                id: 6,
                name: "center".into(),
                ty: GpuType::vec2(),
                mutable: false,
                init: bin(
                    GpuBinaryOp::Add,
                    GpuExpr::Param(0),
                    GpuExpr::VectorCompose {
                        size: GpuVecSize::Bi,
                        scalar: GpuScalar::F32,
                        args: vec![
                            bin(
                                GpuBinaryOp::Mul,
                                GpuExpr::Math { func: GpuMathFn::Cos, args: vec![GpuExpr::Local(5)] },
                                GpuExpr::Literal(GpuLiteral::F32(0.08)),
                            ),
                            bin(
                                GpuBinaryOp::Mul,
                                GpuExpr::Math { func: GpuMathFn::Sin, args: vec![GpuExpr::Local(5)] },
                                GpuExpr::Literal(GpuLiteral::F32(0.08)),
                            ),
                        ],
                    },
                ),
            },
            GpuStmt::Let {
                id: 7,
                name: "off".into(),
                ty: GpuType::vec2(),
                mutable: false,
                init: bin(GpuBinaryOp::Mul, GpuExpr::Local(1), GpuExpr::Local(3)),
            },
            GpuStmt::Return(Some(GpuExpr::StructCompose {
                struct_id: varying_ty,
                args: vec![
                    GpuExpr::VectorCompose {
                        size: GpuVecSize::Quad,
                        scalar: GpuScalar::F32,
                        args: vec![
                            bin(
                                GpuBinaryOp::Add,
                                swizzle(GpuExpr::Local(6), 0),
                                bin(GpuBinaryOp::Div, swizzle(GpuExpr::Local(7), 0), GpuExpr::Local(4)),
                            ),
                            bin(GpuBinaryOp::Add, swizzle(GpuExpr::Local(6), 1), swizzle(GpuExpr::Local(7), 1)),
                            GpuExpr::Literal(GpuLiteral::F32(0.0)),
                            GpuExpr::Literal(GpuLiteral::F32(1.0)),
                        ],
                    },
                    GpuExpr::Local(1),
                    GpuExpr::Param(1),
                ],
            })),
        ],
    });

    m.add_function(GpuFunction {
        name: "particles_fs".into(),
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
                name: "d".into(),
                ty: GpuType::f32(),
                mutable: false,
                init: GpuExpr::Math {
                    func: GpuMathFn::LengthSq,
                    args: vec![GpuExpr::Field { base: Box::new(GpuExpr::Param(0)), index: 1 }],
                },
            },
            GpuStmt::Let {
                id: 1,
                name: "a".into(),
                ty: GpuType::f32(),
                mutable: false,
                init: GpuExpr::Math {
                    func: GpuMathFn::Clamp,
                    args: vec![
                        bin(GpuBinaryOp::Sub, GpuExpr::Literal(GpuLiteral::F32(1.0)), GpuExpr::Local(0)),
                        GpuExpr::Literal(GpuLiteral::F32(0.0)),
                        GpuExpr::Literal(GpuLiteral::F32(1.0)),
                    ],
                },
            },
            GpuStmt::Let {
                id: 2,
                name: "c".into(),
                ty: GpuType::vec4(),
                mutable: false,
                init: GpuExpr::Field { base: Box::new(GpuExpr::Param(0)), index: 2 },
            },
            GpuStmt::Return(Some(GpuExpr::VectorCompose {
                size: GpuVecSize::Quad,
                scalar: GpuScalar::F32,
                args: vec![
                    GpuExpr::Swizzle { base: Box::new(GpuExpr::Local(2)), components: vec![0, 1, 2] },
                    bin(GpuBinaryOp::Mul, swizzle(GpuExpr::Local(2), 3), GpuExpr::Local(1)),
                ],
            })),
        ],
    });
    m
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let out_dir = PathBuf::from(
        env::args()
            .nth(1)
            .unwrap_or_else(|| "target/gpu-fixtures".into()),
    );
    fs::create_dir_all(&out_dir)?;

    let options = CompileOptions {
        hlsl_shader_model: ShaderModel::V6_0,
        ..CompileOptions::default()
    };
    let limits = BackendLimits::default();

    for (name, module) in [
        ("tiled_reduce", tiled_reduce()),
        ("tiled_prefix_sum", tiled_prefix_sum()),
        ("tiled_matmul", tiled_matmul()),
        ("particles_draw", particles_draw()),
    ] {
        let bundle = compile_gpu_module(&module, &limits, &options)?;
        fs::write(out_dir.join(format!("{name}.wgsl")), &bundle.shaders.wgsl)?;
        fs::write(out_dir.join(format!("{name}.spv")), bundle.shaders.spirv_bytes())?;
        fs::write(out_dir.join(format!("{name}.msl")), &bundle.shaders.msl)?;
        fs::write(out_dir.join(format!("{name}.hlsl")), &bundle.shaders.hlsl)?;
        fs::write(
            out_dir.join(format!("{name}.manifest.json")),
            bundle.manifest.to_json(),
        )?;
        println!(
            "emitted {name}: wgsl={}B spv={}B msl={}B hlsl={}B wg_mem={}B",
            bundle.shaders.wgsl.len(),
            bundle.shaders.spirv_words.len() * 4,
            bundle.shaders.msl.len(),
            bundle.shaders.hlsl.len(),
            bundle.manifest.workgroup_storage_bytes,
        );
    }
    Ok(())
}
