//! Step 2 proof tests for G01: capture baseline passing control and failing cases
//! before implementing typed compute graph and MIR-to-GPU kernel lowering.

use slime_gpu::{compile_gpu_module, BackendLimits, CompileOptions};
use slime_lower::{compile_source, compile_to_gpu, compile_to_mir};
use slime_mir::check_gpu;

#[test]
fn baseline_control_simple_f32_pointwise_compiles() {
    let src = r#"
@cpu_gpu
fn lerp_point(a: f32, b: f32, @uniform t: f32) -> f32 {
    a + (b - a) * t
}
"#;
    let gpu = compile_to_gpu("lerp_control", src).expect("control lowers to gpu");
    let bundle = compile_gpu_module(&gpu, &BackendLimits::default(), &CompileOptions::default())
        .expect("control emits all 4 shader backends");
    assert!(bundle.shaders.wgsl.contains("fn lerp_point_element("));
    assert!(bundle.shaders.msl.contains("kernel void"));
    assert!(!bundle.shaders.spirv_words.is_empty());
    assert!(!bundle.shaders.hlsl.is_empty());
}

#[test]
fn baseline_proof_std_pure_functions_fail_current_hir_gpu_lowerer() {
    let cases = [
        (
            "math_mat4_from_cols",
            include_str!("../../../std/math.slime"),
            r#"
@cpu_gpu
fn k_ortho(x: f32) -> mat4 {
    mat4_ortho(0.0, x, 0.0, 1.0, -1.0, 1.0)
}
"#,
        ),
        (
            "color_hsv_to_rgba",
            include_str!("../../../std/color.slime"),
            r#"
@cpu_gpu
fn k_hsv(h: f32) -> vec4 {
    hsv_to_rgba(Hsva { h, s: 1.0, v: 1.0, a: 1.0 }).to_vec4()
}
"#,
        ),
        (
            "rand_u64_emulation",
            include_str!("../../../std/rand.slime"),
            r#"
@cpu_gpu
fn k_rand64(seed: u32) -> u64 {
    let mut r = Rng.seed(seed)
    r.next_u64()
}
"#,
        ),
        (
            "wire_zigzag_i64_u64",
            r#"
@cpu_gpu
fn k_zigzag(v: i64) -> u64 {
    ((v << 1u32) ^ (v >> 63u32)).to_u64()
}
"#,
            "",
        ),
        (
            "option_enum_and_closure",
            r#"
@cpu_gpu
fn k_opt(x: i32) -> i32 {
    let o: Option<i32> = if x > 0 { Some(x) } else { None }
    match o.map(|v| v * 2) {
        Some(v) => v,
        None => 0,
    }
}
"#,
            "",
        ),
        (
            "render_enum_u16_array",
            include_str!("../../../std/render.slime"),
            r#"
@cpu_gpu
fn k_batch(layer: u16) -> u32 {
    let mut b = SpriteBatch16.new()
    let c = DrawCmd {
        kind: .Sprite,
        layer,
        texture_id: 1u16,
        rect: vec4(0.0, 0.0, 1.0, 1.0),
        uv: vec4(0.0, 0.0, 1.0, 1.0),
        color: vec4(1.0, 1.0, 1.0, 1.0),
        radius: 0.0,
    }
    let _ = b.try_push(c)
    b.count_texture_switches()
}
"#,
        ),
    ];

    let mut failed = Vec::new();
    for (name, std_src, wrapper) in cases {
        let full = format!("{std_src}\n{wrapper}");
        let res = compile_to_gpu(name, &full);
        if let Err(diags) = res {
            failed.push((name, diags.iter().map(|d| d.message.clone()).collect::<Vec<_>>()));
        }
    }
    assert!(
        !failed.is_empty(),
        "expected baseline HIR GPU lowerer to reject pure std/normal Slime cases"
    );
    for (name, msgs) in &failed {
        eprintln!("baseline gap [{name}]: {msgs:?}");
    }

    // Confirm legacy strict MIR GPU validation rejects i64 with missing_feature=native_i64
    // (while portable_emulated_64 accepts it via vec2<u32> emulation).
    let mir_src = r#"
fn k_i64_check(x: i64) -> i64 {
    x + 1i64
}
"#;
    let (_, check) = compile_source(mir_src).expect("source checks");
    let _ = check;
    let mut mir = compile_to_mir("mir_gpu_gap", mir_src).expect("lowers to mir");
    let fid = mir
        .functions
        .iter()
        .find(|f| f.name == "k_i64_check")
        .expect("k_i64_check")
        .id;
    mir.functions[fid.index()].gpu_stage = Some(slime_mir::GpuStage::Compute);
    let mir_err = check_gpu(&mir).expect_err("legacy check_gpu rejects i64");
    assert!(
        mir_err
            .iter()
            .any(|d| d.code == "E_GPU_ILLEGAL_TYPE" && d.notes.iter().any(|n| n == "missing_feature=native_i64")),
        "{mir_err:?}"
    );
    slime_mir::passes::gpu::check_gpu_roots_for_target(
        &mir,
        &[(fid, slime_mir::GpuStage::Compute)],
        slime_mir::passes::gpu::GpuTargetProfile::portable_emulated_64(),
    )
    .expect("portable emulated 64-bit profile accepts i64");
}
