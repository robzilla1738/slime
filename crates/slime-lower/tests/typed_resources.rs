//! Source-to-backend coverage for typed shader resource bindings.

use slime_gpu::{compile_gpu_module, BackendLimits, CompileOptions};
use slime_lower::compile_to_gpu;

#[test]
fn typed_resource_helper_reaches_every_backend_and_manifest() {
    let source = r#"
fn lookup(tex: texture2d<f32>, smp: sampler, uv: vec2) -> vec4 {
    tex.sample(smp, uv)
}
@gpu(fragment)
pub fn shade(@location(0) uv: vec2,
    @binding(1, 2) tex: texture2d<f32>,
    @binding(1, 3) smp: sampler) -> @location(0) vec4 {
    lookup(tex, smp, uv)
}
"#;
    let module = compile_to_gpu("typed_resource_helper", source)
        .unwrap_or_else(|ds| panic!("{ds:?}"));
    let bundle = compile_gpu_module(&module, &BackendLimits::default(), &CompileOptions::default())
        .expect("compile all shader targets");
    assert!(bundle.shaders.wgsl.contains("textureSample("));
    assert_eq!(bundle.manifest.resources.len(), 2);
    assert_eq!(bundle.manifest.entry_points[0].source_name, "shade");
    let shader_name = &bundle.manifest.entry_points[0].shader_name;
    assert_eq!(bundle.manifest.resources[0].entries, vec![shader_name.clone()]);
    assert_eq!(bundle.manifest.resources[1].entries, vec![shader_name.clone()]);
    assert!(bundle.shaders.wgsl.contains(&format!("fn {shader_name}(")),
        "entry {shader_name} missing from {}", bundle.shaders.wgsl);
}

#[test]
fn typed_sampling_modes_and_fragment_derivatives_compile() {
    let source = r#"
@gpu(fragment)
pub fn shade(@location(0) uv: vec2,
    @binding(1, 0) tex: texture2d<f32>,
    @binding(1, 1) smp: sampler,
    @binding(1, 2) depth: depth_texture2d,
    @binding(1, 3) cmp: comparison_sampler) -> @location(0) vec4 {
    let dx = dpdx(uv)
    let dy = dpdy(uv)
    let color = tex.sample_grad(smp, uv, dx, dy)
    let pixel = tex.load(vec2i(0i32, 0i32), 0i32)
    let shade = depth.compare(cmp, uv, 0.5)
    color + pixel * shade
}
"#;
    let module = compile_to_gpu("typed_sampling_modes", source)
        .unwrap_or_else(|ds| panic!("{ds:?}"));
    let bundle = compile_gpu_module(&module, &BackendLimits::default(), &CompileOptions::default())
        .expect("compile typed sampling modes");
    let wgsl = &bundle.shaders.wgsl;
    assert!(wgsl.contains("textureSampleGrad("), "{wgsl}");
    assert!(wgsl.contains("textureLoad("), "{wgsl}");
    assert!(wgsl.contains("textureSampleCompareLevel("), "{wgsl}");
}

#[test]
fn apex_vela_shaders_compile_with_typed_resources() {
    let source = include_str!("../../../apps/apex_vela/shade/src/lib.slime");
    let module = compile_to_gpu("apex_vela", source)
        .unwrap_or_else(|ds| panic!("{ds:?}"));
    let bundle = compile_gpu_module(&module, &BackendLimits::default(), &CompileOptions::default())
        .expect("Apex Vela shader targets");
    assert!(!bundle.manifest.resources.is_empty());
    assert!(bundle.shaders.wgsl.contains("textureSample"));
}

#[test]
fn vector_scalar_division_preserves_shader_type() {
    let source = r#"
@gpu(fragment)
pub fn shade() -> @location(0) vec4 {
    let c = vec3(2.0, 4.0, 6.0) / 2.0
    vec4(c.x, c.y, c.z, 1.0)
}
"#;
    let module = compile_to_gpu("vector_scalar_division", source)
        .unwrap_or_else(|ds| panic!("{ds:?}"));
    let bundle = compile_gpu_module(&module, &BackendLimits::default(), &CompileOptions::default())
        .expect("vector scalar operation reaches all shader backends");
    assert!(bundle.shaders.wgsl.contains("vec3<f32>(2"));
}

