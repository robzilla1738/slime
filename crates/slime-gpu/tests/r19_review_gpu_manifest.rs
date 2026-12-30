//! Independent GPU manifest tests for PR #63 (`r19-macos-fixes`, reviewed by `s01-reviewer`).

use slime_gpu::{
    compile_gpu_module, BackendLimits, CompileOptions, GpuAddressSpace, GpuExpr, GpuFunction,
    GpuGlobalVar, GpuIoBinding, GpuModule, GpuParam, GpuReturn, GpuStage, GpuStmt, GpuType,
};

#[test]
fn multi_stage_mangled_entries_map_uniforms_and_metal_bindings_cleanly() {
    let mut m = GpuModule::new("r19_rev_multi_stage");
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
        name: "__pkg_alpha__vert".into(),
        params: vec![],
        ret: GpuReturn {
            ty: GpuType::vec4(),
            binding: Some(GpuIoBinding::Builtin(slime_gpu::GpuBuiltin::Position)),
        },
        stage: Some(GpuStage::Vertex),
        workgroup_size: None,
        body: vec![GpuStmt::Return(Some(GpuExpr::Global(frame)))],
    });
    m.add_function(GpuFunction {
        name: "__pkg_alpha__frag".into(),
        params: vec![GpuParam {
            name: "uv".into(),
            mutable: false,
            ty: GpuType::vec2(),
            binding: Some(GpuIoBinding::Location(0)),
        }],
        ret: GpuReturn {
            ty: GpuType::vec4(),
            binding: Some(GpuIoBinding::Location(0)),
        },
        stage: Some(GpuStage::Fragment),
        workgroup_size: None,
        body: vec![GpuStmt::Return(Some(GpuExpr::Global(frame)))],
    });
    let bundle = compile_gpu_module(&m, &BackendLimits::default(), &CompileOptions::default())
        .expect("multi-stage mangled shader compiles");
    assert_eq!(bundle.manifest.entry_points.len(), 2);
    let vert = &bundle.manifest.entry_points[0];
    let frag = &bundle.manifest.entry_points[1];
    assert_eq!(vert.source_name, "vert");
    assert_eq!(frag.source_name, "frag");
    assert_eq!(
        bundle.manifest.uniforms[0].entries,
        vec![vert.shader_name.clone(), frag.shader_name.clone()]
    );
    assert!(bundle
        .manifest
        .metal_bindings
        .iter()
        .any(|b| b.entry == vert.msl_name));
    assert!(bundle
        .manifest
        .metal_bindings
        .iter()
        .any(|b| b.entry == frag.msl_name));
}

#[test]
fn duplicate_unmangled_entry_names_across_packages_are_rejected() {
    let mut m = GpuModule::new("r19_rev_dup_entry");
    let frame = m.add_global(GpuGlobalVar {
        name: "frame".into(),
        group: 0,
        binding: 0,
        space: GpuAddressSpace::Uniform,
        ty: GpuType::vec4(),
        source_table: None,
        source_column: None,
    });
    for name in ["__pkg_a__shade", "__pkg_b__shade"] {
        m.add_function(GpuFunction {
            name: name.into(),
            params: vec![],
            ret: GpuReturn {
                ty: GpuType::vec4(),
                binding: Some(GpuIoBinding::Location(0)),
            },
            stage: Some(GpuStage::Fragment),
            workgroup_size: None,
            body: vec![GpuStmt::Return(Some(GpuExpr::Global(frame)))],
        });
    }
    let err = compile_gpu_module(&m, &BackendLimits::default(), &CompileOptions::default())
        .expect_err("duplicate unmangled entry names must fail validation");
    assert!(
        err.to_string().contains("duplicate shader entry point"),
        "unexpected error: {err}"
    );
}
