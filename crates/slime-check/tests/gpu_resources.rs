//! Shader resource typing, binding identity and stage reachability.
use slime_check::check_module;
use slime_diagnostics::{render_diagnostics_human, RenderConfig, SourceMap};
use slime_hir::{lower_module, ModuleId};
use slime_syntax::parse;

fn diagnostics(src: &str) -> String {
    let mut sources = SourceMap::new();
    let parsed = parse(sources.add_file("shader.slime", src), src);
    assert!(
        parsed.diagnostics.is_empty(),
        "{src}\n{:?}",
        parsed.diagnostics
    );
    let hir = lower_module(ModuleId(0), &parsed.module);
    let result = check_module(&hir);
    let mut all = hir.diagnostics.into_vec();
    all.extend(result.diagnostics.into_vec());
    render_diagnostics_human(&all, &sources, RenderConfig::default())
}

fn valid(src: &str) {
    let messages = diagnostics(src);
    assert!(messages.is_empty(), "{src}\n{messages}");
}

fn invalid(src: &str, expected: &str) {
    let messages = diagnostics(src);
    assert!(
        messages.contains(expected),
        "{src}\nexpected {expected}\n{messages}"
    );
}

#[test]
fn resource_parameters_survive_helper_calls_and_shared_bindings() {
    valid(
        r#"
fn read_color(t: texture2d<f32>, s: sampler, uv: vec2) -> vec4 { t.sample(s, uv) }
@gpu(fragment)
fn shade(@binding(0, 1) image: texture2d<f32>, @binding(0, 2) s: sampler,
         @binding(1, 1) cube: texturecube<f32>, @location(0) uv: vec2) -> vec4 {
    let c = read_color(image, s, uv)
    let b = cube.sample_level(s, vec3(uv, 1.0), 0.0)
    c + b + dpdx(c) + dpdy(b) + fwidth(c) + image.sample_grad(s, uv, dpdx(uv), dpdy(uv))
}
@gpu(vertex)
fn vert(@binding(0, 1) image: texture2d<f32>, @binding(0, 2) s: sampler) -> vec4 {
    image.sample_level(s, vec2(0.0, 0.0), 1.0) + image.load(vec2i(0, 1), 0)
}"#,
    );
    valid(
        r#"
@gpu(fragment)
fn shade(@binding(2, 0) z: depth_texture2d, @binding(2, 1) s: comparison_sampler) -> f32 {
    if true { discard() }
    z.compare(s, vec2(0.0, 1.0), 0.5) + z.load(vec2i(0, 1), 0)
}"#,
    );
}

#[test]
fn shader_operations_do_not_rewrite_user_functions() {
    valid("fn dpdx(x: i32) -> i32 { x + 1 } fn gpu_tex(y: i32) -> i32 { dpdx(y) }");
}

#[test]
fn validates_sampling_signatures() {
    for (tex, sampler, op, expected) in [
        (
            "texture2d<f32>",
            "comparison_sampler",
            "sample(s, vec2(0.0, 0.0))",
            "sampler",
        ),
        (
            "depth_texture2d",
            "sampler",
            "compare(s, vec2(0.0, 0.0), 0.5)",
            "comparison_sampler",
        ),
        (
            "texturecube<f32>",
            "sampler",
            "sample(s, vec2(0.0, 0.0))",
            "vec3",
        ),
        (
            "texturecube<f32>",
            "sampler",
            "load(vec2i(0, 1), 0)",
            "does not support",
        ),
        (
            "texture2d<f32>",
            "sampler",
            "sample_level(s, vec2(0.0, 0.0))",
            "expects 3",
        ),
        (
            "texture2d<f32>",
            "sampler",
            "load(vec2(0.0, 0.0), 0)",
            "vec2i",
        ),
        (
            "texture2d<i32>",
            "sampler",
            "sample(s, vec2(0.0, 0.0))",
            "supported type",
        ),
    ] {
        invalid(&format!("@gpu(fragment) fn f(@binding(0, 0) t: {tex}, @binding(0, 1) s: {sampler}) {{ let c = t.{op} }}"), expected);
    }
}

#[test]
fn checks_binding_scope_and_identity() {
    for (src, expected) in [
        ("@gpu(fragment) fn f(t: sampler) {}", "require `@binding"),
        ("@binding(0, 1) fn f() {}", "belongs on"),
        ("@gpu(fragment) fn f(@binding(0) t: sampler) {}", "two unsigned integers"),
        ("@gpu(fragment) fn f(@binding(4, 1) t: sampler) {}", "portable GPU"),
        ("@gpu(fragment) fn f(@binding(1, 1000) t: sampler) {}", "portable GPU"),
        ("@gpu(fragment) fn f(@binding(1, 0) @binding(2, 0) t: sampler) {}", "duplicate `@binding"),
        ("@gpu(fragment) fn f(@binding(0, 0) t: sampler, @uniform @binding(0, 0) x: f32) {}", "duplicate shader binding"),
        ("@gpu(fragment) fn f(@binding(1, 0) @uniform t: sampler) {}", "conflicting"),
        ("@gpu(fragment) fn f(@binding(1, 0) t: f32) {}", "requires an entry"),
        ("@gpu(fragment) fn f(@binding(1, 0) t: sampler) {} @gpu(vertex) fn g(@binding(2, 0) t: sampler) {}", "same type, access and binding"),
        ("@gpu(fragment) fn f(@uniform t: f32) {} @gpu(vertex) fn g(@binding(2, 0) @uniform t: f32) {}", "same type, access and binding"),
    ] { invalid(src, expected); }
}

