//! Emits the G06 shader suite from real `slime-gpu` IR across WGSL, SPIR-V,
//! MSL, HLSL, direct PTX, WebGL2 GLSL ES 3.00, manifest JSON, and SHA-256
//! reflection records (`reflection.json`).
//!
//! Includes all 5 raised-bar attack algorithms (sort, prefix sum, atomic hash map,
//! matrix multiply, ray casting), modern GPU feature checks (subgroups, storage
//! atomics, half floats, storage textures, matrix units, indirect dispatch), and a
//! vertex+fragment WebGL2 graphics export.

use std::env;
use std::fs;
use std::path::PathBuf;

use naga::back::hlsl::ShaderModel;
use slime_gpu::*;

fn lid_p() -> GpuParam {
    GpuParam {
        mutable: false,
        name: "lid".into(),
        ty: GpuType::vec3u(),
        binding: Some(GpuIoBinding::Builtin(GpuBuiltin::LocalInvocationId)),
    }
}

fn gid_p() -> GpuParam {
    GpuParam {
        mutable: false,
        name: "gid".into(),
        ty: GpuType::vec3u(),
        binding: Some(GpuIoBinding::Builtin(GpuBuiltin::GlobalInvocationId)),
    }
}

fn wgid_p() -> GpuParam {
    GpuParam {
        mutable: false,
        name: "wg".into(),
        ty: GpuType::vec3u(),
        binding: Some(GpuIoBinding::Builtin(GpuBuiltin::WorkgroupId)),
    }
}

fn sgid_p() -> GpuParam {
    GpuParam {
        mutable: false,
        name: "sg_lane".into(),
        ty: GpuType::u32(),
        binding: Some(GpuIoBinding::Builtin(GpuBuiltin::SubgroupInvocationId)),
    }
}

fn sgsize_p() -> GpuParam {
    GpuParam {
        mutable: false,
        name: "sg_size".into(),
        ty: GpuType::u32(),
        binding: Some(GpuIoBinding::Builtin(GpuBuiltin::SubgroupSize)),
    }
}

