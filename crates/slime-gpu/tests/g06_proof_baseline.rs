#![allow(clippy::unwrap_used)]

//! Proof-first baseline tests for G06 (`Ship real native and browser GPU execution`).
//!
//! Against unmodified base `24c3bf17`:
//! - Passing controls verify multi-backend WGSL/SPIR-V/MSL/HLSL emission and WebGL2
//!   GLSL ES 3.00 export already work.
//! - Failing proofs verify that racy compute kernels (unsynchronized workgroup reads,
//!   non-atomic colliding storage writes, indirect non-atomic scatter, unguarded
//!   workgroup-id writes) are silently accepted, and that native driver runtimes
//!   under `runtime/slime-rt-gpu/` are absent.

use std::path::PathBuf;

use slime_gpu::{
    compile_gpu_module, BackendLimits, CompileOptions, GpuAddressSpace, GpuBinaryOp, GpuBuiltin,
    GpuExpr, GpuFunction, GpuGlobalVar, GpuIoBinding, GpuLiteral, GpuModule, GpuParam, GpuPlace,
    GpuReturn, GpuStage, GpuStmt, GpuStructDef, GpuStructField, GpuType, GpuVecSize,
};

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

fn swizzle_x(expr: GpuExpr) -> GpuExpr {
    GpuExpr::Swizzle {
        base: Box::new(expr),
        components: vec![0],
    }
}

fn load_idx(global: slime_gpu::GpuGlobalId, idx: GpuExpr) -> GpuExpr {
    GpuExpr::Index {
        base: Box::new(GpuExpr::Global(global)),
        index: Box::new(idx),
    }
}

fn store_idx(global: slime_gpu::GpuGlobalId, idx: GpuExpr, value: GpuExpr) -> GpuStmt {
    GpuStmt::Assign {
        target: GpuPlace::global(global).index(idx),
        value,
    }
}

#[test]
fn passing_control_basic_compute_emits_four_backends() {
    let mut m = GpuModule::new("basic_scale");
    let inp = m.add_global(GpuGlobalVar {
        name: "input".into(),
        group: 0,
        binding: 0,
        space: GpuAddressSpace::StorageRead,
        ty: GpuType::runtime_array(GpuType::f32()),
        source_table: None,
        source_column: None,
    });
    let out = m.add_global(GpuGlobalVar {
        name: "output".into(),
        group: 0,
        binding: 1,
        space: GpuAddressSpace::StorageReadWrite,
        ty: GpuType::runtime_array(GpuType::f32()),
        source_table: None,
        source_column: None,
    });
    m.add_function(GpuFunction {
        name: "scale".into(),
        params: vec![gid_param()],
        ret: GpuReturn {
            ty: GpuType::Unit,
            binding: None,
        },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([64, 1, 1]),
        body: vec![store_idx(
            out,
            swizzle_x(GpuExpr::Param(0)),
            GpuExpr::Binary {
                op: GpuBinaryOp::Mul,
                lhs: Box::new(load_idx(inp, swizzle_x(GpuExpr::Param(0)))),
                rhs: Box::new(GpuExpr::Literal(GpuLiteral::F32(2.0))),
            },
        )],
    });
    let bundle = compile_gpu_module(&m, &BackendLimits::default(), &CompileOptions::default())
        .expect("basic compute compiles");
    assert!(bundle.shaders.wgsl.contains("@compute"));
    assert!(!bundle.shaders.spirv_words.is_empty());
    assert!(bundle.shaders.msl.contains("kernel "));
    assert!(bundle.shaders.hlsl.contains("[numthreads("));
}

