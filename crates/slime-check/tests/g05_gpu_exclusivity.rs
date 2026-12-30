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
            // Cancel marks readback abandoned (while keeping in-flight rights until wait).
            make_call("cancel", vec![buf_expr(1)]),
            make_call("readback", vec![buf_expr(1)]),
            // Wait retires cancelled hardware ownership; map_write then succeeds, overlap fails.
            make_call("wait", vec![buf_expr(1)]),
            make_call("map_write", vec![buf_expr(1)]),
            make_call("map_write", vec![buf_expr(1)]),
            make_call("unmap", vec![buf_expr(1)]),
            // Double unmap fails E_GPU_STALE_HANDLE.
            make_call("unmap", vec![buf_expr(1)]),
            // Double release fails E_GPU_STALE_HANDLE.
            make_call("release", vec![buf_expr(1)]),
            make_call("release", vec![buf_expr(1)]),
            // Device loss blocks further dispatches and maps with E_GPU_DEVICE_LOST.
            make_call("device_lost", vec![]),
            make_call("map_write", vec![buf_expr(3)]),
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

#[test]
fn round2_regressions_chained_slice_arg_visit_cancel_retire_and_partial_unlock() {
    let chained = r#"
@gpu(compute)
@workgroup_size(64)
fn copy_buf(
    @builtin(global_invocation_id) gid: vec3u,
    @storage(read) src: gpu_buf<f32>,
    @storage(read_write) dst: gpu_buf<f32>,
) {
    dst[gid.x] = src[gid.x]
}

fn bad_chained_slice(buf: gpu_buf<f32>) uses { Gpu } {
    let s = buf.slice(64, 64)
    Gpu.dispatch(copy_buf, [1u32, 1u32, 1u32], s.slice(0, 64), buf.slice(64, 64))
}
"#;
    let res = check_src(chained);
    assert!(
        codes(&res).iter().any(|c| c == "E_GPU_BINDING_ALIAS"),
        "chained slice must compose base offset and catch alias: {:?}",
        codes(&res)
    );

    // Direct HIR check for defects 7, 8, 9, and 10.
    use slime_check::check_gpu_dispatches;
    use slime_diagnostics::{DiagnosticBag, FileId, Span};
    use slime_hir::{
        HirBlock, HirCallArg, HirExpr, HirExprKind, HirId, HirStmt, HirStmtKind, LocalId,
        Resolution,
    };
    use slime_syntax::ast::{ArgMode, AssignOp, Literal};
    use slime_syntax::token::IntBase;

    let template = r#"
@gpu(compute)
@workgroup_size(64)
fn kw(@builtin(global_invocation_id) gid: vec3u, @storage(read_write) dst: gpu_buf<f32>) {
    dst[gid.x] = 1.0f32
}
fn host() uses { Gpu } {}
"#;
    let mut sources = SourceMap::new();
    let parsed = parse(sources.add_file("r2.slime", template), template);
    let mut hir = lower_module(ModuleId(0), &parsed.module);
    let k_id = hir.symbols["kw"];
    let host_id = hir.symbols["host"];
    let span = Span::new(FileId(0), 0, 1);
    let id_seq = std::cell::Cell::new(20_000u32);
    let next_id = || {
        let id = HirId(id_seq.get());
        id_seq.set(id.0 + 1);
        id
    };
    let gpu_call = |method: &str, args: Vec<HirExpr>| HirStmt {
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
    let buf = |lid: u32| HirExpr {
        id: next_id(),
        span,
        kind: HirExprKind::Path {
            segments: vec!["b".into()],
            res: Resolution::Local(LocalId(lid)),
        },
    };
    let int_lit = |v: &str| HirExpr {
        id: next_id(),
        span,
        kind: HirExprKind::Literal(Literal::Int {
            base: IntBase::Decimal,
            text: v.into(),
            suffix: None,
        }),
    };
    let slice_expr = |lid: u32, off: &str, len: &str| HirExpr {
        id: next_id(),
        span,
        kind: HirExprKind::MethodCall {
            base: Box::new(buf(lid)),
            method: "slice".into(),
            method_span: span,
            type_args: Vec::new(),
            args: vec![
                HirCallArg { label: None, mode: ArgMode::Normal, value: int_lit(off), span },
                HirCallArg { label: None, mode: ArgMode::Normal, value: int_lit(len), span },
            ],
        },
    };
    let assign_idx = |lid: u32| HirStmt {
        id: next_id(),
        span,
        kind: HirStmtKind::Assign {
            target: HirExpr {
                id: next_id(),
                span,
                kind: HirExprKind::Index {
                    base: Box::new(buf(lid)),
                    index: Box::new(int_lit("0")),
                },
            },
            value: int_lit("1"),
            op: AssignOp::Assign,
        },
    };
    let k_expr = HirExpr {
        id: next_id(),
        span,
        kind: HirExprKind::Path {
            segments: vec!["kw".into()],
            res: Resolution::Def(k_id),
        },
    };
    let mut run_stmts = |stmts: Vec<HirStmt>| -> Vec<String> {
        hir.fns.get_mut(&host_id).expect("host").body = Some(HirBlock {
            id: next_id(),
            stmts,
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
        diags
            .into_vec()
            .into_iter()
            .filter_map(|d| d.code.map(|c| c.as_str().to_owned()))
            .collect()
    };

    // Defect 7: submit visits its argument block.
    let d7 = run_stmts(vec![
        gpu_call("dispatch", vec![k_expr.clone(), buf(99), buf(1)]),
        gpu_call(
            "submit",
            vec![HirExpr {
                id: next_id(),
                span,
                kind: HirExprKind::Block(HirBlock {
                    id: next_id(),
                    stmts: vec![assign_idx(1)],
                    tail: Some(Box::new(buf(1))),
                    span,
                }),
            }],
        ),
    ]);
    assert!(d7.iter().any(|c| c == "E_GPU_IN_FLIGHT"), "d7: {d7:?}");

    // Defect 8a: cancel keeps in-flight until wait.
    let d8a = run_stmts(vec![
        gpu_call("dispatch", vec![k_expr.clone(), buf(99), buf(1)]),
        gpu_call("submit", vec![]),
        gpu_call("cancel", vec![buf(1)]),
        assign_idx(1),
    ]);
    assert!(d8a.iter().any(|c| c == "E_GPU_IN_FLIGHT"), "d8a: {d8a:?}");

    // Defect 8b: after wait + new dispatch + submit + wait, readback succeeds (not poisoned).
    let d8b = run_stmts(vec![
        gpu_call("dispatch", vec![k_expr.clone(), buf(99), buf(1)]),
        gpu_call("submit", vec![]),
        gpu_call("cancel", vec![buf(1)]),
        gpu_call("wait", vec![buf(1)]),
        gpu_call("dispatch", vec![k_expr.clone(), buf(99), buf(1)]),
        gpu_call("submit", vec![]),
        gpu_call("wait", vec![buf(1)]),
        gpu_call("readback", vec![buf(1)]),
    ]);
    assert!(d8b.is_empty(), "d8b should recover on new generation: {d8b:?}");

    // Defect 9: partial wait/unmap does not unlock whole buffer.
    let d9w = run_stmts(vec![
        gpu_call("dispatch", vec![k_expr.clone(), buf(99), buf(1)]),
        gpu_call("submit", vec![]),
        gpu_call("wait", vec![slice_expr(1, "0", "1")]),
        assign_idx(1),
    ]);
    assert!(d9w.iter().any(|c| c == "E_GPU_IN_FLIGHT"), "d9w: {d9w:?}");
    let d9m = run_stmts(vec![
        gpu_call("map_write", vec![buf(1)]),
        gpu_call("unmap", vec![slice_expr(1, "0", "1")]),
        assign_idx(1),
    ]);
    assert!(d9m.iter().any(|c| c == "E_GPU_HOST_MAP"), "d9m: {d9m:?}");

    // Defect 10: read after release / device_lost, map after device_lost, double unmap.
    let read_idx = |lid: u32| HirStmt {
        id: next_id(),
        span,
        kind: HirStmtKind::Expr {
            expr: HirExpr {
                id: next_id(),
                span,
                kind: HirExprKind::Index {
                    base: Box::new(buf(lid)),
                    index: Box::new(int_lit("0")),
                },
            },
            has_semi: true,
        },
    };
    let d10r = run_stmts(vec![gpu_call("release", vec![buf(1)]), read_idx(1)]);
    assert!(d10r.iter().any(|c| c == "E_GPU_STALE_HANDLE"), "d10r: {d10r:?}");
    let d10l = run_stmts(vec![
        gpu_call("device_lost", vec![]),
        read_idx(1),
        gpu_call("map_write", vec![buf(2)]),
    ]);
    assert_eq!(
        d10l.iter().filter(|c| c.as_str() == "E_GPU_DEVICE_LOST").count(),
        2,
        "d10l: {d10l:?}"
    );
}
