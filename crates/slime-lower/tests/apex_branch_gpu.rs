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
    assert!(w.contains("if ") && w.contains("4.5f") && w.contains("6.5f") && w.contains("return "), "{w}");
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
fn resource_names_with_incompatible_types_are_rejected() {
    let e = errors("@gpu(vertex) pub fn vs(@uniform frame: f32) -> @builtin(position) vec4 { vec4(frame, 0.0, 0.0, 1.0) }\n@gpu(fragment) pub fn fs(@uniform frame: vec4) -> @location(0) vec4 { frame }");
    assert!(e.contains("resource name is reused with an incompatible type"), "{e}");
}

#[test]
fn what_cannot_lower_is_an_error() {
    let e = errors(&helper("let v = [x, x]\nlet mut s = 0.0\nfor q in v { s += q }\ns"));
    assert!(e.contains("cannot compile shader"), "{e}");
}