#[test]
fn passing_control_webgl2_glsl_es_export_preserved() {
    let mut m = GpuModule::new("quad_draw");
    let varying = m.add_struct(GpuStructDef {
        name: "VOut".into(),
        is_copy: true,
        fields: vec![
            GpuStructField {
                name: "pos".into(),
                ty: GpuType::vec4(),
                binding: Some(GpuIoBinding::Builtin(GpuBuiltin::Position)),
            },
            GpuStructField {
                name: "col".into(),
                ty: GpuType::vec4(),
                binding: Some(GpuIoBinding::Location(0)),
            },
        ],
    });
    m.add_function(GpuFunction {
        name: "vs_main".into(),
        params: vec![GpuParam {
            mutable: false,
            name: "vi".into(),
            ty: GpuType::u32(),
            binding: Some(GpuIoBinding::Builtin(GpuBuiltin::VertexIndex)),
        }],
        ret: GpuReturn {
            ty: GpuType::Struct(varying),
            binding: None,
        },
        stage: Some(GpuStage::Vertex),
        workgroup_size: None,
        body: vec![GpuStmt::Return(Some(GpuExpr::StructCompose {
            struct_id: varying,
            args: vec![
                GpuExpr::VectorCompose {
                    size: GpuVecSize::Quad,
                    scalar: slime_gpu::GpuScalar::F32,
                    args: vec![
                        GpuExpr::Literal(GpuLiteral::F32(0.0)),
                        GpuExpr::Literal(GpuLiteral::F32(0.0)),
                        GpuExpr::Literal(GpuLiteral::F32(0.0)),
                        GpuExpr::Literal(GpuLiteral::F32(1.0)),
                    ],
                },
                GpuExpr::VectorCompose {
                    size: GpuVecSize::Quad,
                    scalar: slime_gpu::GpuScalar::F32,
                    args: vec![
                        GpuExpr::Literal(GpuLiteral::F32(1.0)),
                        GpuExpr::Literal(GpuLiteral::F32(0.5)),
                        GpuExpr::Literal(GpuLiteral::F32(0.2)),
                        GpuExpr::Literal(GpuLiteral::F32(1.0)),
                    ],
                },
            ],
        }))],
    });
    m.add_function(GpuFunction {
        name: "fs_main".into(),
        params: vec![GpuParam {
            mutable: false,
            name: "inp".into(),
            ty: GpuType::Struct(varying),
            binding: None,
        }],
        ret: GpuReturn {
            ty: GpuType::vec4(),
            binding: Some(GpuIoBinding::Location(0)),
        },
        stage: Some(GpuStage::Fragment),
        workgroup_size: None,
        body: vec![GpuStmt::Return(Some(GpuExpr::Field {
            base: Box::new(GpuExpr::Param(0)),
            index: 1,
        }))],
    });
    let mut bundle = compile_gpu_module(&m, &BackendLimits::default(), &CompileOptions::default())
        .expect("draw module compiles");
    let glsl = bundle.emit_glsl_es("quad_draw").expect("emit GLSL ES 3.00");
    assert_eq!(glsl.len(), 2);
    assert!(glsl[0].source.starts_with("#version 300 es"));
    assert!(glsl[1].source.starts_with("#version 300 es"));
}

#[test]
fn baseline_gap_racy_workgroup_read_without_barrier_is_rejected() {
    let mut m = GpuModule::new("racy_wg");
    let inp = m.add_global(GpuGlobalVar {
        name: "input".into(),
        group: 0,
        binding: 0,
        space: GpuAddressSpace::StorageRead,
        ty: GpuType::runtime_array(GpuType::f32()),
        source_table: None,
        source_column: None,
    });
    let out = m.add_global(GpuGlobalVar {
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
        name: "racy_swap".into(),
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
                init: swizzle_x(GpuExpr::Param(0)),
                mutable: false,
            },
            GpuStmt::Let {
                id: 1,
                name: "gi".into(),
                ty: GpuType::u32(),
                init: swizzle_x(GpuExpr::Param(1)),
                mutable: false,
            },
            store_idx(tile, GpuExpr::Local(0), load_idx(inp, GpuExpr::Local(1))),
            // Missing GpuBarrier::WorkGroup before reading neighbor lane!
            store_idx(
                out,
                GpuExpr::Local(1),
                load_idx(
                    tile,
                    GpuExpr::Binary {
                        op: GpuBinaryOp::BitXor,
                        lhs: Box::new(GpuExpr::Local(0)),
                        rhs: Box::new(GpuExpr::Literal(GpuLiteral::U32(1))),
                    },
                ),
            ),
        ],
    });
    let err = compile_gpu_module(&m, &BackendLimits::default(), &CompileOptions::default())
        .expect_err("racy workgroup read without barrier must be rejected");
    assert_eq!(err.code(), Some("E_GPU_DATA_RACE"), "got: {err}");
}

