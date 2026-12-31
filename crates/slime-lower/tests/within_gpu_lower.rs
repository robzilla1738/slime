//! End-to-end `@within(ulps)` GPU lowering and `E_GPU_PRECISION_LOSS` boundary tests.

use slime_gpu::{compile_gpu_module, BackendLimits, CompileOptions};
use slime_lower::compile_to_gpu;

fn compile_wgsl(src: &str) -> String {
    let m = compile_to_gpu("t", src).unwrap_or_else(|d| {
        panic!("{}", d.iter().map(|d| d.message.clone()).collect::<Vec<_>>().join("\n"))
    });
    compile_gpu_module(&m, &BackendLimits::default(), &CompileOptions::default())
        .unwrap_or_else(|e| panic!("{e}"))
        .shaders
        .wgsl
}

fn compile_err(src: &str) -> String {
    match compile_to_gpu("t", src) {
        Ok(m) => match compile_gpu_module(&m, &BackendLimits::default(), &CompileOptions::default()) {
            Ok(_) => panic!("expected precision error"),
            Err(e) => format!("{:?}: {e}", e.code()),
        },
        Err(d) => d
            .iter()
            .map(|d| format!("{:?}: {}", d.code, d.message))
            .collect::<Vec<_>>()
            .join("\n"),
    }
}

#[test]
fn default_and_within_zero_emit_exact_while_within_four_emits_raw() {
    let exact_default = compile_wgsl(
        r#"
@gpu(fragment)
pub fn main(@location(0) x: f32) -> @location(0) f32 {
    sin(x)
}
"#,
    );
    assert!(exact_default.contains("slime_exact_sin("), "default must emit exact sin");

    let within_zero = compile_wgsl(
        r#"
@within(0)
@gpu(fragment)
pub fn main(@location(0) x: f32) -> @location(0) f32 {
    sin(x)
}
"#,
    );
    assert!(within_zero.contains("slime_exact_sin("), "@within(0) must emit exact sin");

    let within_four = compile_wgsl(
        r#"
@within(4)
fn h(x: f32) -> f32 { sin(x) }

@within(4)
@gpu(fragment)
pub fn main(@location(0) x: f32) -> @location(0) f32 {
    h(x)
}
"#,
    );
    assert!(!within_four.contains("slime_exact_"), "@within(4) must skip exact helpers");
    assert!(within_four.contains("sin("), "@within(4) must emit raw sin");
}

#[test]
fn enforces_precision_loss_boundaries_across_callers_and_storage() {
    let cases = [
        // Exact caller calling @within(4) helper.
        r#"
@within(4)
fn fast_h(x: f32) -> f32 { sin(x) }

@gpu(fragment)
pub fn main(@location(0) x: f32) -> @location(0) f32 {
    fast_h(x)
}
"#,
        // @within(0) caller calling @within(4) helper.
        r#"
@within(4)
fn fast_h(x: f32) -> f32 { sin(x) }

@within(0)
@gpu(fragment)
pub fn main(@location(0) x: f32) -> @location(0) f32 {
    fast_h(x)
}
"#,
        // @within(2) caller calling wider @within(4) helper.
        r#"
@within(4)
fn fast_h(x: f32) -> f32 { sin(x) }

@within(2)
@gpu(fragment)
pub fn main(@location(0) x: f32) -> @location(0) f32 {
    fast_h(x)
}
"#,
        // @within(4) entry writing to default Exact storage buffer.
        r#"
@within(4)
@gpu(compute)
@workgroup_size(1)
pub fn main(
    @binding(0, 0) @storage(read_write) out: [f32],
    @builtin(global_invocation_id) gid: vec3u,
) {
    out[gid.x] = sin(1.0f32)
}
"#,
    ];
    for src in cases {
        let err = compile_err(src);
        assert!(
            err.contains("E_GPU_PRECISION_LOSS"),
            "expected E_GPU_PRECISION_LOSS for:\n{src}\ngot: {err}"
        );
    }
}
