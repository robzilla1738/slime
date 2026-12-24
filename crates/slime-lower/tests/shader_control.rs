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
