//! Blind adversarial review tests for PR #568 Round 2 (G07 strict pipeline option parsing).

use slime_lower::compute_graph::compile_pipeline_from_source;
use std::collections::BTreeMap;

fn assert_pipeline_rejected(label: &str, src: &str) {
    let res = compile_pipeline_from_source(label, src, "pipe", &BTreeMap::new());
    assert!(res.is_err(), "{label} must fail closed, got Ok");
}

#[test]
fn invalid_scan_reduce_scatter_options_fail_closed() {
    assert_pipeline_rejected(
        "scan_bogus_op",
        r#"
fn pipe(xs: [i32]) -> [i32] {
    xs.scan("bogus_op")
}
"#,
    );
    assert_pipeline_rejected(
        "reduce_bogus_op",
        r#"
fn pipe(xs: [i32]) -> i32 {
    xs.reduce("bogus_op")
}
"#,
    );
    assert_pipeline_rejected(
        "scatter_trap_typo",
        r#"
fn pipe(xs: [i32], idx: [i32]) -> [i32] {
    xs.scatter(idx, 10, "trap_typo")
}
"#,
    );
    assert_pipeline_rejected(
        "scan_bad_exclusive_bool",
        r#"
fn pipe(xs: [i32]) -> [i32] {
    xs.scan("add", "not_a_bool")
}
"#,
    );
}
