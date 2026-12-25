//! Frontend static-safety tests for handle-free `columns<T>` and disjoint column projections.

use slime_check::check_module;
use slime_diagnostics::SourceMap;
use slime_hir::{lower_module, ModuleId};
use slime_syntax::parse;

fn check_src(src: &str) -> Vec<(Option<&'static str>, String)> {
    let mut sm = SourceMap::new();
    let fid = sm.add_file("columns_test.slime", src);
    let parsed = parse(fid, src);
    assert!(
        parsed.diagnostics.is_empty(),
        "test must parse cleanly:\n{src}\nerrors: {:?}",
        parsed.diagnostics
    );
    let hir = lower_module(ModuleId(0), &parsed.module);
    let checked = check_module(&hir);
    hir.diagnostics
        .into_vec()
        .into_iter()
        .chain(checked.diagnostics)
        .filter(|d| d.is_error())
        .map(|d| (d.code.map(|c| c.as_str()), d.message))
        .collect()
}

fn assert_ok(src: &str) {
    let errs = check_src(src);
    assert!(errs.is_empty(), "expected clean check for:\n{src}\ngot: {errs:?}");
}

fn assert_err(src: &str, code: &str, substr: &str) {
    let errs = check_src(src);
    assert!(
        errs.iter().any(|(c, m)| *c == Some(code) && m.contains(substr)),
        "expected {code} containing {substr:?} for:\n{src}\ngot: {errs:?}"
    );
}

#[test]
fn allows_disjoint_mut_and_overlapping_shared_projections() {
    let src = r#"
@copy
struct Particle {
    pos: vec2,
    vel: vec2,
    life: f32,
}

fn step_split(mut pv: columns<Particle, pos>, mut vv: columns<Particle, vel>) {
    let n = pv.len()
    for i in 0usize..n {
        pv.pos[i] = pv.pos[i] + vv.vel[i]
        vv.vel[i] = vv.vel[i] * 0.5
    }
}

fn read_both(a: columns<Particle, pos, vel>, b: columns<Particle, pos, life>) -> f32 {
    a.pos[0u32].x + b.pos[0u32].y + b.life[0u32]
}

pub fn run() -> f32 {
    let mut cols = columns.<Particle>.with_capacity(4u32)
    cols.push(Particle { pos: vec2(1.0, 2.0), vel: vec2(3.0, 4.0), life: 5.0 })
    step_split(mut cols.project(pos), mut cols.project(vel))
    read_both(cols.project(pos, vel), cols.project(pos, life))
}
"#;
    assert_ok(src);
}

#[test]
fn rejects_overlapping_mutable_projections_with_e0404() {
    let cases = [
        // Direct identical mutable projections.
        r#"
fn pair(mut a: columns<Particle, pos>, mut b: columns<Particle, pos>) {}
pub fn run() {
    let mut cols = columns.<Particle>.new()
    pair(mut cols.project(pos), mut cols.project(pos))
}
"#,
        // Multi-column partial overlap on `vel`.
        r#"
fn pair(mut a: columns<Particle, pos, vel>, mut b: columns<Particle, vel, life>) {}
pub fn run() {
    let mut cols = columns.<Particle>.new()
    pair(mut cols.project(pos, vel), mut cols.project(vel, life))
}
"#,
        // Mutable + shared projection overlap on `pos`.
        r#"
fn pair(mut a: columns<Particle, pos>, b: columns<Particle, pos, vel>) {}
pub fn run() {
    let mut cols = columns.<Particle>.new()
    pair(mut cols.project(pos), cols.project(pos, vel))
}
"#,
        // `let`-bound views overlapping in a call.
        r#"
fn pair(mut a: columns<Particle, pos, vel>, mut b: columns<Particle, vel>) {}
pub fn run() {
    let mut cols = columns.<Particle>.new()
    let mut v1 = cols.project(pos, vel)
    let mut v2 = cols.project(vel)
    pair(mut v1, mut v2)
}
"#,
        // Whole `columns<T>` plus a projected view.
        r#"
fn pair(mut whole: columns<Particle>, mut view: columns<Particle, pos>) {}
pub fn run() {
    let mut cols = columns.<Particle>.new()
    pair(mut cols, mut cols.project(pos))
}
"#,
    ];
    for body in cases {
        let src = format!(
            "@copy\nstruct Particle {{ pos: vec2, vel: vec2, life: f32 }}\n{body}"
        );
        assert_err(&src, "E0404", "");
    }
}

