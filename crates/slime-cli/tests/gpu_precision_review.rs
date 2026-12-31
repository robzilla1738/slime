//! Ensure shader precision changes stay local to a single compilation.

use slime_gpu::{compile_gpu_module, BackendLimits, CompileOptions};
use slime_lower::compile_to_gpu;
use slime_vm::gpu_oracle::{run_fragment, OracleValue};
use spirv::{GLOp, Op};

#[test]
fn explicit_zero_tolerance_preserves_default_math_after_a_relaxed_compile() {
    let source = r#"
@gpu(fragment)
pub fn levels(@location(0) v: vec4) -> @location(0) vec4 { log2(v) }
"#;
    let module = compile_to_gpu("levels", source).expect("lower shader");
    let compile = |opts| {
        compile_gpu_module(&module, &BackendLimits::default(), &opts)
            .expect("emit all shader backends")
            .shaders
    };
    let default = compile(CompileOptions::default());
    let native = compile(CompileOptions::default().with_within_ulps(1));
    let zero = compile(CompileOptions::default().with_within_ulps(0));
    assert_eq!(zero.spirv_words, default.spirv_words);
    assert_ne!(zero.spirv_words, native.spirv_words);
    assert!(!zero.wgsl.contains("log2("));
    assert!(native.wgsl.contains("log2("));

    let values = run_fragment(
        &module,
        "levels",
        vec![OracleValue::vec_f32(&[0.25, 1.0, 8.0, 0.5])],
        &Default::default(),
    )
    .expect("evaluate fragment");
    assert_eq!(values, Some(OracleValue::vec_f32(&[-2.0, 0.0, 3.0, -1.0])));
}

#[test]
fn default_math_keeps_interpolation_instructions_alongside_exact_log2() {
    let source = r#"
@gpu(fragment)
pub fn fade(@location(0) c: vec4) -> @location(0) vec4 {
    vec4(mix(c.x, log2(c.y), smoothstep(0.0, 1.0, c.z)))
}
"#;
    let module = compile_to_gpu("fade", source).expect("lower shader");
    let bundle = compile_gpu_module(
        &module,
        &BackendLimits::default(),
        &CompileOptions::default(),
    )
    .expect("emit shader");
    let mut words = &bundle.shaders.spirv_words[5..];
    let mut ops = Vec::new();
    while let Some(&header) = words.first() {
        let len = (header >> 16) as usize;
        assert_ne!(len, 0, "empty SPIR-V instruction");
        let (instruction, rest) = words.split_at(len);
        if header & 0xffff == Op::ExtInst as u32 {
            ops.push(instruction[4]);
        }
        words = rest;
    }
    assert!(ops.contains(&(GLOp::FMix as u32)));
    assert!(ops.contains(&(GLOp::SmoothStep as u32)));
    assert!(!ops.contains(&(GLOp::Log2 as u32)));
}