#[test]
fn value_if_inside_vector_constructor_keeps_branching() {
    let source = r#"
@gpu(fragment)
pub fn shade(@location(0) uv: vec2) -> @location(0) vec4 {
    let value = vec3(if uv.x > 0.0 { 1.0 } else { 2.0 }, 0.0, 0.0)
    vec4(value.x, value.y, value.z, 1.0)
}
"#;
    let module = compile_to_gpu("value_if", source)
        .unwrap_or_else(|ds| panic!("{ds:?}"));
    let bundle = compile_gpu_module(&module, &BackendLimits::default(), &CompileOptions::default())
        .expect("value-producing conditional reaches shader backends");
    assert!(bundle.shaders.wgsl.contains("if "));
}

#[test]
fn value_if_can_read_a_branch_local() {
    let source = r#"
@gpu(fragment)
pub fn shade(@location(0) uv: vec2) -> @location(0) vec4 {
    vec4(if uv.x > 0.0 { let c = uv * 2.0
        c.x } else { 0.0 }, 1.0, 1.0, 1.0)
}
"#;
    let module = compile_to_gpu("branch_local", source)
        .unwrap_or_else(|ds| panic!("{ds:?}"));
    compile_gpu_module(&module, &BackendLimits::default(), &CompileOptions::default())
        .expect("branch-local value is typed before its statements are emitted");
}

#[test]
fn logical_rhs_with_discard_is_short_circuited() {
    let source = r#"
fn tap(uv: vec2) -> bool {
    if uv.y < 0.0 { discard() }
    true
}
@gpu(fragment)
pub fn shade(@location(0) uv: vec2) -> @location(0) vec4 {
    if uv.x > 0.0 && tap(uv) { return vec4(1.0, 1.0, 1.0, 1.0) }
    vec4(0.0, 0.0, 0.0, 1.0)
}
"#;
    let module = compile_to_gpu("short_circuit", source)
        .unwrap_or_else(|ds| panic!("{ds:?}"));
    let bundle = compile_gpu_module(&module, &BackendLimits::default(), &CompileOptions::default())
        .expect("short-circuit helper reaches shader backends");
    let entry_body = bundle.shaders.wgsl.split("@fragment").nth(1).expect("fragment entry");
    let branch = entry_body.find("if ").expect("short-circuit branch");
    let helper = entry_body.find("tap(").expect("helper call");
    assert!(branch < helper, "{entry_body}");
}

#[test]
fn disjoint_entries_can_reuse_slots_but_helpers_cannot_introduce_aliases() {
    use slime_gpu::{validate_gpu_module, GpuExpr, GpuGlobalId, GpuStmt};
    let source = r#"
fn lookup(tex: texture2d<f32>, smp: sampler, uv: vec2) -> vec4 {
    tex.sample(smp, uv)
}
@gpu(fragment)
pub fn one(@location(0) uv: vec2, @binding(0, 0) scene: texture2d<f32>,
    @binding(1, 0) edge: sampler) -> @location(0) vec4 { scene.sample(edge, uv) }
@gpu(fragment)
pub fn two(@location(0) uv: vec2, @binding(0, 0) other: texture2d<f32>,
    @binding(1, 0) edge: sampler) -> @location(0) vec4 { lookup(other, edge, uv) }
"#;
    let mut module = compile_to_gpu("entry_slots", source).expect("independent fragment bindings");
    let bundle = compile_gpu_module(
        &module,
        &BackendLimits::default(),
        &CompileOptions::default(),
    )
    .expect("disjoint resource slots are legal in all targets");
    assert_eq!(bundle.shaders.wgsl.matches("@fragment").count(), 2);
    assert_eq!(bundle.shaders.msl_entry_names.len(), 2);
    assert_eq!(bundle.shaders.hlsl_entry_names.len(), 2);
    assert!(!bundle.shaders.spirv_words.is_empty());
    let names = |resource: &str| {
        &bundle
            .manifest
            .resources
            .iter()
            .find(|r| r.name == resource)
            .expect("resource in manifest")
            .entries
    };
    let entries = &bundle.manifest.entry_points;
    assert_eq!(names("scene"), &[entries[0].shader_name.clone()]);
    assert_eq!(names("other"), &[entries[1].shader_name.clone()]);
    assert_eq!(names("edge").len(), 2);
    assert_eq!(bundle.manifest.metal_bindings.len(), 4);

    // Direct IR consumers can bypass the source checker. Inject a helper read
    // of scene on the path that already uses other and require validation to fail.
    let scene = GpuGlobalId(
        module
            .globals
            .iter()
            .position(|g| g.name == "scene")
            .expect("scene texture") as u32,
    );
    let helper = module
        .functions
        .iter()
        .position(|f| f.stage.is_none())
        .expect("lookup helper");
    module.functions[helper]
        .body
        .insert(0, GpuStmt::Expr(GpuExpr::Global(scene)));
    let err = validate_gpu_module(&module, &BackendLimits::default())
        .expect_err("overlapping helper resource");
    assert!(
        err.message.contains("duplicate @group(0) @binding(0)"),
        "{err:?}"
    );
    let other = GpuGlobalId(
        module
            .globals
            .iter()
            .position(|g| g.name == "other")
            .expect("other texture") as u32,
    );
    assert_eq!(err.span, module.global_span(other));
    assert!(err.span.is_some());
}