#[test]
fn baseline_gap_racy_non_atomic_storage_collision_is_rejected() {
    let mut m = GpuModule::new("racy_store");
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
    m.add_function(GpuFunction {
        name: "collide_zero".into(),
        params: vec![gid_param()],
        ret: GpuReturn {
            ty: GpuType::Unit,
            binding: None,
        },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([64, 1, 1]),
        body: vec![store_idx(
            out,
            GpuExpr::Literal(GpuLiteral::U32(0)),
            load_idx(inp, swizzle_x(GpuExpr::Param(0))),
        )],
    });
    let err = compile_gpu_module(&m, &BackendLimits::default(), &CompileOptions::default())
        .expect_err("non-atomic colliding write to output[0] must be rejected");
    assert_eq!(err.code(), Some("E_GPU_DATA_RACE"), "got: {err}");
}

#[test]
fn baseline_gap_racy_indirect_storage_scatter_is_rejected() {
    let mut m = GpuModule::new("racy_scatter");
    let indices = m.add_global(GpuGlobalVar {
        name: "indices".into(),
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
    m.add_function(GpuFunction {
        name: "scatter_race".into(),
        params: vec![gid_param()],
        ret: GpuReturn {
            ty: GpuType::Unit,
            binding: None,
        },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([64, 1, 1]),
        body: vec![
            GpuStmt::Let {
                id: 0,
                name: "gi".into(),
                ty: GpuType::u32(),
                init: swizzle_x(GpuExpr::Param(0)),
                mutable: false,
            },
            store_idx(out, load_idx(indices, GpuExpr::Local(0)), GpuExpr::Local(0)),
        ],
    });
    let err = compile_gpu_module(&m, &BackendLimits::default(), &CompileOptions::default())
        .expect_err("non-atomic data-dependent scatter must be rejected");
    assert_eq!(err.code(), Some("E_GPU_DATA_RACE"), "got: {err}");
}

#[test]
fn baseline_gap_unguarded_workgroup_id_write_is_rejected() {
    let mut m = GpuModule::new("racy_wg_out");
    let tile = m.add_workgroup_var("tile", GpuType::array(GpuType::u32(), 64));
    let out = m.add_global(GpuGlobalVar {
        name: "output".into(),
        group: 0,
        binding: 0,
        space: GpuAddressSpace::StorageReadWrite,
        ty: GpuType::runtime_array(GpuType::u32()),
        source_table: None,
        source_column: None,
    });
    m.add_function(GpuFunction {
        name: "wg_out_race".into(),
        params: vec![lid_param(), wgid_param()],
        ret: GpuReturn {
            ty: GpuType::Unit,
            binding: None,
        },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([64, 1, 1]),
        body: vec![
            store_idx(tile, swizzle_x(GpuExpr::Param(0)), swizzle_x(GpuExpr::Param(0))),
            // Unguarded write to output[wg.x] by all 64 lanes in the workgroup.
            store_idx(out, swizzle_x(GpuExpr::Param(1)), swizzle_x(GpuExpr::Param(0))),
        ],
    });
    let err = compile_gpu_module(&m, &BackendLimits::default(), &CompileOptions::default())
        .expect_err("unguarded output[wg.x] write must be rejected");
    assert_eq!(err.code(), Some("E_GPU_DATA_RACE"), "got: {err}");
}

#[test]
fn baseline_gap_native_gpu_runtimes_exist() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    assert!(
        root.join("runtime/slime-rt-gpu/slime_gpu_metal.m").is_file(),
        "missing native Metal runtime"
    );
    assert!(
        root.join("runtime/slime-rt-gpu/slime_gpu_vulkan.c").is_file(),
        "missing native Vulkan runtime"
    );
    assert!(
        root.join("runtime/slime-rt-gpu/slime_gpu_d3d12.c").is_file(),
        "missing native D3D12 runtime"
    );
}
