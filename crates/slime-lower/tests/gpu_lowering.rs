//! `@gpu` code must reach the shader whole: control flow, constants, casts and textures either
//! lower or produce an error, and never vanish.

use slime_gpu::{compile_gpu_module, BackendLimits, CompileOptions};
use slime_lower::compile_to_gpu;

fn wgsl(src: &str) -> String {
    let m = compile_to_gpu("t", src).unwrap_or_else(|d| {
        panic!("{}", d.iter().map(|d| d.message.clone()).collect::<Vec<_>>().join("\n"))
    });
    compile_gpu_module(&m, &BackendLimits::default(), &CompileOptions::default())
        .unwrap_or_else(|e| panic!("{e}"))
        .shaders
        .wgsl
}

fn errors(src: &str) -> String {
    match compile_to_gpu("t", src) {
        Ok(_) => panic!("expected an error"),
        Err(d) => d.iter().map(|d| d.message.clone()).collect::<Vec<_>>().join("\n"),
    }
}

/// Wraps `body` (statements then an `f32` tail) in a helper reached from a fragment entry point.
fn helper(body: &str) -> String {
    format!(
        "const COUNT: u32 = 5;\nconst TINT: f32 = -0.25;\n\
         fn h(x: f32, n: u32) -> f32 {{\n{body}\n}}\n\
         @gpu(fragment)\npub fn main(@location(0) uv: vec2) -> @location(0) vec4 {{\n\
         let v = h(uv.x, 3u32)\nvec4(v, v, v, 1.0)\n}}\n"
    )
}

#[test]
fn for_over_a_range_runs() {
    let w = wgsl(&helper("let mut s = 0.0\nfor i in 0u32..n { s += x * i.to_f32() }\ns"));
    assert!(w.contains("loop {") && w.contains("f32("), "{w}");
}

#[test]
fn loop_break_and_continue_survive() {
    let w = wgsl(&helper(
        "let mut i = 0u32\nloop {\ni += 1u32\nif i == 2u32 { continue }\nif i > n { break }\n}\ni.to_f32()",
    ));
    assert!(w.contains("break;") && w.contains("continue;"), "{w}");
}

#[test]
fn trailing_control_flow_in_a_block_survives() {
    let w = wgsl(&helper("let mut s = x\nif x > 0.5 {\nif n > 1u32 { s = 2.0 }\n}\ns"));
    assert!(w.matches("if ").count() >= 2 && w.contains('2'), "{w}");
}

#[test]
fn if_and_match_yield_values() {
    let w = wgsl(&helper(
        "let a = if x > 0.5 { x.sin() } else { 7.5 }\n\
         let b = match n { 0u32 => 1.5, 1u32 => 2.5, _ => 3.5 }\na + b",
    ));
    for want in ["sin(", "7.5", "1.5", "2.5", "3.5"] {
        assert!(w.contains(want), "missing {want} in {w}");
    }
}

#[test]
fn if_as_the_function_tail_returns_both_sides() {
    let w = wgsl(&helper("if x > 0.5 { 4.5 } else { 6.5 }"));
    assert!(w.contains("return 4.5") && w.contains("return 6.5"), "{w}");
}

#[test]
fn constants_are_not_zero() {
    let w = wgsl(&helper("TINT + COUNT.to_f32()"));
    assert!(w.contains("0.25") && w.contains("5u"), "{w}");
}

#[test]
fn vector_component_assignment_hits_the_right_component() {
    let w = wgsl(&helper("let mut v = vec3(x, x, x)\nv.z = 9.0\nv.z"));
    assert!(w.contains(".z = 9"), "{w}");
}

#[test]
fn entry_points_share_a_uniform_of_the_same_name() {
    let w = wgsl(
        "@copy\nstruct Frame { tint: vec4 }\n\
         fn shade(@uniform frame: Frame) -> vec4 { frame.tint }\n\
         @gpu(vertex)\npub fn vs(@location(0) p: vec3, @uniform frame: Frame) -> @builtin(position) vec4 {\n\
         vec4(p.x * frame.tint.x, p.y, p.z, 1.0)\n}\n\
         @gpu(fragment)\npub fn fs(@uniform frame: Frame) -> @location(0) vec4 { shade(frame) }\n",
    );
    assert_eq!(w.matches("var<uniform>").count(), 1, "{w}");
}

#[test]
fn textures_samplers_derivatives_and_discard_lower() {
    let w = wgsl(
        "const ALBEDO: u32 = 2;\n\
         fn gpu_tex(slot: u32, smp: u32, uv: vec2) -> vec4 { vec4(uv.x, uv.y, 0.0, 1.0) }\n\
         fn gpu_cube_lod(slot: u32, smp: u32, d: vec3, lod: f32) -> vec4 { vec4(d.x, d.y, d.z, lod) }\n\
         fn gpu_shadow(slot: u32, smp: u32, uv: vec2, z: f32) -> f32 { z }\n\
         fn gpu_fwidth(v: f32) -> f32 { v }\n\
         fn gpu_discard() { }\n\
         @gpu(fragment)\npub fn fs(@location(0) uv: vec2) -> @location(0) vec4 {\n\
         let c = gpu_tex(ALBEDO, 0u32, uv)\n\
         if c.w < 0.5 { gpu_discard() }\n\
         let e = gpu_cube_lod(4u32, 1u32, vec3(uv.x, uv.y, 1.0), 2.0)\n\
         let s = gpu_shadow(5u32, 2u32, uv, 0.5)\n\
         vec4(c.x * s, e.y, gpu_fwidth(uv.x), 1.0)\n}\n",
    );
    for want in [
        "@group(1) @binding(2)",
        "texture_2d<f32>",
        "texture_cube<f32>",
        "texture_depth_2d",
        "sampler_comparison",
        "textureSample(",
        "textureSampleLevel(",
        "textureSampleCompareLevel(",
        "fwidth(",
        "discard;",
    ] {
        assert!(w.contains(want), "missing {want} in {w}");
    }
}

#[test]
fn what_cannot_lower_is_an_error() {
    let e = errors(&helper("let v = [x, x]\nlet mut s = 0.0\nfor q in v { s += q }\ns"));
    assert!(e.contains("can't be used in `@gpu` code"), "{e}");
}

#[test]
fn an_intrinsic_whose_name_ends_in_a_digit_is_still_an_intrinsic() {
    let w = wgsl(&format!(
        "fn gpu_atan2(y: f32, x: f32) -> f32 {{ y }}\n{}",
        helper("gpu_atan2(x, 0.5)")
    ));
    assert!(w.contains("atan2("), "{w}");
}
