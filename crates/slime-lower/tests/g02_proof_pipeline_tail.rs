//! G02 proof-first test for the G01 disclosed minor in `lower_explicit_pipeline`:
//! a direct tail call `reduce(m)` must be recorded in `graph.final_outputs`.

use slime_lower::{compile_source, lower_explicit_pipeline, lower_to_mir};

#[test]
fn control_bound_tail_marks_final_output() {
    let src = r#"
fn double(x: i32) -> i32 { x * 2 }
fn map<A, B>(buf: A, f: B) -> A { buf }
fn reduce<A>(buf: A) -> A { buf }
fn pipe(xs: i32) -> i32 {
    let m = map(xs, double)
    let out = reduce(m)
    out
}
"#;
    let (hir, check) = compile_source(src).expect("check");
    let mir = lower_to_mir("pipe_bound", &hir, &check).expect("mir");
    let g = lower_explicit_pipeline("pipe_bound", &hir, &mir, "pipe").expect("graph");
    assert_eq!(g.final_outputs.len(), 1, "bound tail must mark final_outputs: {:?}", g.final_outputs);
}

#[test]
fn direct_tail_call_marks_final_output() {
    let src = r#"
fn double(x: i32) -> i32 { x * 2 }
fn map<A, B>(buf: A, f: B) -> A { buf }
fn reduce<A>(buf: A) -> A { buf }
fn pipe(xs: i32) -> i32 {
    let m = map(xs, double)
    reduce(m)
}
"#;
    let (hir, check) = compile_source(src).expect("check");
    let mir = lower_to_mir("pipe_direct", &hir, &check).expect("mir");
    let g = lower_explicit_pipeline("pipe_direct", &hir, &mir, "pipe").expect("graph");
    assert_eq!(
        g.final_outputs.len(),
        1,
        "direct tail call `reduce(m)` must mark final_outputs: {:?}",
        g.final_outputs
    );
}
