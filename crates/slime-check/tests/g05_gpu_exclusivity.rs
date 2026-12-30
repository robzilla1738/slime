//! G05 static GPU buffer exclusivity & lifecycle checks.

use slime_check::{check_module, CheckResult};
use slime_diagnostics::SourceMap;
use slime_hir::{lower_module, ModuleId};
use slime_syntax::parse;

fn check_src(src: &str) -> CheckResult {
    let mut sources = SourceMap::new();
    let parsed = parse(sources.add_file("g05.slime", src), src);
    assert!(
        parsed.diagnostics.is_empty(),
        "parse errors:\n{:?}",
        parsed.diagnostics
    );
    let hir = lower_module(ModuleId(0), &parsed.module);
    assert!(
        hir.diagnostics.is_empty(),
        "hir errors:\n{:?}",
        hir.diagnostics
    );
    check_module(&hir)
}

fn codes(res: &CheckResult) -> Vec<String> {
    res.diagnostics
        .clone()
        .into_vec()
        .into_iter()
        .filter_map(|d| d.code.map(|c| c.as_str().to_owned()))
        .collect()
}

#[test]
fn passing_control_disjoint_columns_and_ordered_dispatches() {
    let src = r#"
@copy
struct Particle {
    pos: vec2,
    vel: vec2,
}

@gpu(compute)
@workgroup_size(64)
fn step_cols(
    @builtin(global_invocation_id) gid: vec3u,
    @storage(read) vel: gpu_columns<vec2>,
    @storage(read_write) pos: gpu_columns<vec2>,
) {
    let i = gid.x
    pos[i] = pos[i] + vel[i]
}

fn run_ok(cols: columns<Particle>) uses { Gpu } {
    let pv = cols.project(vel)
    Gpu.dispatch(step_cols, [1u32, 1u32, 1u32], pv, cols.project(pos))
    Gpu.dispatch(step_cols, [1u32, 1u32, 1u32], cols.project(pos), cols.project(vel))
}
"#;
    let res = check_src(src);
    assert!(
        !res.diagnostics.has_errors(),
        "expected clean check, got {:?}",
        codes(&res)
    );
    assert_eq!(res.gpu_dispatches.len(), 1);
    assert_eq!(res.gpu_dispatches[0].plans.len(), 2);
}

#[test]
fn host_write_before_completion_fails() {
    let src = r#"
@gpu(compute)
@workgroup_size(64)
fn fill_buf(
    @builtin(global_invocation_id) gid: vec3u,
    @storage(read_write) dst: gpu_buf<f32>,
) {
    dst[gid.x] = 1.0f32
}

fn write_while_in_flight(mut buf: gpu_buf<f32>) uses { Gpu } {
    Gpu.dispatch(fill_buf, [1u32, 1u32, 1u32], buf)
    buf[0] = 2.0f32
}
"#;
    let res = check_src(src);
    assert!(
        codes(&res).iter().any(|c| c == "E_GPU_IN_FLIGHT"),
        "expected E_GPU_IN_FLIGHT for CPU write after dispatch before completion, got {:?}",
        res.diagnostics.clone().into_vec()
    );
}

#[test]
fn aliased_projection_binding_via_local_fails() {
    let src = r#"
@copy
struct Particle {
    pos: vec2,
    vel: vec2,
}

@gpu(compute)
@workgroup_size(64)
fn step_cols(
    @builtin(global_invocation_id) gid: vec3u,
    @storage(read) vel: gpu_columns<vec2>,
    @storage(read_write) pos: gpu_columns<vec2>,
) {
    let i = gid.x
    pos[i] = pos[i] + vel[i]
}

fn run_aliased_local(cols: columns<Particle>) uses { Gpu } {
    let p = cols.project(pos)
    Gpu.dispatch(step_cols, [1u32, 1u32, 1u32], p, cols.project(pos))
}
"#;
    let res = check_src(src);
    assert!(
        codes(&res).iter().any(|c| c == "E_GPU_BINDING_ALIAS"),
        "expected E_GPU_BINDING_ALIAS through local alias `p`, got {:?}",
        res.diagnostics.clone().into_vec()
    );
}

#[test]
fn uniform_before_storage_does_not_hide_alias() {
    let src = r#"
@gpu(compute)
@workgroup_size(64)
fn scale_copy(
    @builtin(global_invocation_id) gid: vec3u,
    @uniform factor: f32,
    @storage(read) src: gpu_buf<f32>,
    @storage(read_write) dst: gpu_buf<f32>,
) {
    let i = gid.x
    dst[i] = src[i] * factor
}

fn run_shifted(buf: gpu_buf<f32>) uses { Gpu } {
    Gpu.dispatch(scale_copy, [1u32, 1u32, 1u32], 2.0f32, buf, buf)
}
"#;
    let res = check_src(src);
    assert!(
        codes(&res).iter().any(|c| c == "E_GPU_BINDING_ALIAS"),
        "expected E_GPU_BINDING_ALIAS when @uniform precedes @storage params, got {:?}",
        res.diagnostics.clone().into_vec()
    );
}

#[test]
fn disjoint_if_else_branches_do_not_bleed_hazards() {
    let src = r#"
@copy
struct Particle {
    pos: vec2,
    vel: vec2,
}

@gpu(compute)
@workgroup_size(64)
fn step_cols(
    @builtin(global_invocation_id) gid: vec3u,
    @storage(read) vel: gpu_columns<vec2>,
    @storage(read_write) pos: gpu_columns<vec2>,
) {
    let i = gid.x
    pos[i] = pos[i] + vel[i]
}

fn run_branches(cond: bool, cols: columns<Particle>) uses { Gpu } {
    if cond {
        Gpu.dispatch(step_cols, [1u32, 1u32, 1u32], cols.project(vel), cols.project(pos))
    } else {
        Gpu.dispatch(step_cols, [1u32, 1u32, 1u32], cols.project(vel), cols.project(pos))
    }
}
"#;
    let res = check_src(src);
    assert!(
        !res.diagnostics.has_errors(),
        "unexpected errors: {:?}",
        codes(&res)
    );
    assert_eq!(res.gpu_dispatches.len(), 1);
    assert_eq!(res.gpu_dispatches[0].plans.len(), 2);
    assert!(
        res.gpu_dispatches[0].plans[0].hazards.is_empty(),
        "then branch must have no hazards: {:?}",
        res.gpu_dispatches[0].plans[0].hazards
    );
    assert!(
        res.gpu_dispatches[0].plans[1].hazards.is_empty(),
        "else branch must not inherit then-branch hazards: {:?}",
        res.gpu_dispatches[0].plans[1].hazards
    );
}