#[test]
fn rejects_invalid_duplicate_empty_and_unprojected_fields() {
    let unprojected = r#"
@copy
struct Particle { pos: vec2, vel: vec2, life: f32 }
fn bad(v: columns<Particle, pos>) -> f32 {
    v.vel[0u32].x
}
"#;
    assert_err(unprojected, "E0306", "vel");

    let unknown = r#"
@copy
struct Particle { pos: vec2, vel: vec2 }
pub fn bad() {
    let mut cols = columns.<Particle>.new()
    let _ = cols.project(mass)
}
"#;
    let errs = check_src(unknown);
    assert!(!errs.is_empty(), "expected error for unknown projected field");

    let dup = r#"
@copy
struct Particle { pos: vec2, vel: vec2 }
pub fn bad() {
    let mut cols = columns.<Particle>.new()
    let _ = cols.project(pos, pos)
}
"#;
    let errs = check_src(dup);
    assert!(!errs.is_empty(), "expected error for duplicate projected field");

    let empty = r#"
@copy
struct Particle { pos: vec2, vel: vec2 }
pub fn bad() {
    let mut cols = columns.<Particle>.new()
    let _ = cols.project()
}
"#;
    let errs = check_src(empty);
    assert!(!errs.is_empty(), "expected error for empty projection");
}

#[test]
fn rejects_escaping_columns_view() {
    let src = r#"
@copy
struct Particle { pos: vec2, vel: vec2 }
fn escape(mut cols: columns<Particle>) -> columns<Particle, pos> {
    cols.project(pos)
}
"#;
    let errs = check_src(src);
    assert!(!errs.is_empty(), "expected error when returning ColumnsView");
}

#[test]
fn accepts_owned_columns_and_enforces_move_after_conversion() {
    let ok_owned = r#"
struct Bucket {
    items: columns<i32>,
    aux: table<i32>,
}
pub fn run() -> usize {
    let mut cols = columns.<Bucket>.with_capacity(2u32)
    cols.push(Bucket { items: columns.<i32>.new(), aux: table.<i32>.new() })
    cols.len()
}
"#;
    assert_ok(ok_owned);

    let use_after_into_cols = r#"
@copy
struct P { x: f32 }
pub fn bad() -> u32 {
    let t = table.<P>.new()
    let _c = t.into_columns()
    t.len()
}
"#;
    let errs = check_src(use_after_into_cols);
    assert!(
        errs.iter().any(|(c, _)| *c == Some("E0407")),
        "expected E0407 use-after-move for into_columns, got: {errs:?}"
    );

    let use_after_into_tbl = r#"
@copy
struct P { x: f32 }
pub fn bad() -> u32 {
    let c = columns.<P>.new()
    let _t = c.into_table()
    c.len()
}
"#;
    let errs = check_src(use_after_into_tbl);
    assert!(
        errs.iter().any(|(c, _)| *c == Some("E0407")),
        "expected E0407 use-after-move for into_table, got: {errs:?}"
    );
}

#[test]
fn checks_allowed_no_alloc_columns_ops() {
    let allowed = r#"
@copy
struct P { x: f32, life: f32 }
@no_alloc
pub fn step(mut c: columns<P>) -> bool {
    c.retain_mut(|mut p| {
        p.x = p.x + 1.0
        p.life > 0.0
    })
    match c.try_push(P { x: 0.0, life: 1.0 }) {
        .Ok(_) => true,
        .Err(_) => false,
    }
}
"#;
    assert_ok(allowed);
}