#[test]
fn reused_buffer_slots_preserve_per_entry_layouts() {
    let source = r#"
@gpu(fragment)
fn narrow(@uniform @binding(0, 2) scalar: f32) -> @location(0) vec4 {
    vec4(scalar, scalar, scalar, 1.0)
}
@gpu(fragment)
fn wide(@uniform @binding(0, 2) tint: vec4) -> @location(0) vec4 { tint }
"#;
    let module = compile_to_gpu("buffer_slots", source).expect("two uniform layouts");
    let bundle = compile_gpu_module(
        &module,
        &BackendLimits::default(),
        &CompileOptions::default(),
    )
    .expect("entry-local buffer layouts");
    assert!(bundle.buffer_layout(0, 2).is_err());
    let narrow = bundle
        .buffer_layout_for_entry("narrow", 0, 2)
        .expect("scalar layout");
    let wide = bundle
        .buffer_layout_for_entry("wide", 0, 2)
        .expect("vector layout");
    assert_eq!(narrow.live_ranges.len(), 1);
    assert_eq!(narrow.live_ranges[0], 0..4);
    assert_eq!(wide.live_ranges.len(), 1);
    assert_eq!(wide.live_ranges[0], 0..16);
    assert!(bundle.buffer_layout_for_entry("missing", 0, 2).is_err());
    for (buffer, entry) in bundle
        .manifest
        .uniforms
        .iter()
        .zip(&bundle.manifest.entry_points)
    {
        assert_eq!(buffer.entries, vec![entry.shader_name.clone()]);
    }
}

fn assert_divergent_span(source: &str, operation: &str) {
    let errors = compile_to_gpu("derivatives", source).expect_err("divergent derivative");
    let error = errors
        .iter()
        .find(|d| d.code.map(|c| c.0) == Some("E_GPU_DIVERGENT_DERIVATIVE"))
        .unwrap_or_else(|| panic!("expected divergent derivative in {errors:?}"));
    let span = error.primary_span().expect("operation source span");
    let start = source.rfind(operation).expect("operation in source");
    assert_eq!(span.start as usize, start);
    assert_eq!(span.end as usize, start + operation.len());
    assert!(!error.helps.is_empty());
}

#[test]
fn divergent_sample_and_derivative_spans_select_the_offending_call() {
    let source = r#"
@gpu(fragment)
pub fn shade(@location(0) uv: vec2, @binding(0, 0) scene: texture2d<f32>,
    @binding(1, 0) edge: sampler) -> @location(0) vec4 {
    let mut c = scene.sample(edge, uv)
    if uv.y > 0.5 {
        c = scene.sample(edge, uv)
    }
    c
}
"#;
    assert_divergent_span(source, "scene.sample(edge, uv)");
    for op in ["dpdx(uv.x)", "dpdy(uv.y)", "fwidth(uv.x)"] {
        let derivative = source.replace(
            "c = scene.sample(edge, uv)",
            &format!("c = vec4({op}, 0.0, 0.0, 1.0)"),
        );
        assert_divergent_span(&derivative, op);
    }
}

#[test]
fn helper_derivative_span_depends_on_which_argument_diverges() {
    let source = r#"
fn gradient(a: f32, b: f32) -> f32 {
    let mut x = dpdx(a)
    if a > 0.5 { x = dpdy(b) }
    if b > 0.5 { x = fwidth(b) }
    x
}
@gpu(fragment)
fn shade(@location(0) uv: vec2) -> @location(0) vec4 {
    vec4(gradient(0.0, uv.y), 0.0, 0.0, 1.0)
}
"#;
    assert_divergent_span(source, "fwidth(b)");
    assert_divergent_span(&source.replace("0.0, uv.y", "uv.x, 0.0"), "dpdy(b)");
}