#[test]
fn no_cpu_or_storage_representation() {
    invalid("struct Bad { t: sampler }", "direct shader parameter");
    invalid("fn f(v: [sampler]) {}", "direct shader parameter");
    invalid("fn f(t: sampler) {}", "CPU functions");
    invalid(
        "fn make() -> sampler { sampler() }",
        "direct shader parameter",
    );
    invalid(
        "@gpu(fragment) fn f(@binding(0, 0) t: sampler) { let copy = t }",
        "passed directly",
    );
    invalid(
        "@gpu(fragment) fn f(@binding(0, 0) t: sampler) { let x = t == t }",
        "passed directly",
    );
}

#[test]
fn fragment_effects_reach_every_caller() {
    for stage in ["compute", "vertex"] {
        invalid(
            &format!(
                r#"
fn sample_it(t: texture2d<f32>, s: sampler) -> vec4 {{ t.sample(s, vec2(0.0, 0.0)) }}
@gpu(fragment) fn a(@binding(0, 0) t: texture2d<f32>, @binding(0, 1) s: sampler) -> vec4 {{ sample_it(t, s) }}
@gpu({stage}) fn b(@binding(0, 0) t: texture2d<f32>, @binding(0, 1) s: sampler) {{ let color = sample_it(t, s) }}
"#
            ),
            "fragment shader",
        );
    }
    invalid(
        "fn inner() { discard() } fn mid() { inner() } @gpu(compute) fn f() { mid() }",
        "fragment shader",
    );
    invalid("fn cpu() -> f32 { dpdx(0.0) }", "fragment shader");
}

#[test]
fn rebinding_changes_definition_identity_and_reaching_stage_rechecks_helpers() {
    fn module(src: &str) -> slime_hir::HirModule {
        let file = SourceMap::new().add_file("shader.slime", src);
        let parsed = parse(file, src);
        assert!(parsed.diagnostics.is_empty());
        let hir = lower_module(ModuleId(0), &parsed.module);
        assert!(hir.diagnostics.is_empty());
        hir
    }
    let src =
        "fn helper() { discard() } @gpu(fragment) fn f(@binding(0, 1) t: sampler) { helper() }";
    let original = module(src);
    let rebound = module(&src.replace("0, 1", "0, 2"));
    assert_ne!(original.defs[1].hash, rebound.defs[1].hash);
    let old = check_module(&original);
    assert!(old.diagnostics.is_empty());
    let revised = module(&src.replace("fragment", "compute"));
    let id = original.symbols["helper"];
    let reused = [(
        id,
        original.fns[&id].node_ids.clone(),
        revised.fns[&id].node_ids.clone(),
    )];
    let updated = slime_check::check_module_incremental(&revised, &old, &reused);
    assert!(updated
        .diagnostics
        .into_vec()
        .iter()
        .any(|d| d.message.contains("fragment shader")));
}

#[test]
fn rejects_stage_overcommit_and_conflicting_access() {
    let bindings = (0..17)
        .map(|i| format!("@binding(0, {i}) s{i}: sampler"))
        .collect::<Vec<_>>()
        .join(", ");
    invalid(
        &format!("@gpu(fragment) fn f({bindings}) {{}}"),
        "16 samplers",
    );
    invalid(
        "@gpu(vertex) @gpu(fragment) fn f() { discard() }",
        "duplicate shader stage",
    );
    invalid("@gpu(compute) fn f(@storage(read) @binding(0, 1) buf: [u32]) {} @gpu(compute) fn g(@storage(read_write) @binding(0, 1) buf: [u32]) {}", "same type, access and binding");
    valid("@gpu(fragment) fn f(@uniform a: f32) {} @gpu(vertex) fn g(@uniform a: f32) {}");
}

#[test]
fn explicit_gradients_match_the_coordinate_dimensions_and_stage() {
    let src = "@gpu(fragment) fn f(@binding(1, 0) t: texturecube<f32>, @binding(1, 1) s: sampler) {
        let c = t.sample_grad(s, vec3(1.0), vec3(0.0), vec3(0.0))
    }";
    valid(src);
    invalid(&src.replace("fragment", "vertex"), "fragment shader");
    invalid(&src.replace("vec3(0.0)", "vec2(0.0)"), "expected `vec3`");
}
