//! Proves Naga 24 HLSL writer succeeds on `StorageReadWrite` stores of fixed-size
//! arrays of structs and nested structs containing fixed-size struct arrays (G01).

use slime_gpu::compile_gpu_module;
use slime_gpu::ir::{
    GpuAddressSpace, GpuBuiltin, GpuExpr, GpuFunction, GpuGlobalVar, GpuIoBinding,
    GpuModule, GpuParam, GpuPlace, GpuReturn, GpuScalar, GpuStage, GpuStmt, GpuStructDef,
    GpuStructField, GpuType, GpuVecSize,
};
use slime_gpu::naga_emit::CompileOptions;
use slime_gpu::validate::BackendLimits;

#[test]
fn g01_hlsl_emits_storage_struct_array_and_nested_struct_stores() {
    let mut module = GpuModule::new("struct_arr_hlsl");
    let pair_id = module.add_struct(GpuStructDef {
        name: "Pair".into(),
        fields: vec![
            GpuStructField { name: "x".into(), ty: GpuType::u32(), binding: None },
            GpuStructField { name: "y".into(), ty: GpuType::f32(), binding: None },
        ],
        is_copy: true,
    });
    let pair_arr = GpuType::Array {
        elem: Box::new(GpuType::Struct(pair_id)),
        len: 4,
    };
    let holder_id = module.add_struct(GpuStructDef {
        name: "Holder".into(),
        fields: vec![
            GpuStructField { name: "tag".into(), ty: GpuType::u32(), binding: None },
            GpuStructField { name: "items".into(), ty: pair_arr.clone(), binding: None },
        ],
        is_copy: true,
    });
    let g_in_arr = module.add_global(GpuGlobalVar {
        name: "in_arrs".into(),
        group: 0,
        binding: 0,
        space: GpuAddressSpace::StorageRead,
        ty: GpuType::RuntimeArray { elem: Box::new(pair_arr.clone()) },
        source_table: None,
        source_column: None,
    });
    let g_out_arr = module.add_global(GpuGlobalVar {
        name: "out_arrs".into(),
        group: 0,
        binding: 1,
        space: GpuAddressSpace::StorageReadWrite,
        ty: GpuType::RuntimeArray { elem: Box::new(pair_arr) },
        source_table: None,
        source_column: None,
    });
    let g_in_h = module.add_global(GpuGlobalVar {
        name: "in_holders".into(),
        group: 0,
        binding: 2,
        space: GpuAddressSpace::StorageRead,
        ty: GpuType::RuntimeArray { elem: Box::new(GpuType::Struct(holder_id)) },
        source_table: None,
        source_column: None,
    });
    let g_out_h = module.add_global(GpuGlobalVar {
        name: "out_holders".into(),
        group: 0,
        binding: 3,
        space: GpuAddressSpace::StorageReadWrite,
        ty: GpuType::RuntimeArray { elem: Box::new(GpuType::Struct(holder_id)) },
        source_table: None,
        source_column: None,
    });
    let gid_x = || GpuExpr::Swizzle {
        base: Box::new(GpuExpr::Param(0)),
        components: vec![0],
    };
    module.add_function(GpuFunction {
        name: "copy_struct_arrays".into(),
        params: vec![GpuParam {
            mutable: false,
            name: "gid".into(),
            ty: GpuType::Vector { size: GpuVecSize::Tri, scalar: GpuScalar::U32 },
            binding: Some(GpuIoBinding::Builtin(GpuBuiltin::GlobalInvocationId)),
        }],
        ret: GpuReturn {
            ty: GpuType::Unit,
            binding: None,
        },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([64, 1, 1]),
        body: vec![
            GpuStmt::Assign {
                target: GpuPlace::global(g_out_arr).index(gid_x()),
                value: GpuExpr::Index {
                    base: Box::new(GpuExpr::Global(g_in_arr)),
                    index: Box::new(gid_x()),
                },
            },
            GpuStmt::Assign {
                target: GpuPlace::global(g_out_h).index(gid_x()),
                value: GpuExpr::Index {
                    base: Box::new(GpuExpr::Global(g_in_h)),
                    index: Box::new(gid_x()),
                },
            },
        ],
    });
    let bundle = compile_gpu_module(&module, &BackendLimits::default(), &CompileOptions::default())
        .expect("HLSL emission must succeed for fixed-size struct arrays in storage buffers");
    assert!(!bundle.shaders.hlsl.is_empty());
    assert!(!bundle.shaders.wgsl.is_empty());
    assert!(!bundle.shaders.msl.is_empty());
    assert!(!bundle.shaders.spirv_words.is_empty());
    assert!(bundle.shaders.hlsl.contains("out_arrs.Store("), "{}", bundle.shaders.hlsl);
    assert!(bundle.shaders.hlsl.contains("out_holders.Store("), "{}", bundle.shaders.hlsl);
}
