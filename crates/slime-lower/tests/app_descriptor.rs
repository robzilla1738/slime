//! Tests for Ticket 04 (`AppDescriptor`) and §13 (`BuildProfile::Release` invariant).

use slime_lower::{
    compile_source, generate_app_descriptor, lower_to_gpu, lower_to_interop,
    lower_to_mir_with_profile, validate_against_wasm_exports, BuildProfile,
    APP_DESCRIPTOR_ABI_VERSION,
};
use slime_mir::verify_all;

const SAMPLE_APP: &str = r#"
@copy
pub struct Spark {
    pub pos: vec2,
    pub vel: vec2,
    pub color: vec4,
}

@copy
struct SparkOut {
    @builtin(position) clip_pos: vec4,
    @location(0) color: vec4,
}

@gpu(vertex)
fn spark_vert(@builtin(vertex_index) vi: u32, p: Spark) -> SparkOut {
    let _ = vi
    SparkOut { clip_pos: vec4(p.pos, 0.0, 1.0), color: p.color }
}

@gpu(fragment)
fn spark_frag(inp: SparkOut) -> @location(0) vec4 {
    inp.color
}

@export("slime_app_init")
pub fn init_app() -> i32 { 1 }

@export("slime_app_step")
pub fn step_app(input_bits: u32, dt: f32) -> i32 {
    let _ = input_bits
    let _ = dt
    0
}

@export("slime_app_dispose")
pub fn dispose_app() {}

@export("slime_app_score")
pub fn get_score() -> u32 { 42u32 }

@export("slime_app_render_ptr")
pub fn get_render_ptr() -> u32 { 0u32 }

@export("slime_app_render_count")
pub fn get_render_count() -> u32 { 0u32 }

@export("slime_app_helper")
pub fn parameterized_helper(x: i32) -> i32 { x + 1 }

test "dev only test excluded from release" {
    assert init_app() == 1
}
"#;

#[test]
fn app_descriptor_generates_json_and_validates_wasm_exports() {
    let (hir, check) = compile_source(SAMPLE_APP).expect("compile sample app");
    let gpu = lower_to_gpu("sample_app", &hir, &check).expect("lower gpu");
    let interop = lower_to_interop("sample_app", &hir, &check).expect("lower interop");
    let desc = generate_app_descriptor(
        "sample_app",
        &hir,
        &check,
        Some(&gpu),
        &interop,
        BuildProfile::Release,
    )
    .expect("generate descriptor");

    assert_eq!(desc.abi_version, APP_DESCRIPTOR_ABI_VERSION);
    assert_eq!(desc.profile, BuildProfile::Release);
    assert_eq!(desc.init_export, "slime_app_init");
    assert_eq!(desc.step_export, "slime_app_step");
    assert_eq!(desc.dispose_export, "slime_app_dispose");
    assert_eq!(desc.render_buffer_export.as_deref(), Some("slime_app_render_ptr"));
    assert_eq!(desc.render_count_export.as_deref(), Some("slime_app_render_count"));
    assert_eq!(desc.vertex_shader_entry.as_deref(), Some("spark_vert"));
    assert_eq!(desc.fragment_shader_entry.as_deref(), Some("spark_frag"));
    assert!(desc.observe_exports.iter().any(|o| o.export_symbol == "slime_app_score"));
    assert!(
        desc.observe_exports.iter().all(|o| o.export_symbol != "slime_app_helper"),
        "parameterized scalar exports must not appear in zero-arg observe_exports"
    );
    assert!(desc.soa_columns.iter().any(|c| c.column_name == "vel" && !c.active));
    assert!(desc.soa_columns.iter().any(|c| c.column_name == "pos" && c.active));

    let json = desc.to_json();
    assert!(json.contains("\"abi_version\":1"));
    assert!(json.contains("\"profile\":\"release\""));
    assert!(json.contains("\"step_export\":\"slime_app_step\""));
    assert!(json.contains("\"vertex_shader_entry\":\"spark_vert\""));

    let full_exports: Vec<String> = desc
        .required_exports()
        .into_iter()
        .map(str::to_owned)
        .collect();
    assert!(validate_against_wasm_exports(&desc, &full_exports).is_ok());

    let missing_step: Vec<String> = full_exports
        .into_iter()
        .filter(|e| e != "slime_app_step")
        .collect();
    let errs = validate_against_wasm_exports(&desc, &missing_step)
        .expect_err("missing step export must fail loudly");
    assert!(errs.iter().any(|e| e.contains("slime_app_step")));
}

#[test]
fn app_descriptor_rejects_missing_and_ambiguous_roots() {
    let missing_src = r#"
@export("slime_app_init")
pub fn init_only() -> i32 { 0 }
"#;
    let (hir, check) = compile_source(missing_src).expect("compile");
    let interop = lower_to_interop("missing", &hir, &check).expect("interop");
    let errs = generate_app_descriptor("missing", &hir, &check, None, &interop, BuildProfile::Dev)
        .expect_err("must reject missing step & dispose");
    assert!(errs.iter().any(|d| d.message.contains("step")));
    assert!(errs.iter().any(|d| d.message.contains("dispose")));

    let ambig_src = r#"
@export("slime_app_init")
pub fn init_a() -> i32 { 0 }
@export("init")
pub fn init_b() -> i32 { 1 }
@export("slime_app_step")
pub fn step_a() {}
@export("slime_app_dispose")
pub fn dispose_a() {}
"#;
    let (hir2, check2) = compile_source(ambig_src).expect("compile ambig");
    let interop2 = lower_to_interop("ambig", &hir2, &check2).expect("interop ambig");
    let errs2 = generate_app_descriptor("ambig", &hir2, &check2, None, &interop2, BuildProfile::Dev)
        .expect_err("must reject ambiguous init exports");
    assert!(errs2.iter().any(|d| d.message.contains("ambiguous")));
}

#[test]
fn release_profile_strips_tests_and_rejects_dev_replay_api() {
    let (hir, check) = compile_source(SAMPLE_APP).expect("compile sample");
    let mut rel_mir = lower_to_mir_with_profile("sample_app", &hir, &check, BuildProfile::Release)
        .expect("release lower");
    verify_all(&mut rel_mir).expect("verify release mir");
    assert!(
        rel_mir.functions.iter().all(|f| !f.name.starts_with("__test_")),
        "release build must exclude all test blocks"
    );

    let mut dev_mir = lower_to_mir_with_profile("sample_app", &hir, &check, BuildProfile::Dev)
        .expect("dev lower");
    verify_all(&mut dev_mir).expect("verify dev mir");
    assert!(
        dev_mir.functions.iter().any(|f| f.name.starts_with("__test_")),
        "dev build must include test blocks"
    );

    let replay_src = r#"
@copy
pub struct Input { pub ok: bool }

pub fn dev_helper() -> Tape<Input> {
    Tape.generate(4, |tick| Input { ok: tick == 0u32 })
}
"#;
    let (rhir, rcheck) = compile_source(replay_src).expect("compile replay_src");
    let errs = lower_to_mir_with_profile("bad_rel", &rhir, &rcheck, BuildProfile::Release)
        .expect_err("release build must reject dev-only Replay API");
    assert!(errs.iter().any(|d| d.code.as_ref().is_some_and(|c| c.0 == "E0590")));
    assert!(errs.iter().any(|d| d.message.contains("dev_helper")));
}
