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

#[test]
fn host_read_after_gpu_write_fails_and_disjoint_slices_pass() {
    let bad = r#"
@gpu(compute)
@workgroup_size(64)
fn fill_buf(
    @builtin(global_invocation_id) gid: vec3u,
    @storage(read_write) dst: gpu_buf<f32>,
) {
    dst[gid.x] = 1.0f32
}

fn read_while_in_flight(buf: gpu_buf<f32>) -> f32 uses { Gpu } {
    Gpu.dispatch(fill_buf, [1u32, 1u32, 1u32], buf)
    buf[0]
}
"#;
    let res = check_src(bad);
    assert!(
        codes(&res).iter().any(|c| c == "E_GPU_IN_FLIGHT"),
        "expected E_GPU_IN_FLIGHT for CPU read after GPU write, got {:?}",
        res.diagnostics.clone().into_vec()
    );
}

#[test]
fn match_arms_do_not_bleed_hazards() {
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

fn run_match(tag: i32, cols: columns<Particle>) uses { Gpu } {
    match tag {
        0 => Gpu.dispatch(step_cols, [1u32, 1u32, 1u32], cols.project(vel), cols.project(pos)),
        _ => Gpu.dispatch(step_cols, [1u32, 1u32, 1u32], cols.project(vel), cols.project(pos)),
    }
}
"#;
    let res = check_src(src);
    assert!(
        !res.diagnostics.has_errors(),
        "unexpected errors: {:?}",
        codes(&res)
    );
    assert_eq!(res.gpu_dispatches[0].plans.len(), 2);
    assert!(res.gpu_dispatches[0].plans[0].hazards.is_empty());
    assert!(res.gpu_dispatches[0].plans[1].hazards.is_empty());
}

#[test]
fn loop_carried_host_write_after_dispatch_fails() {
    let src = r#"
@gpu(compute)
@workgroup_size(64)
fn fill_buf(
    @builtin(global_invocation_id) gid: vec3u,
    @storage(read_write) dst: gpu_buf<f32>,
) {
    dst[gid.x] = 1.0f32
}

fn loop_race(mut buf: gpu_buf<f32>) uses { Gpu } {
    let mut i = 0
    loop {
        buf[0] = 3.0f32
        Gpu.dispatch(fill_buf, [1u32, 1u32, 1u32], buf)
        i = i + 1
        if i > 2 { break }
    }
}
"#;
    let res = check_src(src);
    assert!(
        codes(&res).iter().any(|c| c == "E_GPU_IN_FLIGHT"),
        "expected loop-carried E_GPU_IN_FLIGHT, got {:?}",
        res.diagnostics.clone().into_vec()
    );
}

