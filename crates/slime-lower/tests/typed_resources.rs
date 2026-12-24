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