fn swizzle_x(e: GpuExpr) -> GpuExpr {
    GpuExpr::Swizzle {
        base: Box::new(e),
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

fn ld(g: GpuGlobalId, idx: GpuExpr) -> GpuExpr {
    GpuExpr::Index {
        base: Box::new(GpuExpr::Global(g)),
        index: Box::new(idx),
    }
}

fn st(g: GpuGlobalId, idx: GpuExpr, v: GpuExpr) -> GpuStmt {
    GpuStmt::Assign {
        target: GpuPlace::global(g).index(idx),
        value: v,
    }
}

fn u32_lit(v: u32) -> GpuExpr {
    GpuExpr::Literal(GpuLiteral::U32(v))
}

fn f32_lit(v: f32) -> GpuExpr {
    GpuExpr::Literal(GpuLiteral::F32(v))
}

fn let_s(id: u32, name: &str, ty: GpuType, init: GpuExpr, mutable: bool) -> GpuStmt {
    GpuStmt::Let {
        id,
        name: name.into(),
        ty,
        init,
        mutable,
    }
}

/// 1. Workgroup-tree inclusive prefix sum (portable fallback, 64 lanes/group).
fn prefix_sum_portable() -> GpuModule {
    let mut m = GpuModule::new("prefix_sum_portable");
    let inp = m.add_global(GpuGlobalVar {
        name: "input".into(),
        group: 0,
        binding: 0,
        space: GpuAddressSpace::StorageRead,
        ty: GpuType::runtime_array(GpuType::u32()),
        source_table: None,
        source_column: None,
    });
    let out = m.add_global(GpuGlobalVar {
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
        name: "prefix_sum_portable".into(),
        params: vec![lid_p(), gid_p()],
        ret: GpuReturn { ty: GpuType::Unit, binding: None },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([64, 1, 1]),
        body: vec![
            let_s(0, "li", GpuType::u32(), swizzle_x(GpuExpr::Param(0)), false),
            let_s(1, "gi", GpuType::u32(), swizzle_x(GpuExpr::Param(1)), false),
            st(tile_a, GpuExpr::Local(0), ld(inp, GpuExpr::Local(1))),
            GpuStmt::barrier(GpuBarrier::WorkGroup),
            GpuStmt::For {
                init: Some(Box::new(let_s(2, "off", GpuType::u32(), u32_lit(1), true))),
                cond: bin(GpuBinaryOp::Lt, GpuExpr::Local(2), u32_lit(64)),
                step: Some(Box::new(GpuStmt::Assign {
                    target: GpuPlace::local(2),
                    value: bin(GpuBinaryOp::Shl, GpuExpr::Local(2), u32_lit(1)),
                })),
                body: vec![
                    GpuStmt::If {
                        cond: bin(GpuBinaryOp::Ge, GpuExpr::Local(0), GpuExpr::Local(2)),
                        then_body: vec![st(
                            tile_b,
                            GpuExpr::Local(0),
                            bin(
                                GpuBinaryOp::Add,
                                ld(tile_a, GpuExpr::Local(0)),
                                ld(tile_a, bin(GpuBinaryOp::Sub, GpuExpr::Local(0), GpuExpr::Local(2))),
                            ),
                        )],
                        else_body: vec![st(tile_b, GpuExpr::Local(0), ld(tile_a, GpuExpr::Local(0)))],
                    },
                    GpuStmt::barrier(GpuBarrier::WorkGroup),
                    st(tile_a, GpuExpr::Local(0), ld(tile_b, GpuExpr::Local(0))),
                    GpuStmt::barrier(GpuBarrier::WorkGroup),
                ],
            },
            st(out, GpuExpr::Local(1), ld(tile_a, GpuExpr::Local(0))),
        ],
    });
    m
}

/// 2. Subgroup-accelerated inclusive scan + ballot + shuffle check.
fn subgroup_ops() -> GpuModule {
    let mut m = GpuModule::new("subgroup_ops");
    let inp = m.add_global(GpuGlobalVar {
        name: "input".into(),
        group: 0,
        binding: 0,
        space: GpuAddressSpace::StorageRead,
        ty: GpuType::runtime_array(GpuType::u32()),
        source_table: None,
        source_column: None,
    });
    let scan_out = m.add_global(GpuGlobalVar {
        name: "scan_out".into(),
        group: 0,
        binding: 1,
        space: GpuAddressSpace::StorageReadWrite,
        ty: GpuType::runtime_array(GpuType::u32()),
        source_table: None,
        source_column: None,
    });
    let ballot_out = m.add_global(GpuGlobalVar {
        name: "ballot_out".into(),
        group: 0,
        binding: 2,
        space: GpuAddressSpace::StorageReadWrite,
        ty: GpuType::runtime_array(GpuType::u32()),
        source_table: None,
        source_column: None,
    });
    let shuffle_out = m.add_global(GpuGlobalVar {
        name: "shuffle_out".into(),
        group: 0,
        binding: 3,
        space: GpuAddressSpace::StorageReadWrite,
        ty: GpuType::runtime_array(GpuType::u32()),
        source_table: None,
        source_column: None,
    });
    m.add_function(GpuFunction {
        name: "subgroup_ops".into(),
        params: vec![gid_p(), sgid_p(), sgsize_p()],
        ret: GpuReturn { ty: GpuType::Unit, binding: None },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([32, 1, 1]),
        body: vec![
            let_s(0, "gi", GpuType::u32(), swizzle_x(GpuExpr::Param(0)), false),
            let_s(1, "val", GpuType::u32(), ld(inp, GpuExpr::Local(0)), false),
            let_s(2, "scan_v", GpuType::u32(), u32_lit(0), true),
            GpuStmt::SubgroupCollective {
                op: GpuSubgroupOp::Add,
                collective: GpuCollectiveOp::InclusiveScan,
                value: GpuExpr::Local(1),
                result_local: 2,
            },
            st(scan_out, GpuExpr::Local(0), GpuExpr::Local(2)),
            let_s(
                3,
                "bal",
                GpuType::vec4u(),
                GpuExpr::VectorCompose {
                    size: GpuVecSize::Quad,
                    scalar: GpuScalar::U32,
                    args: vec![u32_lit(0)],
                },
                true,
            ),
            GpuStmt::SubgroupBallot {
                predicate: Some(bin(GpuBinaryOp::Gt, GpuExpr::Local(1), u32_lit(2))),
                result_local: 3,
            },
            st(ballot_out, GpuExpr::Local(0), swizzle_x(GpuExpr::Local(3))),
            let_s(4, "shfl_v", GpuType::u32(), u32_lit(0), true),
            GpuStmt::SubgroupShuffle {
                mode: GpuShuffleMode::ShuffleXor,
                value: GpuExpr::Local(1),
                lane_or_mask: Some(u32_lit(1)),
                result_local: 4,
            },
            st(shuffle_out, GpuExpr::Local(0), GpuExpr::Local(4)),
        ],
    });
    m
}

/// 3. Storage atomics suite exercising Add, Min, Max, Or, And, Xor, Exchange, CAS.
fn atomic_ops() -> GpuModule {
    let mut m = GpuModule::new("atomic_ops");
    let inp = m.add_global(GpuGlobalVar {
        name: "input".into(),
        group: 0,
        binding: 0,
        space: GpuAddressSpace::StorageRead,
        ty: GpuType::runtime_array(GpuType::u32()),
        source_table: None,
        source_column: None,
    });
    let acc = m.add_global(GpuGlobalVar {
        name: "acc".into(),
        group: 0,
        binding: 1,
        space: GpuAddressSpace::StorageReadWrite,
        ty: GpuType::runtime_array(GpuType::atomic_u32()),
        source_table: None,
        source_column: None,
    });
    let body = vec![
        let_s(0, "gi", GpuType::u32(), swizzle_x(GpuExpr::Param(0)), false),
        let_s(1, "v", GpuType::u32(), ld(inp, GpuExpr::Local(0)), false),
        let_s(2, "prev", GpuType::u32(), u32_lit(0), true),
        GpuStmt::Atomic {
            target: GpuPlace::global(acc).index(u32_lit(0)),
            op: GpuAtomicOp::Add,
            value: GpuExpr::Local(1),
            compare: None,
            result_local: Some(2),
        },
        GpuStmt::Atomic {
            target: GpuPlace::global(acc).index(u32_lit(1)),
            op: GpuAtomicOp::Min,
            value: GpuExpr::Local(1),
            compare: None,
            result_local: None,
        },
        GpuStmt::Atomic {
            target: GpuPlace::global(acc).index(u32_lit(2)),
            op: GpuAtomicOp::Max,
            value: GpuExpr::Local(1),
            compare: None,
            result_local: None,
        },
        GpuStmt::Atomic {
            target: GpuPlace::global(acc).index(u32_lit(3)),
            op: GpuAtomicOp::Xor,
            value: GpuExpr::Local(1),
            compare: None,
            result_local: None,
        },
        GpuStmt::Atomic {
            target: GpuPlace::global(acc).index(u32_lit(4)),
            op: GpuAtomicOp::Or,
            value: GpuExpr::Local(1),
            compare: None,
            result_local: None,
        },
        GpuStmt::Atomic {
            target: GpuPlace::global(acc).index(u32_lit(5)),
            op: GpuAtomicOp::CompareExchange,
            value: u32_lit(99),
            compare: Some(u32_lit(0)),
            result_local: None,
        },
    ];
    m.add_function(GpuFunction {
        name: "atomic_ops".into(),
        params: vec![gid_p()],
        ret: GpuReturn { ty: GpuType::Unit, binding: None },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([64, 1, 1]),
        body,
    });
    m
}

/// 4. Concurrent atomic open-addressing GPU hash map (insert via CAS + linear probe).
fn hash_map_insert() -> GpuModule {
    let mut m = GpuModule::new("hash_map_insert");
    let keys_in = m.add_global(GpuGlobalVar {
        name: "keys_in".into(),
        group: 0,
        binding: 0,
        space: GpuAddressSpace::StorageRead,
        ty: GpuType::runtime_array(GpuType::u32()),
        source_table: None,
        source_column: None,
    });
    let table = m.add_global(GpuGlobalVar {
        name: "table_keys".into(),
        group: 0,
        binding: 1,
        space: GpuAddressSpace::StorageReadWrite,
        ty: GpuType::runtime_array(GpuType::atomic_u32()),
        source_table: None,
        source_column: None,
    });
    let counts = m.add_global(GpuGlobalVar {
        name: "counts".into(),
        group: 0,
        binding: 2,
        space: GpuAddressSpace::StorageReadWrite,
        ty: GpuType::runtime_array(GpuType::atomic_u32()),
        source_table: None,
        source_column: None,
    });
    let params_ty = m.add_struct(GpuStructDef {
        name: "MapCfg".into(),
        is_copy: true,
        fields: vec![
            GpuStructField { name: "mask".into(), ty: GpuType::u32(), binding: None },
            GpuStructField { name: "count".into(), ty: GpuType::u32(), binding: None },
            GpuStructField { name: "pad0".into(), ty: GpuType::u32(), binding: None },
            GpuStructField { name: "pad1".into(), ty: GpuType::u32(), binding: None },
        ],
    });
    let cfg = m.add_global(GpuGlobalVar {
        name: "cfg".into(),
        group: 0,
        binding: 3,
        space: GpuAddressSpace::Uniform,
        ty: GpuType::Struct(params_ty),
        source_table: None,
        source_column: None,
    });
    m.add_function(GpuFunction {
        name: "hash_map_insert".into(),
        params: vec![gid_p()],
        ret: GpuReturn { ty: GpuType::Unit, binding: None },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([64, 1, 1]),
        body: vec![
            let_s(0, "gi", GpuType::u32(), swizzle_x(GpuExpr::Param(0)), false),
            GpuStmt::If {
                cond: bin(
                    GpuBinaryOp::Lt,
                    GpuExpr::Local(0),
                    GpuExpr::Field { base: Box::new(GpuExpr::Global(cfg)), index: 1 },
                ),
                then_body: vec![
                    let_s(1, "key", GpuType::u32(), ld(keys_in, GpuExpr::Local(0)), false),
                    let_s(
                        2,
                        "mask",
                        GpuType::u32(),
                        GpuExpr::Field { base: Box::new(GpuExpr::Global(cfg)), index: 0 },
                        false,
                    ),
                    let_s(
                        3,
                        "slot",
                        GpuType::u32(),
                        bin(
                            GpuBinaryOp::BitAnd,
                            bin(GpuBinaryOp::Mul, GpuExpr::Local(1), u32_lit(0x9e37_79b1)),
                            GpuExpr::Local(2),
                        ),
                        true,
                    ),
                    let_s(4, "prev", GpuType::u32(), u32_lit(0), true),
                    GpuStmt::For {
                        init: Some(Box::new(let_s(5, "probe", GpuType::u32(), u32_lit(0), true))),
                        cond: bin(GpuBinaryOp::Lt, GpuExpr::Local(5), u32_lit(64)),
                        step: Some(Box::new(GpuStmt::Assign {
                            target: GpuPlace::local(5),
                            value: bin(GpuBinaryOp::Add, GpuExpr::Local(5), u32_lit(1)),
                        })),
                        body: vec![
                            GpuStmt::Atomic {
                                target: GpuPlace::global(table).index(GpuExpr::Local(3)),
                                op: GpuAtomicOp::CompareExchange,
                                value: GpuExpr::Local(1),
                                compare: Some(u32_lit(0xffff_ffff)),
                                result_local: Some(4),
                            },
                            GpuStmt::If {
                                cond: bin(
                                    GpuBinaryOp::Or,
                                    bin(GpuBinaryOp::Eq, GpuExpr::Local(4), u32_lit(0xffff_ffff)),
                                    bin(GpuBinaryOp::Eq, GpuExpr::Local(4), GpuExpr::Local(1)),
                                ),
                                then_body: vec![
                                    GpuStmt::Atomic {
                                        target: GpuPlace::global(counts).index(GpuExpr::Local(3)),
                                        op: GpuAtomicOp::Add,
                                        value: u32_lit(1),
                                        compare: None,
                                        result_local: None,
                                    },
                                    GpuStmt::Break,
                                ],
                                else_body: vec![GpuStmt::Assign {
                                    target: GpuPlace::local(3),
                                    value: bin(
                                        GpuBinaryOp::BitAnd,
                                        bin(GpuBinaryOp::Add, GpuExpr::Local(3), u32_lit(1)),
                                        GpuExpr::Local(2),
                                    ),
                                }],
                            },
                        ],
                    },
                ],
                else_body: Vec::new(),
            },
        ],
    });
    m
}

/// 5. Provably race-free bitonic compare-exchange sort step.
fn bitonic_sort_step() -> GpuModule {
    let mut m = GpuModule::new("bitonic_sort_step");
    let data = m.add_global(GpuGlobalVar {
        name: "data".into(),
        group: 0,
        binding: 0,
        space: GpuAddressSpace::StorageReadWrite,
        ty: GpuType::runtime_array(GpuType::u32()),
        source_table: None,
        source_column: None,
    });
    let cfg_ty = m.add_struct(GpuStructDef {
        name: "SortCfg".into(),
        is_copy: true,
        fields: vec![
            GpuStructField { name: "j".into(), ty: GpuType::u32(), binding: None },
            GpuStructField { name: "k".into(), ty: GpuType::u32(), binding: None },
            GpuStructField { name: "pad0".into(), ty: GpuType::u32(), binding: None },
            GpuStructField { name: "pad1".into(), ty: GpuType::u32(), binding: None },
        ],
    });
    let cfg = m.add_global(GpuGlobalVar {
        name: "cfg".into(),
        group: 0,
        binding: 1,
        space: GpuAddressSpace::Uniform,
        ty: GpuType::Struct(cfg_ty),
        source_table: None,
        source_column: None,
    });
    m.add_function(GpuFunction {
        name: "bitonic_sort_step".into(),
        params: vec![gid_p()],
        ret: GpuReturn { ty: GpuType::Unit, binding: None },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([64, 1, 1]),
        body: vec![
            let_s(0, "i", GpuType::u32(), swizzle_x(GpuExpr::Param(0)), false),
            let_s(
                1,
                "j",
                GpuType::u32(),
                GpuExpr::Field { base: Box::new(GpuExpr::Global(cfg)), index: 0 },
                false,
            ),
            let_s(
                2,
                "k",
                GpuType::u32(),
                GpuExpr::Field { base: Box::new(GpuExpr::Global(cfg)), index: 1 },
                false,
            ),
            let_s(3, "ixj", GpuType::u32(), bin(GpuBinaryOp::BitXor, GpuExpr::Local(0), GpuExpr::Local(1)), false),
            GpuStmt::If {
                cond: bin(GpuBinaryOp::Gt, GpuExpr::Local(3), GpuExpr::Local(0)),
                then_body: vec![
                    let_s(4, "a", GpuType::u32(), ld(data, GpuExpr::Local(0)), false),
                    let_s(5, "b", GpuType::u32(), ld(data, GpuExpr::Local(3)), false),
                    let_s(
                        6,
                        "asc",
                        GpuType::bool(),
                        bin(
                            GpuBinaryOp::Eq,
                            bin(GpuBinaryOp::BitAnd, GpuExpr::Local(0), GpuExpr::Local(2)),
                            u32_lit(0),
                        ),
                        false,
                    ),
                    GpuStmt::If {
                        cond: bin(
                            GpuBinaryOp::Or,
                            bin(GpuBinaryOp::And, GpuExpr::Local(6), bin(GpuBinaryOp::Gt, GpuExpr::Local(4), GpuExpr::Local(5))),
                            bin(GpuBinaryOp::And, GpuExpr::Unary { op: GpuUnaryOp::Not, expr: Box::new(GpuExpr::Local(6)) }, bin(GpuBinaryOp::Lt, GpuExpr::Local(4), GpuExpr::Local(5))),
                        ),
                        then_body: vec![
                            st(data, GpuExpr::Local(0), GpuExpr::Local(5)),
                            st(data, GpuExpr::Local(3), GpuExpr::Local(4)),
                        ],
                        else_body: Vec::new(),
                    },
                ],
                else_body: Vec::new(),
            },
        ],
    });
    m
}

/// 6. 3D ray-sphere casting kernel writing packed RGBA8 pixels.
fn ray_cast() -> GpuModule {
    let mut m = GpuModule::new("ray_cast");
    let out = m.add_global(GpuGlobalVar {
        name: "pixels".into(),
        group: 0,
        binding: 0,
        space: GpuAddressSpace::StorageReadWrite,
        ty: GpuType::runtime_array(GpuType::u32()),
        source_table: None,
        source_column: None,
    });
    let cfg_ty = m.add_struct(GpuStructDef {
        name: "RayCfg".into(),
        is_copy: true,
        fields: vec![
            GpuStructField { name: "width".into(), ty: GpuType::u32(), binding: None },
            GpuStructField { name: "height".into(), ty: GpuType::u32(), binding: None },
            GpuStructField { name: "pad0".into(), ty: GpuType::f32(), binding: None },
            GpuStructField { name: "pad1".into(), ty: GpuType::f32(), binding: None },
        ],
    });
    let cfg = m.add_global(GpuGlobalVar {
        name: "cfg".into(),
        group: 0,
        binding: 1,
        space: GpuAddressSpace::Uniform,
        ty: GpuType::Struct(cfg_ty),
        source_table: None,
        source_column: None,
    });
    m.add_function(GpuFunction {
        name: "ray_cast".into(),
        params: vec![gid_p()],
        ret: GpuReturn { ty: GpuType::Unit, binding: None },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([64, 1, 1]),
        body: vec![
            let_s(0, "gi", GpuType::u32(), swizzle_x(GpuExpr::Param(0)), false),
            let_s(1, "w", GpuType::u32(), GpuExpr::Field { base: Box::new(GpuExpr::Global(cfg)), index: 0 }, false),
            let_s(2, "h", GpuType::u32(), GpuExpr::Field { base: Box::new(GpuExpr::Global(cfg)), index: 1 }, false),
            GpuStmt::If {
                cond: bin(GpuBinaryOp::Lt, GpuExpr::Local(0), bin(GpuBinaryOp::Mul, GpuExpr::Local(1), GpuExpr::Local(2))),
                then_body: vec![
                    let_s(3, "px", GpuType::u32(), bin(GpuBinaryOp::Rem, GpuExpr::Local(0), GpuExpr::Local(1)), false),
                    let_s(4, "py", GpuType::u32(), bin(GpuBinaryOp::Div, GpuExpr::Local(0), GpuExpr::Local(1)), false),
                    let_s(
                        5,
                        "u",
                        GpuType::f32(),
                        bin(
                            GpuBinaryOp::Sub,
                            bin(
                                GpuBinaryOp::Mul,
                                bin(
                                    GpuBinaryOp::Div,
                                    bin(GpuBinaryOp::Add, GpuExpr::Cast { expr: Box::new(GpuExpr::Local(3)), to: GpuScalar::F32 }, f32_lit(0.5)),
                                    GpuExpr::Cast { expr: Box::new(GpuExpr::Local(1)), to: GpuScalar::F32 },
                                ),
                                f32_lit(2.0),
                            ),
                            f32_lit(1.0),
                        ),
                        false,
                    ),
                    let_s(
                        6,
                        "v",
                        GpuType::f32(),
                        bin(
                            GpuBinaryOp::Sub,
                            f32_lit(1.0),
                            bin(
                                GpuBinaryOp::Mul,
                                bin(
                                    GpuBinaryOp::Div,
                                    bin(GpuBinaryOp::Add, GpuExpr::Cast { expr: Box::new(GpuExpr::Local(4)), to: GpuScalar::F32 }, f32_lit(0.5)),
                                    GpuExpr::Cast { expr: Box::new(GpuExpr::Local(2)), to: GpuScalar::F32 },
                                ),
                                f32_lit(2.0),
                            ),
                        ),
                        false,
                    ),
                    // Ray from origin (0,0,2) through (u, v, -1), sphere at (0,0,0) radius 0.85.
                    let_s(7, "a", GpuType::f32(), bin(GpuBinaryOp::Add, bin(GpuBinaryOp::Add, bin(GpuBinaryOp::Mul, GpuExpr::Local(5), GpuExpr::Local(5)), bin(GpuBinaryOp::Mul, GpuExpr::Local(6), GpuExpr::Local(6))), f32_lit(1.0)), false),
                    let_s(8, "disc", GpuType::f32(), bin(GpuBinaryOp::Sub, f32_lit(4.0), bin(GpuBinaryOp::Mul, GpuExpr::Local(7), f32_lit(3.2775))), false),
                    let_s(9, "col", GpuType::u32(), u32_lit(0xff10_1820), true),
                    GpuStmt::If {
                        cond: bin(GpuBinaryOp::Ge, GpuExpr::Local(8), f32_lit(0.0)),
                        then_body: vec![
                            let_s(
                                10,
                                "t",
                                GpuType::f32(),
                                bin(
                                    GpuBinaryOp::Div,
                                    bin(GpuBinaryOp::Sub, f32_lit(2.0), GpuExpr::Math { func: GpuMathFn::Sqrt, args: vec![GpuExpr::Local(8)] }),
                                    GpuExpr::Local(7),
                                ),
                                false,
                            ),
                            let_s(11, "shade", GpuType::f32(), GpuExpr::Math { func: GpuMathFn::Clamp, args: vec![bin(GpuBinaryOp::Div, bin(GpuBinaryOp::Sub, f32_lit(2.0), GpuExpr::Local(10)), f32_lit(1.2)), f32_lit(0.1), f32_lit(1.0)] }, false),
                            let_s(12, "r", GpuType::u32(), GpuExpr::Cast { expr: Box::new(bin(GpuBinaryOp::Mul, GpuExpr::Local(11), f32_lit(220.0))), to: GpuScalar::U32 }, false),
                            let_s(13, "g", GpuType::u32(), GpuExpr::Cast { expr: Box::new(bin(GpuBinaryOp::Mul, GpuExpr::Local(11), f32_lit(160.0))), to: GpuScalar::U32 }, false),
                            let_s(14, "b", GpuType::u32(), GpuExpr::Cast { expr: Box::new(bin(GpuBinaryOp::Mul, GpuExpr::Local(11), f32_lit(255.0))), to: GpuScalar::U32 }, false),
                            GpuStmt::Assign {
                                target: GpuPlace::local(9),
                                value: bin(
                                    GpuBinaryOp::BitOr,
                                    u32_lit(0xff00_0000),
                                    bin(
                                        GpuBinaryOp::BitOr,
                                        GpuExpr::Local(12),
                                        bin(
                                            GpuBinaryOp::BitOr,
                                            bin(GpuBinaryOp::Shl, GpuExpr::Local(13), u32_lit(8)),
                                            bin(GpuBinaryOp::Shl, GpuExpr::Local(14), u32_lit(16)),
                                        ),
                                    ),
                                ),
                            },
                        ],
                        else_body: Vec::new(),
                    },
                    st(out, GpuExpr::Local(0), GpuExpr::Local(9)),
                ],
                else_body: Vec::new(),
            },
        ],
    });
    m
}

/// 7. Storage texture writer kernel (`texture_storage_2d<r32uint, write>`).
fn storage_tex_fill() -> GpuModule {
    let mut m = GpuModule::new("storage_tex_fill");
    let tex = m.add_global(GpuGlobalVar {
        name: "out_tex".into(),
        group: 0,
        binding: 0,
        space: GpuAddressSpace::Handle,
        ty: GpuType::Texture(GpuTextureKind::Storage2d {
            format: GpuStorageFormat::R32Uint,
            read: false,
            write: true,
        }),
        source_table: None,
        source_column: None,
    });
    m.add_function(GpuFunction {
        name: "storage_tex_fill".into(),
        params: vec![gid_p()],
        ret: GpuReturn { ty: GpuType::Unit, binding: None },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([8, 8, 1]),
        body: vec![
            let_s(0, "x", GpuType::u32(), swizzle_x(GpuExpr::Param(0)), false),
            let_s(
                1,
                "y",
                GpuType::u32(),
                GpuExpr::Swizzle { base: Box::new(GpuExpr::Param(0)), components: vec![1] },
                false,
            ),
            let_s(
                2,
                "val",
                GpuType::u32(),
                bin(GpuBinaryOp::Add, bin(GpuBinaryOp::Mul, GpuExpr::Local(1), u32_lit(100)), GpuExpr::Local(0)),
                false,
            ),
            GpuStmt::TextureStore {
                texture: GpuExpr::Global(tex),
                coord: GpuExpr::VectorCompose {
                    size: GpuVecSize::Bi,
                    scalar: GpuScalar::U32,
                    args: vec![GpuExpr::Local(0), GpuExpr::Local(1)],
                },
                value: GpuExpr::VectorCompose {
                    size: GpuVecSize::Quad,
                    scalar: GpuScalar::U32,
                    args: vec![GpuExpr::Local(2), u32_lit(0), u32_lit(0), u32_lit(1)],
                },
            },
        ],
    });
    m
}

/// 8. Indirect dispatch arguments writer + consumer fill kernel.
fn indirect_args_writer() -> GpuModule {
    let mut m = GpuModule::new("indirect_args_writer");
    let args = m.add_global(GpuGlobalVar {
        name: "args".into(),
        group: 0,
        binding: 0,
        space: GpuAddressSpace::StorageReadWrite,
        ty: GpuType::runtime_array(GpuType::u32()),
        source_table: None,
        source_column: None,
    });
    let cfg_ty = m.add_struct(GpuStructDef {
        name: "IndCfg".into(),
        is_copy: true,
        fields: vec![
            GpuStructField { name: "groups".into(), ty: GpuType::u32(), binding: None },
            GpuStructField { name: "pad0".into(), ty: GpuType::u32(), binding: None },
            GpuStructField { name: "pad1".into(), ty: GpuType::u32(), binding: None },
            GpuStructField { name: "pad2".into(), ty: GpuType::u32(), binding: None },
        ],
    });
    let cfg = m.add_global(GpuGlobalVar {
        name: "cfg".into(),
        group: 0,
        binding: 1,
        space: GpuAddressSpace::Uniform,
        ty: GpuType::Struct(cfg_ty),
        source_table: None,
        source_column: None,
    });
    m.add_function(GpuFunction {
        name: "indirect_args_writer".into(),
        params: vec![lid_p(), wgid_p()],
        ret: GpuReturn { ty: GpuType::Unit, binding: None },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([1, 1, 1]),
        body: vec![GpuStmt::If {
            cond: bin(
                GpuBinaryOp::And,
                bin(
                    GpuBinaryOp::And,
                    bin(GpuBinaryOp::Eq, swizzle_x(GpuExpr::Param(0)), u32_lit(0)),
                    bin(GpuBinaryOp::Eq, swizzle_x(GpuExpr::Param(1)), u32_lit(0)),
                ),
                bin(
                    GpuBinaryOp::And,
                    bin(
                        GpuBinaryOp::Eq,
                        GpuExpr::Swizzle { base: Box::new(GpuExpr::Param(1)), components: vec![1] },
                        u32_lit(0),
                    ),
                    bin(
                        GpuBinaryOp::Eq,
                        GpuExpr::Swizzle { base: Box::new(GpuExpr::Param(1)), components: vec![2] },
                        u32_lit(0),
                    ),
                ),
            ),
            then_body: vec![
                st(args, u32_lit(0), GpuExpr::Field { base: Box::new(GpuExpr::Global(cfg)), index: 0 }),
                st(args, u32_lit(1), u32_lit(1)),
                st(args, u32_lit(2), u32_lit(1)),
            ],
            else_body: Vec::new(),
        }],
    });
    m
}

/// 9. Portable WebGL2-compatible vertex+fragment quad shader.
fn graphics_quad() -> GpuModule {
    let mut m = GpuModule::new("graphics_quad");
    let vout = m.add_struct(GpuStructDef {
        name: "QuadVarying".into(),
        is_copy: true,
        fields: vec![
            GpuStructField {
                name: "clip_pos".into(),
                ty: GpuType::vec4(),
                binding: Some(GpuIoBinding::Builtin(GpuBuiltin::Position)),
            },
            GpuStructField {
                name: "color".into(),
                ty: GpuType::vec4(),
                binding: Some(GpuIoBinding::Location(0)),
            },
        ],
    });
    m.add_function(GpuFunction {
        name: "quad_vs".into(),
        params: vec![GpuParam {
            mutable: false,
            name: "vi".into(),
            ty: GpuType::u32(),
            binding: Some(GpuIoBinding::Builtin(GpuBuiltin::VertexIndex)),
        }],
        ret: GpuReturn { ty: GpuType::Struct(vout), binding: None },
        stage: Some(GpuStage::Vertex),
        workgroup_size: None,
        body: vec![
            let_s(
                0,
                "positions",
                GpuType::array(GpuType::vec2(), 4),
                GpuExpr::ArrayCompose {
                    elem: GpuType::vec2(),
                    args: [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)]
                        .into_iter()
                        .map(|(x, y)| GpuExpr::VectorCompose {
                            size: GpuVecSize::Bi,
                            scalar: GpuScalar::F32,
                            args: vec![f32_lit(x), f32_lit(y)],
                        })
                        .collect(),
                },
                false,
            ),
            let_s(
                1,
                "p",
                GpuType::vec2(),
                GpuExpr::Index {
                    base: Box::new(GpuExpr::Local(0)),
                    index: Box::new(bin(GpuBinaryOp::Rem, GpuExpr::Param(0), u32_lit(4))),
                },
                false,
            ),
            GpuStmt::Return(Some(GpuExpr::StructCompose {
                struct_id: vout,
                args: vec![
                    GpuExpr::VectorCompose {
                        size: GpuVecSize::Quad,
                        scalar: GpuScalar::F32,
                        args: vec![
                            swizzle_x(GpuExpr::Local(1)),
                            GpuExpr::Swizzle { base: Box::new(GpuExpr::Local(1)), components: vec![1] },
                            f32_lit(0.0),
                            f32_lit(1.0),
                        ],
                    },
                    GpuExpr::VectorCompose {
                        size: GpuVecSize::Quad,
                        scalar: GpuScalar::F32,
                        args: vec![f32_lit(0.25), f32_lit(0.75), f32_lit(1.0), f32_lit(1.0)],
                    },
                ],
            })),
        ],
    });
    m.add_function(GpuFunction {
        name: "quad_fs".into(),
        params: vec![GpuParam {
            mutable: false,
            name: "inp".into(),
            ty: GpuType::Struct(vout),
            binding: None,
        }],
        ret: GpuReturn { ty: GpuType::vec4(), binding: Some(GpuIoBinding::Location(0)) },
        stage: Some(GpuStage::Fragment),
        workgroup_size: None,
        body: vec![GpuStmt::Return(Some(GpuExpr::Field {
            base: Box::new(GpuExpr::Param(0)),
            index: 1,
        }))],
    });
    m
}

/// 10. Half-precision (`f16`) compute kernel (portable f32 fallback in Naga, `.f16` in PTX).
fn f16_ops() -> GpuModule {
    let mut m = GpuModule::new("f16_ops");
    let inp = m.add_global(GpuGlobalVar {
        name: "input".into(),
        group: 0,
        binding: 0,
        space: GpuAddressSpace::StorageRead,
        ty: GpuType::runtime_array(GpuType::f16()),
        source_table: None,
        source_column: None,
    });
    let out = m.add_global(GpuGlobalVar {
        name: "output".into(),
        group: 0,
        binding: 1,
        space: GpuAddressSpace::StorageReadWrite,
        ty: GpuType::runtime_array(GpuType::f16()),
        source_table: None,
        source_column: None,
    });
    m.add_function(GpuFunction {
        name: "f16_ops".into(),
        params: vec![gid_p()],
        ret: GpuReturn { ty: GpuType::Unit, binding: None },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([64, 1, 1]),
        body: vec![
            let_s(0, "gi", GpuType::u32(), swizzle_x(GpuExpr::Param(0)), false),
            let_s(1, "x", GpuType::f16(), ld(inp, GpuExpr::Local(0)), false),
            // 1.5h = 0x3e00, 0.5h = 0x3800
            let_s(
                2,
                "y",
                GpuType::f16(),
                bin(
                    GpuBinaryOp::Add,
                    bin(GpuBinaryOp::Mul, GpuExpr::Local(1), GpuExpr::Literal(GpuLiteral::F16(0x3e00))),
                    GpuExpr::Literal(GpuLiteral::F16(0x3800)),
                ),
                false,
            ),
            st(out, GpuExpr::Local(0), GpuExpr::Local(2)),
        ],
    });
    m
}

/// 11. Matrix-unit 8x8 tile multiply-accumulate (`MatrixUnitMulAdd`, portable fallback via Naga).
fn matrix_unit_matmul() -> GpuModule {
    let mut m = GpuModule::new("matrix_unit_matmul");
    let mat_a = m.add_global(GpuGlobalVar {
        name: "mat_a".into(),
        group: 0,
        binding: 0,
        space: GpuAddressSpace::StorageRead,
        ty: GpuType::runtime_array(GpuType::f32()),
        source_table: None,
        source_column: None,
    });
    let mat_b = m.add_global(GpuGlobalVar {
        name: "mat_b".into(),
        group: 0,
        binding: 1,
        space: GpuAddressSpace::StorageRead,
        ty: GpuType::runtime_array(GpuType::f32()),
        source_table: None,
        source_column: None,
    });
    let mat_c = m.add_global(GpuGlobalVar {
        name: "mat_c".into(),
        group: 0,
        binding: 2,
        space: GpuAddressSpace::StorageRead,
        ty: GpuType::runtime_array(GpuType::f32()),
        source_table: None,
        source_column: None,
    });
    let mat_d = m.add_global(GpuGlobalVar {
        name: "mat_d".into(),
        group: 0,
        binding: 3,
        space: GpuAddressSpace::StorageReadWrite,
        ty: GpuType::runtime_array(GpuType::f32()),
        source_table: None,
        source_column: None,
    });
    m.add_function(GpuFunction {
        name: "matrix_unit_matmul".into(),
        params: vec![lid_p(), wgid_p()],
        ret: GpuReturn { ty: GpuType::Unit, binding: None },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([1, 1, 1]),
        body: vec![GpuStmt::If {
            cond: bin(
                GpuBinaryOp::And,
                bin(
                    GpuBinaryOp::And,
                    bin(GpuBinaryOp::Eq, swizzle_x(GpuExpr::Param(0)), u32_lit(0)),
                    bin(GpuBinaryOp::Eq, swizzle_x(GpuExpr::Param(1)), u32_lit(0)),
                ),
                bin(
                    GpuBinaryOp::And,
                    bin(
                        GpuBinaryOp::Eq,
                        GpuExpr::Swizzle { base: Box::new(GpuExpr::Param(1)), components: vec![1] },
                        u32_lit(0),
                    ),
                    bin(
                        GpuBinaryOp::Eq,
                        GpuExpr::Swizzle { base: Box::new(GpuExpr::Param(1)), components: vec![2] },
                        u32_lit(0),
                    ),
                ),
            ),
            then_body: vec![GpuStmt::MatrixUnitMulAdd {
                dst: GpuPlace::global(mat_d),
                a: GpuPlace::global(mat_a),
                b: GpuPlace::global(mat_b),
                c: GpuPlace::global(mat_c),
                m: 8,
                n: 8,
                k: 8,
            }],
            else_body: Vec::new(),
        }],
    });
    m
}

fn atomic_load_s(g: GpuGlobalId, idx: GpuExpr, dst_local: u32) -> GpuStmt {
    GpuStmt::Atomic {
        target: GpuPlace::global(g).index(idx),
        op: GpuAtomicOp::Load,
        value: u32_lit(0),
        compare: None,
        result_local: Some(dst_local),
    }
}

fn atomic_store_s(g: GpuGlobalId, idx: GpuExpr, value: GpuExpr) -> GpuStmt {
    GpuStmt::Atomic {
        target: GpuPlace::global(g).index(idx),
        op: GpuAtomicOp::Store,
        value,
        compare: None,
        result_local: None,
    }
}

fn u32_sel(cond: GpuExpr, then_v: GpuExpr, else_v: GpuExpr) -> GpuExpr {
    GpuExpr::Select {
        cond: Box::new(cond),
        then_val: Box::new(then_v),
        else_val: Box::new(else_v),
    }
}

/// 12. Fast subgroup-accelerated inclusive scan (256 threads/wg, `vec4u` = 1024 u32/wg).
fn scan_local() -> GpuModule {
    let mut m = GpuModule::new("scan_local");
    let inp = m.add_global(GpuGlobalVar {
        name: "input".into(),
        group: 0,
        binding: 0,
        space: GpuAddressSpace::StorageRead,
        ty: GpuType::runtime_array(GpuType::vec4u()),
        source_table: None,
        source_column: None,
    });
    let out = m.add_global(GpuGlobalVar {
        name: "output".into(),
        group: 0,
        binding: 1,
        space: GpuAddressSpace::StorageReadWrite,
        ty: GpuType::runtime_array(GpuType::vec4u()),
        source_table: None,
        source_column: None,
    });
    let block_sums = m.add_global(GpuGlobalVar {
        name: "block_sums".into(),
        group: 0,
        binding: 2,
        space: GpuAddressSpace::StorageReadWrite,
        ty: GpuType::runtime_array(GpuType::u32()),
        source_table: None,
        source_column: None,
    });
    let cfg_ty = m.add_struct(GpuStructDef {
        name: "ScanCfg".into(),
        is_copy: true,
        fields: vec![
            GpuStructField { name: "n".into(), ty: GpuType::u32(), binding: None },
            GpuStructField { name: "pad0".into(), ty: GpuType::u32(), binding: None },
            GpuStructField { name: "pad1".into(), ty: GpuType::u32(), binding: None },
            GpuStructField { name: "pad2".into(), ty: GpuType::u32(), binding: None },
        ],
    });
    let cfg = m.add_global(GpuGlobalVar {
        name: "cfg".into(),
        group: 0,
        binding: 3,
        space: GpuAddressSpace::Uniform,
        ty: GpuType::Struct(cfg_ty),
        source_table: None,
        source_column: None,
    });
    let sg_sums = m.add_workgroup_var("sg_sums", GpuType::array(GpuType::atomic_u32(), 8));
    let swiz = |local: u32, c: u8| GpuExpr::Swizzle {
        base: Box::new(GpuExpr::Local(local)),
        components: vec![c],
    };

    m.add_function(GpuFunction {
        name: "scan_local".into(),
        params: vec![lid_p(), wgid_p(), gid_p(), sgid_p()],
        ret: GpuReturn { ty: GpuType::Unit, binding: None },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([256, 1, 1]),
        body: vec![
            let_s(0, "li", GpuType::u32(), swizzle_x(GpuExpr::Param(0)), false),
            let_s(1, "wg", GpuType::u32(), swizzle_x(GpuExpr::Param(1)), false),
            let_s(2, "sg", GpuType::u32(), bin(GpuBinaryOp::Shr, GpuExpr::Local(0), u32_lit(5)), false),
            let_s(3, "lane", GpuType::u32(), GpuExpr::Param(3), false),
            let_s(4, "gi", GpuType::u32(), swizzle_x(GpuExpr::Param(2)), false),
            let_s(5, "n", GpuType::u32(), GpuExpr::Field { base: Box::new(GpuExpr::Global(cfg)), index: 0 }, false),
            let_s(
                6,
                "in_bounds",
                GpuType::bool(),
                bin(GpuBinaryOp::Lt, bin(GpuBinaryOp::Mul, GpuExpr::Local(4), u32_lit(4)), GpuExpr::Local(5)),
                false,
            ),
            let_s(
                7,
                "v",
                GpuType::vec4u(),
                GpuExpr::VectorCompose {
                    size: GpuVecSize::Quad,
                    scalar: GpuScalar::U32,
                    args: vec![u32_lit(0)],
                },
                true,
            ),
            GpuStmt::If {
                cond: GpuExpr::Local(6),
                then_body: vec![GpuStmt::Assign {
                    target: GpuPlace::local(7),
                    value: ld(inp, GpuExpr::Local(4)),
                }],
                else_body: Vec::new(),
            },
            let_s(10, "s0", GpuType::u32(), swiz(7, 0), false),
            let_s(11, "s1", GpuType::u32(), bin(GpuBinaryOp::Add, GpuExpr::Local(10), swiz(7, 1)), false),
            let_s(12, "s2", GpuType::u32(), bin(GpuBinaryOp::Add, GpuExpr::Local(11), swiz(7, 2)), false),
            let_s(13, "s3", GpuType::u32(), bin(GpuBinaryOp::Add, GpuExpr::Local(12), swiz(7, 3)), false),
            let_s(14, "sg_inc", GpuType::u32(), u32_lit(0), true),
            GpuStmt::SubgroupCollective {
                op: GpuSubgroupOp::Add,
                collective: GpuCollectiveOp::InclusiveScan,
                value: GpuExpr::Local(13),
                result_local: 14,
            },
            let_s(15, "sg_exc", GpuType::u32(), bin(GpuBinaryOp::Sub, GpuExpr::Local(14), GpuExpr::Local(13)), false),
            GpuStmt::If {
                cond: bin(GpuBinaryOp::Eq, GpuExpr::Local(3), u32_lit(31)),
                then_body: vec![atomic_store_s(sg_sums, GpuExpr::Local(2), GpuExpr::Local(14))],
                else_body: Vec::new(),
            },
            GpuStmt::barrier(GpuBarrier::WorkGroup),
            let_s(17, "my_sg", GpuType::u32(), u32_lit(0), true),
            GpuStmt::If {
                cond: bin(GpuBinaryOp::Lt, GpuExpr::Local(0), u32_lit(8)),
                then_body: vec![atomic_load_s(sg_sums, GpuExpr::Local(0), 17)],
                else_body: Vec::new(),
            },
            let_s(18, "sg_scan", GpuType::u32(), u32_lit(0), true),
            GpuStmt::SubgroupCollective {
                op: GpuSubgroupOp::Add,
                collective: GpuCollectiveOp::InclusiveScan,
                value: GpuExpr::Local(17),
                result_local: 18,
            },
            GpuStmt::If {
                cond: bin(GpuBinaryOp::Lt, GpuExpr::Local(0), u32_lit(8)),
                then_body: vec![atomic_store_s(sg_sums, GpuExpr::Local(0), GpuExpr::Local(18))],
                else_body: Vec::new(),
            },
            GpuStmt::barrier(GpuBarrier::WorkGroup),
            let_s(19, "wg_off", GpuType::u32(), u32_lit(0), true),
            GpuStmt::If {
                cond: bin(GpuBinaryOp::Gt, GpuExpr::Local(2), u32_lit(0)),
                then_body: vec![atomic_load_s(
                    sg_sums,
                    bin(GpuBinaryOp::Sub, GpuExpr::Local(2), u32_lit(1)),
                    19,
                )],
                else_body: Vec::new(),
            },
            let_s(
                16,
                "total_off",
                GpuType::u32(),
                bin(GpuBinaryOp::Add, GpuExpr::Local(19), GpuExpr::Local(15)),
                false,
            ),
            GpuStmt::If {
                cond: GpuExpr::Local(6),
                then_body: vec![st(
                    out,
                    GpuExpr::Local(4),
                    GpuExpr::VectorCompose {
                        size: GpuVecSize::Quad,
                        scalar: GpuScalar::U32,
                        args: vec![
                            bin(GpuBinaryOp::Add, GpuExpr::Local(16), GpuExpr::Local(10)),
                            bin(GpuBinaryOp::Add, GpuExpr::Local(16), GpuExpr::Local(11)),
                            bin(GpuBinaryOp::Add, GpuExpr::Local(16), GpuExpr::Local(12)),
                            bin(GpuBinaryOp::Add, GpuExpr::Local(16), GpuExpr::Local(13)),
                        ],
                    },
                )],
                else_body: Vec::new(),
            },
            GpuStmt::If {
                cond: bin(GpuBinaryOp::Eq, GpuExpr::Local(0), u32_lit(255)),
                then_body: vec![
                    let_s(20, "wg_tot", GpuType::u32(), u32_lit(0), true),
                    atomic_load_s(sg_sums, u32_lit(7), 20),
                    st(block_sums, GpuExpr::Local(1), GpuExpr::Local(20)),
                ],
                else_body: Vec::new(),
            },
        ],
    });
    m
}

/// 13. Add scanned block sums back into each 1024-element tile using vectorized `vec4u`.
fn add_block_sums() -> GpuModule {
    let mut m = GpuModule::new("add_block_sums");
    let out = m.add_global(GpuGlobalVar {
        name: "output".into(),
        group: 0,
        binding: 0,
        space: GpuAddressSpace::StorageReadWrite,
        ty: GpuType::runtime_array(GpuType::vec4u()),
        source_table: None,
        source_column: None,
    });
    let block_sums = m.add_global(GpuGlobalVar {
        name: "block_sums".into(),
        group: 0,
        binding: 1,
        space: GpuAddressSpace::StorageRead,
        ty: GpuType::runtime_array(GpuType::u32()),
        source_table: None,
        source_column: None,
    });
    let cfg_ty = m.add_struct(GpuStructDef {
        name: "AddCfg".into(),
        is_copy: true,
        fields: vec![
            GpuStructField { name: "n".into(), ty: GpuType::u32(), binding: None },
            GpuStructField { name: "pad0".into(), ty: GpuType::u32(), binding: None },
            GpuStructField { name: "pad1".into(), ty: GpuType::u32(), binding: None },
            GpuStructField { name: "pad2".into(), ty: GpuType::u32(), binding: None },
        ],
    });
    let cfg = m.add_global(GpuGlobalVar {
        name: "cfg".into(),
        group: 0,
        binding: 2,
        space: GpuAddressSpace::Uniform,
        ty: GpuType::Struct(cfg_ty),
        source_table: None,
        source_column: None,
    });
    m.add_function(GpuFunction {
        name: "add_block_sums".into(),
        params: vec![wgid_p(), gid_p()],
        ret: GpuReturn { ty: GpuType::Unit, binding: None },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([256, 1, 1]),
        body: vec![
            let_s(0, "wg", GpuType::u32(), swizzle_x(GpuExpr::Param(0)), false),
            GpuStmt::If {
                cond: bin(GpuBinaryOp::Gt, GpuExpr::Local(0), u32_lit(0)),
                then_body: vec![
                    let_s(1, "gi", GpuType::u32(), swizzle_x(GpuExpr::Param(1)), false),
                    let_s(2, "n", GpuType::u32(), GpuExpr::Field { base: Box::new(GpuExpr::Global(cfg)), index: 0 }, false),
                    GpuStmt::If {
                        cond: bin(GpuBinaryOp::Lt, bin(GpuBinaryOp::Mul, GpuExpr::Local(1), u32_lit(4)), GpuExpr::Local(2)),
                        then_body: vec![
                            let_s(3, "off", GpuType::u32(), ld(block_sums, bin(GpuBinaryOp::Sub, GpuExpr::Local(0), u32_lit(1))), false),
                            st(
                                out,
                                GpuExpr::Local(1),
                                bin(
                                    GpuBinaryOp::Add,
                                    ld(out, GpuExpr::Local(1)),
                                    GpuExpr::VectorCompose {
                                        size: GpuVecSize::Quad,
                                        scalar: GpuScalar::U32,
                                        args: vec![GpuExpr::Local(3)],
                                    },
                                ),
                            ),
                        ],
                        else_body: Vec::new(),
                    },
                ],
                else_body: Vec::new(),
            },
        ],
    });
    m
}

/// 14. 4-bit radix sort histogram pass (256 threads/wg, 16 tiles = 4096 keys/wg).
fn radix_hist() -> GpuModule {
    let mut m = GpuModule::new("radix_hist");
    let inp = m.add_global(GpuGlobalVar {
        name: "input".into(),
        group: 0,
        binding: 0,
        space: GpuAddressSpace::StorageRead,
        ty: GpuType::runtime_array(GpuType::u32()),
        source_table: None,
        source_column: None,
    });
    let hist = m.add_global(GpuGlobalVar {
        name: "hist".into(),
        group: 0,
        binding: 1,
        space: GpuAddressSpace::StorageReadWrite,
        ty: GpuType::runtime_array(GpuType::atomic_u32()),
        source_table: None,
        source_column: None,
    });
    let cfg_ty = m.add_struct(GpuStructDef {
        name: "RadixCfg".into(),
        is_copy: true,
        fields: vec![
            GpuStructField { name: "n".into(), ty: GpuType::u32(), binding: None },
            GpuStructField { name: "shift".into(), ty: GpuType::u32(), binding: None },
            GpuStructField { name: "num_wgs".into(), ty: GpuType::u32(), binding: None },
            GpuStructField { name: "pad0".into(), ty: GpuType::u32(), binding: None },
        ],
    });
    let cfg = m.add_global(GpuGlobalVar {
        name: "cfg".into(),
        group: 0,
        binding: 2,
        space: GpuAddressSpace::Uniform,
        ty: GpuType::Struct(cfg_ty),
        source_table: None,
        source_column: None,
    });
    let wg_hist = m.add_workgroup_var("wg_hist", GpuType::array(GpuType::atomic_u32(), 16));
    m.add_function(GpuFunction {
        name: "radix_hist".into(),
        params: vec![lid_p(), wgid_p()],
        ret: GpuReturn { ty: GpuType::Unit, binding: None },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([256, 1, 1]),
        body: vec![
            let_s(0, "li", GpuType::u32(), swizzle_x(GpuExpr::Param(0)), false),
            let_s(1, "wg", GpuType::u32(), swizzle_x(GpuExpr::Param(1)), false),
            let_s(2, "n", GpuType::u32(), GpuExpr::Field { base: Box::new(GpuExpr::Global(cfg)), index: 0 }, false),
            let_s(3, "shift", GpuType::u32(), GpuExpr::Field { base: Box::new(GpuExpr::Global(cfg)), index: 1 }, false),
            let_s(4, "num_wgs", GpuType::u32(), GpuExpr::Field { base: Box::new(GpuExpr::Global(cfg)), index: 2 }, false),
            GpuStmt::If {
                cond: bin(GpuBinaryOp::Lt, GpuExpr::Local(0), u32_lit(16)),
                then_body: vec![atomic_store_s(wg_hist, GpuExpr::Local(0), u32_lit(0))],
                else_body: Vec::new(),
            },
            GpuStmt::barrier(GpuBarrier::WorkGroup),
            GpuStmt::For {
                init: Some(Box::new(let_s(5, "t", GpuType::u32(), u32_lit(0), true))),
                cond: bin(GpuBinaryOp::Lt, GpuExpr::Local(5), u32_lit(16)),
                step: Some(Box::new(GpuStmt::Assign {
                    target: GpuPlace::local(5),
                    value: bin(GpuBinaryOp::Add, GpuExpr::Local(5), u32_lit(1)),
                })),
                body: vec![
                    let_s(
                        6,
                        "idx",
                        GpuType::u32(),
                        bin(
                            GpuBinaryOp::Add,
                            bin(GpuBinaryOp::Mul, GpuExpr::Local(1), u32_lit(4096)),
                            bin(
                                GpuBinaryOp::Add,
                                bin(GpuBinaryOp::Mul, GpuExpr::Local(5), u32_lit(256)),
                                GpuExpr::Local(0),
                            ),
                        ),
                        false,
                    ),
                    GpuStmt::If {
                        cond: bin(GpuBinaryOp::Lt, GpuExpr::Local(6), GpuExpr::Local(2)),
                        then_body: vec![
                            let_s(
                                7,
                                "digit",
                                GpuType::u32(),
                                bin(
                                    GpuBinaryOp::BitAnd,
                                    bin(GpuBinaryOp::Shr, ld(inp, GpuExpr::Local(6)), GpuExpr::Local(3)),
                                    u32_lit(15),
                                ),
                                false,
                            ),
                            GpuStmt::Atomic {
                                target: GpuPlace::global(wg_hist).index(GpuExpr::Local(7)),
                                op: GpuAtomicOp::Add,
                                value: u32_lit(1),
                                compare: None,
                                result_local: None,
                            },
                        ],
                        else_body: Vec::new(),
                    },
                ],
            },
            GpuStmt::barrier(GpuBarrier::WorkGroup),
            GpuStmt::If {
                cond: bin(GpuBinaryOp::Lt, GpuExpr::Local(0), u32_lit(16)),
                then_body: vec![
                    let_s(8, "cnt", GpuType::u32(), u32_lit(0), true),
                    atomic_load_s(wg_hist, GpuExpr::Local(0), 8),
                    atomic_store_s(
                        hist,
                        bin(
                            GpuBinaryOp::Add,
                            bin(GpuBinaryOp::Mul, GpuExpr::Local(0), GpuExpr::Local(4)),
                            GpuExpr::Local(1),
                        ),
                        GpuExpr::Local(8),
                    ),
                ],
                else_body: Vec::new(),
            },
        ],
    });
    m
}

/// 15. Stable 4-bit radix sort scatter pass using subgroup ballot ranking.
fn radix_scatter() -> GpuModule {
    let mut m = GpuModule::new("radix_scatter");
    let inp = m.add_global(GpuGlobalVar {
        name: "input".into(),
        group: 0,
        binding: 0,
        space: GpuAddressSpace::StorageRead,
        ty: GpuType::runtime_array(GpuType::u32()),
        source_table: None,
        source_column: None,
    });
    let hist = m.add_global(GpuGlobalVar {
        name: "hist".into(),
        group: 0,
        binding: 1,
        space: GpuAddressSpace::StorageRead,
        ty: GpuType::runtime_array(GpuType::u32()),
        source_table: None,
        source_column: None,
    });
    let scanned = m.add_global(GpuGlobalVar {
        name: "scanned".into(),
        group: 0,
        binding: 2,
        space: GpuAddressSpace::StorageRead,
        ty: GpuType::runtime_array(GpuType::u32()),
        source_table: None,
        source_column: None,
    });
    let out = m.add_global(GpuGlobalVar {
        name: "output".into(),
        group: 0,
        binding: 3,
        space: GpuAddressSpace::StorageReadWrite,
        ty: GpuType::runtime_array(GpuType::atomic_u32()),
        source_table: None,
        source_column: None,
    });
    let cfg_ty = m.add_struct(GpuStructDef {
        name: "ScatterCfg".into(),
        is_copy: true,
        fields: vec![
            GpuStructField { name: "n".into(), ty: GpuType::u32(), binding: None },
            GpuStructField { name: "shift".into(), ty: GpuType::u32(), binding: None },
            GpuStructField { name: "num_wgs".into(), ty: GpuType::u32(), binding: None },
            GpuStructField { name: "pad0".into(), ty: GpuType::u32(), binding: None },
        ],
    });
    let cfg = m.add_global(GpuGlobalVar {
        name: "cfg".into(),
        group: 0,
        binding: 4,
        space: GpuAddressSpace::Uniform,
        ty: GpuType::Struct(cfg_ty),
        source_table: None,
        source_column: None,
    });
    let wg_off = m.add_workgroup_var("wg_off", GpuType::array(GpuType::atomic_u32(), 16));
    let sg_hist = m.add_workgroup_var("sg_hist", GpuType::array(GpuType::atomic_u32(), 128));

    let ballot_bit = |bit: u32, bal_id: u32, mask_id: u32, bit_mask: u32| -> Vec<GpuStmt> {
        let pred = bin(
            GpuBinaryOp::Ne,
            bin(GpuBinaryOp::BitAnd, GpuExpr::Local(11), u32_lit(bit_mask)),
            u32_lit(0),
        );
        vec![
            let_s(
                bal_id,
                &format!("b{bit}"),
                GpuType::vec4u(),
                GpuExpr::VectorCompose {
                    size: GpuVecSize::Quad,
                    scalar: GpuScalar::U32,
                    args: vec![u32_lit(0)],
                },
                true,
            ),
            GpuStmt::SubgroupBallot {
                predicate: Some(pred.clone()),
                result_local: bal_id,
            },
            let_s(
                mask_id,
                &format!("m{bit}"),
                GpuType::u32(),
                u32_sel(
                    pred,
                    swizzle_x(GpuExpr::Local(bal_id)),
                    GpuExpr::Unary {
                        op: GpuUnaryOp::BitNot,
                        expr: Box::new(swizzle_x(GpuExpr::Local(bal_id))),
                    },
                ),
                false,
            ),
        ]
    };

    let mut tile_body = vec![
        let_s(
            8,
            "idx",
            GpuType::u32(),
            bin(
                GpuBinaryOp::Add,
                bin(GpuBinaryOp::Mul, GpuExpr::Local(1), u32_lit(4096)),
                bin(
                    GpuBinaryOp::Add,
                    bin(GpuBinaryOp::Mul, GpuExpr::Local(7), u32_lit(256)),
                    GpuExpr::Local(0),
                ),
            ),
            false,
        ),
        let_s(9, "valid", GpuType::bool(), bin(GpuBinaryOp::Lt, GpuExpr::Local(8), GpuExpr::Local(4)), false),
        let_s(
            10,
            "key",
            GpuType::u32(),
            u32_sel(GpuExpr::Local(9), ld(inp, GpuExpr::Local(8)), u32_lit(0)),
            false,
        ),
        let_s(
            11,
            "digit",
            GpuType::u32(),
            u32_sel(
                GpuExpr::Local(9),
                bin(
                    GpuBinaryOp::BitAnd,
                    bin(GpuBinaryOp::Shr, GpuExpr::Local(10), GpuExpr::Local(5)),
                    u32_lit(15),
                ),
                u32_lit(16),
            ),
            false,
        ),
        GpuStmt::If {
            cond: bin(GpuBinaryOp::Lt, GpuExpr::Local(3), u32_lit(16)),
            then_body: vec![atomic_store_s(
                sg_hist,
                bin(GpuBinaryOp::Add, bin(GpuBinaryOp::Mul, GpuExpr::Local(2), u32_lit(16)), GpuExpr::Local(3)),
                u32_lit(0),
            )],
            else_body: Vec::new(),
        },
        GpuStmt::barrier(GpuBarrier::WorkGroup),
        let_s(
            12,
            "vb",
            GpuType::vec4u(),
            GpuExpr::VectorCompose {
                size: GpuVecSize::Quad,
                scalar: GpuScalar::U32,
                args: vec![u32_lit(0)],
            },
            true,
        ),
        GpuStmt::SubgroupBallot {
            predicate: Some(GpuExpr::Local(9)),
            result_local: 12,
        },
    ];
    tile_body.extend(ballot_bit(0, 13, 14, 1));
    tile_body.extend(ballot_bit(1, 15, 16, 2));
    tile_body.extend(ballot_bit(2, 17, 18, 4));
    tile_body.extend(ballot_bit(3, 19, 20, 8));
    tile_body.extend(vec![
        let_s(
            21,
            "match_mask",
            GpuType::u32(),
            bin(
                GpuBinaryOp::BitAnd,
                swizzle_x(GpuExpr::Local(12)),
                bin(
                    GpuBinaryOp::BitAnd,
                    bin(GpuBinaryOp::BitAnd, GpuExpr::Local(14), GpuExpr::Local(16)),
                    bin(GpuBinaryOp::BitAnd, GpuExpr::Local(18), GpuExpr::Local(20)),
                ),
            ),
            false,
        ),
        let_s(
            23,
            "rank_in_sg",
            GpuType::u32(),
            GpuExpr::Math {
                func: GpuMathFn::CountOnes,
                args: vec![bin(GpuBinaryOp::BitAnd, GpuExpr::Local(21), GpuExpr::Local(22))],
            },
            false,
        ),
        let_s(
            24,
            "sg_count",
            GpuType::u32(),
            GpuExpr::Math { func: GpuMathFn::CountOnes, args: vec![GpuExpr::Local(21)] },
            false,
        ),
        GpuStmt::If {
            cond: bin(
                GpuBinaryOp::And,
                GpuExpr::Local(9),
                bin(GpuBinaryOp::Eq, GpuExpr::Local(23), u32_lit(0)),
            ),
            then_body: vec![atomic_store_s(
                sg_hist,
                bin(
                    GpuBinaryOp::Add,
                    bin(GpuBinaryOp::Mul, GpuExpr::Local(2), u32_lit(16)),
                    GpuExpr::Local(11),
                ),
                GpuExpr::Local(24),
            )],
            else_body: Vec::new(),
        },
        GpuStmt::barrier(GpuBarrier::WorkGroup),
        GpuStmt::If {
            cond: GpuExpr::Local(9),
            then_body: vec![
                let_s(25, "sg_pref", GpuType::u32(), u32_lit(0), true),
                GpuStmt::For {
                    init: Some(Box::new(let_s(26, "s", GpuType::u32(), u32_lit(0), true))),
                    cond: bin(GpuBinaryOp::Lt, GpuExpr::Local(26), GpuExpr::Local(2)),
                    step: Some(Box::new(GpuStmt::Assign {
                        target: GpuPlace::local(26),
                        value: bin(GpuBinaryOp::Add, GpuExpr::Local(26), u32_lit(1)),
                    })),
                    body: vec![
                        let_s(27, "sc", GpuType::u32(), u32_lit(0), true),
                        atomic_load_s(
                            sg_hist,
                            bin(
                                GpuBinaryOp::Add,
                                bin(GpuBinaryOp::Mul, GpuExpr::Local(26), u32_lit(16)),
                                GpuExpr::Local(11),
                            ),
                            27,
                        ),
                        GpuStmt::Assign {
                            target: GpuPlace::local(25),
                            value: bin(GpuBinaryOp::Add, GpuExpr::Local(25), GpuExpr::Local(27)),
                        },
                    ],
                },
                let_s(28, "base_off", GpuType::u32(), u32_lit(0), true),
                atomic_load_s(wg_off, GpuExpr::Local(11), 28),
                let_s(
                    29,
                    "dst",
                    GpuType::u32(),
                    bin(
                        GpuBinaryOp::Add,
                        bin(GpuBinaryOp::Add, GpuExpr::Local(28), GpuExpr::Local(25)),
                        GpuExpr::Local(23),
                    ),
                    false,
                ),
                atomic_store_s(out, GpuExpr::Local(29), GpuExpr::Local(10)),
            ],
            else_body: Vec::new(),
        },
        GpuStmt::barrier(GpuBarrier::WorkGroup),
        GpuStmt::If {
            cond: bin(GpuBinaryOp::Lt, GpuExpr::Local(0), u32_lit(16)),
            then_body: vec![
                let_s(30, "tile_tot", GpuType::u32(), u32_lit(0), true),
                GpuStmt::For {
                    init: Some(Box::new(let_s(31, "s2", GpuType::u32(), u32_lit(0), true))),
                    cond: bin(GpuBinaryOp::Lt, GpuExpr::Local(31), u32_lit(8)),
                    step: Some(Box::new(GpuStmt::Assign {
                        target: GpuPlace::local(31),
                        value: bin(GpuBinaryOp::Add, GpuExpr::Local(31), u32_lit(1)),
                    })),
                    body: vec![
                        let_s(32, "sc2", GpuType::u32(), u32_lit(0), true),
                        atomic_load_s(
                            sg_hist,
                            bin(
                                GpuBinaryOp::Add,
                                bin(GpuBinaryOp::Mul, GpuExpr::Local(31), u32_lit(16)),
                                GpuExpr::Local(0),
                            ),
                            32,
                        ),
                        GpuStmt::Assign {
                            target: GpuPlace::local(30),
                            value: bin(GpuBinaryOp::Add, GpuExpr::Local(30), GpuExpr::Local(32)),
                        },
                    ],
                },
                let_s(33, "old_off", GpuType::u32(), u32_lit(0), true),
                atomic_load_s(wg_off, GpuExpr::Local(0), 33),
                atomic_store_s(
                    wg_off,
                    GpuExpr::Local(0),
                    bin(GpuBinaryOp::Add, GpuExpr::Local(33), GpuExpr::Local(30)),
                ),
            ],
            else_body: Vec::new(),
        },
        GpuStmt::barrier(GpuBarrier::WorkGroup),
    ]);

    m.add_function(GpuFunction {
        name: "radix_scatter".into(),
        params: vec![lid_p(), wgid_p(), sgid_p()],
        ret: GpuReturn { ty: GpuType::Unit, binding: None },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([256, 1, 1]),
        body: vec![
            let_s(0, "li", GpuType::u32(), swizzle_x(GpuExpr::Param(0)), false),
            let_s(1, "wg", GpuType::u32(), swizzle_x(GpuExpr::Param(1)), false),
            let_s(2, "sg", GpuType::u32(), bin(GpuBinaryOp::Shr, GpuExpr::Local(0), u32_lit(5)), false),
            let_s(3, "lane", GpuType::u32(), GpuExpr::Param(2), false),
            let_s(4, "n", GpuType::u32(), GpuExpr::Field { base: Box::new(GpuExpr::Global(cfg)), index: 0 }, false),
            let_s(5, "shift", GpuType::u32(), GpuExpr::Field { base: Box::new(GpuExpr::Global(cfg)), index: 1 }, false),
            let_s(6, "num_wgs", GpuType::u32(), GpuExpr::Field { base: Box::new(GpuExpr::Global(cfg)), index: 2 }, false),
            GpuStmt::If {
                cond: bin(GpuBinaryOp::Lt, GpuExpr::Local(0), u32_lit(16)),
                then_body: vec![{
                    let hidx = bin(
                        GpuBinaryOp::Add,
                        bin(GpuBinaryOp::Mul, GpuExpr::Local(0), GpuExpr::Local(6)),
                        GpuExpr::Local(1),
                    );
                    atomic_store_s(
                        wg_off,
                        GpuExpr::Local(0),
                        bin(GpuBinaryOp::Sub, ld(scanned, hidx.clone()), ld(hist, hidx)),
                    )
                }],
                else_body: Vec::new(),
            },
            GpuStmt::barrier(GpuBarrier::WorkGroup),
            let_s(
                22,
                "lt_mask",
                GpuType::u32(),
                bin(
                    GpuBinaryOp::Sub,
                    bin(GpuBinaryOp::Shl, u32_lit(1), GpuExpr::Local(3)),
                    u32_lit(1),
                ),
                false,
            ),
            GpuStmt::For {
                init: Some(Box::new(let_s(7, "t", GpuType::u32(), u32_lit(0), true))),
                cond: bin(GpuBinaryOp::Lt, GpuExpr::Local(7), u32_lit(16)),
                step: Some(Box::new(GpuStmt::Assign {
                    target: GpuPlace::local(7),
                    value: bin(GpuBinaryOp::Add, GpuExpr::Local(7), u32_lit(1)),
                })),
                body: tile_body,
            },
        ],
    });
    m
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let out_dir = PathBuf::from(
        env::args()
            .nth(1)
            .unwrap_or_else(|| "target/g06-fixtures".into()),
    );
    fs::create_dir_all(&out_dir)?;
    let limits = BackendLimits::default();
    let mut records = Vec::new();

    for (name, module, is_graphics) in [
        ("prefix_sum_portable", prefix_sum_portable(), false),
        ("subgroup_ops", subgroup_ops(), false),
        ("atomic_ops", atomic_ops(), false),
        ("hash_map_insert", hash_map_insert(), false),
        ("bitonic_sort_step", bitonic_sort_step(), false),
        ("ray_cast", ray_cast(), false),
        ("storage_tex_fill", storage_tex_fill(), false),
        ("indirect_args_writer", indirect_args_writer(), false),
        ("f16_ops", f16_ops(), false),
        ("matrix_unit_matmul", matrix_unit_matmul(), false),
        ("scan_local", scan_local(), false),
        ("add_block_sums", add_block_sums(), false),
        ("radix_hist", radix_hist(), false),
        ("radix_scatter", radix_scatter(), false),
        ("graphics_quad", graphics_quad(), true),
    ] {
        let req = required_features_for_module(&module);
        let mut opts = CompileOptions::with_features(req);
        opts.hlsl_shader_model = ShaderModel::V6_0;
        if matches!(
            name,
            "scan_local" | "add_block_sums" | "radix_hist" | "radix_scatter"
        ) {
            // Every workgroup slot is explicitly initialized before read and all
            // loop counts are statically bounded.
            opts.msl_zero_init_workgroup = false;
            opts.msl_force_loop_bounding = false;
        }
        let mut bundle = compile_gpu_module(&module, &limits, &opts)?;
        let ptx = if !is_graphics {
            match emit_ptx(&module, "sm_80") {
                Ok(text) => {
                    fs::write(out_dir.join(format!("{name}.ptx")), &text)?;
                    Some(text)
                }
                Err(e) if e.kind == slime_gpu::GpuErrorKind::Unsupported => {
                    let _ = fs::remove_file(out_dir.join(format!("{name}.ptx")));
                    eprintln!("ptx skipped (unsupported) for {name}: {}", e.message);
                    None
                }
                Err(e) => return Err(e.into()),
            }
        } else {
            None
        };
        let glsl = if is_graphics {
            let units = bundle.emit_glsl_es(name)?;
            for u in &units {
                fs::write(out_dir.join(&u.file), &u.source)?;
            }
            Some(units)
        } else {
            None
        };
        let reflection = validate_bundle_reflection(&bundle, ptx.as_deref(), glsl.as_deref())?;
        fs::write(out_dir.join(format!("{name}.wgsl")), &bundle.shaders.wgsl)?;
        fs::write(out_dir.join(format!("{name}.spv")), bundle.shaders.spirv_bytes())?;
        fs::write(out_dir.join(format!("{name}.msl")), &bundle.shaders.msl)?;
        fs::write(out_dir.join(format!("{name}.hlsl")), &bundle.shaders.hlsl)?;
        fs::write(out_dir.join(format!("{name}.manifest.json")), bundle.manifest.to_json())?;
        records.push(reflection.to_json());
        println!(
            "emitted {name}: wgsl={}B spv={}B msl={}B hlsl={}B ptx={}B features=[{req}]",
            bundle.shaders.wgsl.len(),
            bundle.shaders.spirv_words.len() * 4,
            bundle.shaders.msl.len(),
            bundle.shaders.hlsl.len(),
            ptx.as_ref().map_or(0, String::len),
        );
    }
    fs::write(
        out_dir.join("reflection.json"),
        format!("[{}]\n", records.join(",")),
    )?;
    Ok(())
}