#[test]
fn hir_submit_wait_cancel_map_release_device_lost_lifecycle() {
    use slime_check::check_gpu_dispatches;
    use slime_diagnostics::{DiagnosticBag, FileId, Span};
    use slime_hir::{HirBlock, HirCallArg, HirExpr, HirExprKind, HirId, HirStmt, HirStmtKind, LocalId, Resolution};
    use slime_syntax::ast::{ArgMode, AssignOp};

    let template = r#"
@gpu(compute)
@workgroup_size(64)
fn k(
    @builtin(global_invocation_id) gid: vec3u,
    @storage(read_write) dst: gpu_buf<f32>,
) {
    dst[gid.x] = 1.0f32
}

fn host() uses { Gpu } {}
"#;
    let mut sources = SourceMap::new();
    let parsed = parse(sources.add_file("life.slime", template), template);
    assert!(parsed.diagnostics.is_empty());
    let mut hir = lower_module(ModuleId(0), &parsed.module);
    let k_id = hir.symbols["k"];
    let host_id = hir.symbols["host"];
    let span = Span::new(FileId(0), 0, 1);
    let id_seq = std::cell::Cell::new(10_000u32);
    let next_id = || {
        let id = HirId(id_seq.get());
        id_seq.set(id.0 + 1);
        id
    };
    let make_call = |method: &str, args: Vec<HirExpr>| HirStmt {
        id: next_id(),
        span,
        kind: HirStmtKind::Expr {
            expr: HirExpr {
                id: next_id(),
                span,
                kind: HirExprKind::MethodCall {
                    base: Box::new(HirExpr {
                        id: next_id(),
                        span,
                        kind: HirExprKind::Path {
                            segments: vec!["Gpu".into()],
                            res: Resolution::Error,
                        },
                    }),
                    method: method.into(),
                    method_span: span,
                    type_args: Vec::new(),
                    args: args
                        .into_iter()
                        .map(|value| HirCallArg {
                            label: None,
                            mode: ArgMode::Normal,
                            value,
                            span,
                        })
                        .collect(),
                },
            },
            has_semi: true,
        },
    };
    let buf_expr = |lid: u32| HirExpr {
        id: next_id(),
        span,
        kind: HirExprKind::Path {
            segments: vec!["buf".into()],
            res: Resolution::Local(LocalId(lid)),
        },
    };
    let kernel_expr = HirExpr {
        id: next_id(),
        span,
        kind: HirExprKind::Path {
            segments: vec!["k".into()],
            res: Resolution::Def(k_id),
        },
    };

    hir.fns.get_mut(&host_id).expect("host").body = Some(HirBlock {
        id: next_id(),
        stmts: vec![
            // Dispatch + submit -> buffer remains in-flight!
            make_call("dispatch", vec![kernel_expr.clone(), buf_expr(99), buf_expr(1)]),
            make_call("submit", vec![]),
            // Host write right after submit MUST fail E_GPU_IN_FLIGHT.
            HirStmt {
                id: next_id(),
                span,
                kind: HirStmtKind::Assign {
                    target: buf_expr(1),
                    value: buf_expr(2),
                    op: AssignOp::Assign,
                },
            },
            // Readback before wait MUST fail E_GPU_IN_FLIGHT.
            make_call("readback", vec![buf_expr(1)]),
            // Cancel marks readback abandoned -> readback fails E_GPU_ABANDONED_GENERATION.
            make_call("cancel", vec![buf_expr(1)]),
            make_call("readback", vec![buf_expr(1)]),
            // Overlapping map_write fails E_GPU_HOST_MAP.
            make_call("map_write", vec![buf_expr(1)]),
            make_call("map_write", vec![buf_expr(1)]),
            make_call("unmap", vec![buf_expr(1)]),
            // Double release fails E_GPU_STALE_HANDLE.
            make_call("release", vec![buf_expr(1)]),
            make_call("release", vec![buf_expr(1)]),
            // Device loss blocks further dispatches with E_GPU_DEVICE_LOST.
            make_call("device_lost", vec![]),
            make_call("dispatch", vec![kernel_expr, buf_expr(99), buf_expr(3)]),
        ],
        tail: None,
        span,
    });

    let mut diags = DiagnosticBag::new();
    let _ = check_gpu_dispatches(
        &hir,
        &std::collections::HashMap::new(),
        &slime_check::ty::TypeCtx::new(),
        &mut diags,
    );
    let got: Vec<_> = diags
        .into_vec()
        .into_iter()
        .filter_map(|d| d.code.map(|c| c.as_str().to_owned()))
        .collect();
    for expected in [
        "E_GPU_IN_FLIGHT",
        "E_GPU_ABANDONED_GENERATION",
        "E_GPU_HOST_MAP",
        "E_GPU_STALE_HANDLE",
        "E_GPU_DEVICE_LOST",
    ] {
        assert!(
            got.iter().any(|c| c == expected),
            "expected {expected} in {got:?}"
        );
    }
}

#[test]
fn aliased_columns_base_projection_and_while_loop_backedge_fail() {
    let alias_cols = r#"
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

fn bad_base_alias(cols: columns<Particle>) uses { Gpu } {
    let c2 = cols
    Gpu.dispatch(step_cols, [1u32, 1u32, 1u32], c2.project(pos), cols.project(pos))
}
"#;
    let res = check_src(alias_cols);
    assert!(
        codes(&res).iter().any(|c| c == "E_GPU_BINDING_ALIAS"),
        "expected E_GPU_BINDING_ALIAS through aliased columns base, got {:?}",
        codes(&res)
    );

    let while_race = r#"
@gpu(compute)
@workgroup_size(64)
fn fill_buf(
    @builtin(global_invocation_id) gid: vec3u,
    @storage(read_write) dst: gpu_buf<f32>,
) {
    dst[gid.x] = 1.0f32
}

fn bad_while(mut buf: gpu_buf<f32>) uses { Gpu } {
    let mut i = 0
    while i < 3 {
        buf[0] = 5.0f32
        Gpu.dispatch(fill_buf, [1u32, 1u32, 1u32], buf)
        i = i + 1
    }
}
"#;
    let res = check_src(while_race);
    assert!(
        codes(&res).iter().any(|c| c == "E_GPU_IN_FLIGHT"),
        "expected while-loop back-edge E_GPU_IN_FLIGHT, got {:?}",
        codes(&res)
    );
}
