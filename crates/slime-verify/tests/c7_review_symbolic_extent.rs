//! An overflow projection is meaningful only on a feasible path with known operands.
use slime_verify::{eval::render_slime_test, lower_source, FailureKind, PointerBits, Value};

fn project(requirement: &str, body: &str, extent: u128) -> String {
    let source = format!("fn over(xs: [u64]) -> usize requires {requirement} {{ {body} }}");
    let prog = lower_source(&source, "over", PointerBits::W64, None).expect("valid source");
    let witness = [(
        "xs".into(),
        Value::SymbolicSlice {
            len: extent,
            elem_ty: "u64".into(),
        },
    )];
    render_slime_test(
        &prog,
        &witness,
        FailureKind::Overflow,
        "trace",
        PointerBits::W64,
    )
}

#[test]
fn doubled_extent_must_trap_only_above_the_unsigned_boundary() {
    let n = 1u128 << 63;
    let body = "xs.len() * 2usize";
    let invalid = project("xs.len() > 0usize", body, n);
    assert!(invalid.contains("let _out = lhs * rhs"), "{invalid}");
    assert!(invalid.contains("9223372036854775808"));
    for unsupported in [
        project("xs.len() > 0usize", body, n - 1),
        project("xs.len() < 4usize", body, n),
        project("xs[0usize] == 42u64", body, n),
        project("xs.len() > 0usize", body, 2 * n),
    ] {
        assert!(
            unsupported.lines().all(|line| line.starts_with("//")),
            "{unsupported}"
        );
    }
}
