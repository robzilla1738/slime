//! Check the emitted code as well as the structured shader IR.
use slime_gpu::{compile_gpu_module, BackendLimits, CompileOptions};
use slime_lower::compile_to_gpu;

#[test]
fn range_shader_keeps_loops_and_real_buffer_bindings() {
    let src = include_str!("../../slime-cli/tests/fixtures/range_gpu.slime");
    let module = compile_to_gpu("range_gpu", src).expect("GPU lowering");
    let bundle = compile_gpu_module(
        &module,
        &BackendLimits::default(),
        &CompileOptions::default(),
    )
    .expect("shader validation");
    let shaders = bundle.shaders;
    assert_eq!(shaders.wgsl.matches("loop {").count(), 2);
    assert_eq!(shaders.wgsl.matches("continuing {").count(), 2);
    assert!(shaders.wgsl.contains("continue;"));
    assert!(shaders.msl.contains("[[buffer(0)]]"));
    assert!(shaders.msl.contains("[[buffer(30)]]"));
    assert!(!shaders.msl.contains("fake"));

    #[cfg(target_os = "macos")]
    {
        let file = std::env::temp_dir().join(format!("slime-range-{}.msl", std::process::id()));
        std::fs::write(&file, &shaders.msl).expect("write shader");
        let status = std::process::Command::new("swift")
            .arg(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../tools/slimefall/metal.swift"
            ))
            .arg(file)
            .status()
            .expect("run Metal probe");
        assert!(status.success());
    }
}

#[test]
fn unsupported_shader_operations_are_located() {
    let src = r#"
@gpu(fragment)
fn tint() -> @location(0) vec4 {
    let red = match 2u32 { 0u32..=1u32 => 0.0, _ => 1.0 }
    vec4(red, 0.0, 0.0, 1.0)
}
"#;
    let errors =
        compile_to_gpu("bad_shader", src).expect_err("unsupported match must not become zero");
    assert!(
        errors
            .iter()
            .any(|d| d.code.as_ref().map(|c| c.0) == Some("E0529") && !d.labels.is_empty()),
        "{errors:?}"
    );
}

#[test]
fn equality_branches_emit_named_predicates_for_strict_hlsl() {
    let src = include_str!("../../../tools/slimefall/shaders/20_break_in_if.slime");
    let module = compile_to_gpu("conditional_break", src).expect("GPU lowering");
    let bundle = compile_gpu_module(
        &module,
        &BackendLimits::default(),
        &CompileOptions::default(),
    )
    .expect("shader validation");
    let hlsl = bundle.shaders.hlsl;
    assert!(hlsl.contains(" == 2u"), "{hlsl}");
    assert!(hlsl.contains("if (predicate_"), "{hlsl}");
}

#[test]
fn divergent_barrier_diagnostic_points_to_barrier_call_site() {
    for call in ["Gpu.workgroup_barrier()", "Gpu.storage_barrier()"] {
        let src = format!(
            "@gpu(compute)\n\
@workgroup_size(64)\n\
fn bad_barrier(\n\
    @builtin(local_invocation_id) lid: vec3u,\n\
    @storage(read_write) out: gpu_buf<f32>,\n\
) {{\n\
    @workgroup_var var tile: [f32; 64]\n\
    let li = lid.x\n\
    if li < 32u32 {{\n\
        tile[li] = 1.0f32\n\
        {call}\n\
    }}\n\
    out[li] = tile[li]\n\
}}\n"
        );
        let diags = compile_to_gpu("bad_barrier", &src).expect_err("must reject divergent barrier");
        let diag = diags
            .iter()
            .find(|d| d.code.map(|c| c.as_str()) == Some("E_GPU_DIVERGENT_BARRIER"))
            .unwrap_or_else(|| panic!("expected E_GPU_DIVERGENT_BARRIER for {call}, got {diags:?}"));
        let primary = diag.labels.first().expect("primary label");
        let call_start = src.find(call).expect("call in src") as u32;
        let call_end = call_start + call.len() as u32;
        assert_eq!(
            (primary.span.start, primary.span.end),
            (call_start, call_end),
            "{call}: expected exact barrier call-site span, got {:?}",
            &src[primary.span.start as usize..primary.span.end as usize]
        );
        assert!(src[..primary.span.start as usize].lines().count() > 5);
    }

    // Divergent helper barrier also carries the barrier's exact GpuSpan through uniformity analysis.
    let helper_span = slime_gpu::GpuSpan { file: 3, start: 42, end: 65 };
    let mut gmod = slime_gpu::GpuModule::new("helper_barrier_span");
    let hid = gmod.add_function(slime_gpu::GpuFunction {
        name: "sync_step".into(),
        params: Vec::new(),
        ret: slime_gpu::GpuReturn { ty: slime_gpu::GpuType::Unit, binding: None },
        stage: None,
        workgroup_size: None,
        body: vec![slime_gpu::GpuStmt::barrier_at(slime_gpu::GpuBarrier::WorkGroup, helper_span)],
    });
    gmod.add_function(slime_gpu::GpuFunction {
        name: "entry".into(),
        params: vec![slime_gpu::GpuParam {
            name: "lid".into(),
            ty: slime_gpu::GpuType::vec3u(),
            binding: Some(slime_gpu::GpuIoBinding::Builtin(slime_gpu::GpuBuiltin::LocalInvocationId)),
            mutable: false,
        }],
        ret: slime_gpu::GpuReturn { ty: slime_gpu::GpuType::Unit, binding: None },
        stage: Some(slime_gpu::GpuStage::Compute),
        workgroup_size: Some([64, 1, 1]),
        body: vec![slime_gpu::GpuStmt::If {
            cond: slime_gpu::GpuExpr::Binary {
                op: slime_gpu::GpuBinaryOp::Lt,
                lhs: Box::new(slime_gpu::GpuExpr::Swizzle {
                    base: Box::new(slime_gpu::GpuExpr::Param(0)),
                    components: vec![0],
                }),
                rhs: Box::new(slime_gpu::GpuExpr::Literal(slime_gpu::GpuLiteral::U32(32))),
            },
            then_body: vec![slime_gpu::GpuStmt::Expr(slime_gpu::GpuExpr::Call {
                func: hid,
                args: Vec::new(),
            })],
            else_body: Vec::new(),
        }],
    });
    let err = slime_gpu::validate_barrier_uniformity(&gmod).expect_err("must reject");
    assert_eq!(err.code(), Some("E_GPU_DIVERGENT_BARRIER"));
    assert_eq!(err.span, Some(helper_span));
}
