//! S07 proof-first baseline for `par for` with proved separate writes.

fn check_errors(src: &str) -> Vec<String> {
    let parsed = slime_syntax::parse(slime_diagnostics::FileId(0), src);
    assert!(
        !parsed.diagnostics.has_errors(),
        "parse errors: {:?}",
        parsed.diagnostics
    );
    let hir = slime_hir::lower_module(slime_hir::ModuleId(0), &parsed.module);
    let checked = slime_check::check_module(&hir);
    checked
        .diagnostics
        .as_slice()
        .iter()
        .filter(|d| d.is_error())
        .map(|d| format!("{}: {}", d.code.map_or("", |c| c.as_str()), d.message))
        .collect()
}

#[test]
fn control_par_for_reduction_checks_cleanly() {
    let src = r#"
pub fn sum_sq(n: usize) -> usize {
    par for i in 0usize..n {
        i * i
    }
}
"#;
    let errs = check_errors(src);
    assert!(errs.is_empty(), "expected clean check, got {errs:?}");
}

#[test]
fn proof_par_for_disjoint_vec_write_checks_cleanly() {
    let src = r#"
pub fn fill_squares(mut out: Vec<usize>, n: usize) -> Vec<usize> {
    par for i in 0usize..n {
        out[i] = i * i
    }
    out
}
"#;
    let errs = check_errors(src);
    assert!(
        errs.is_empty(),
        "expected proved disjoint write `out[i] = i * i` to check cleanly, got {errs:?}"
    );
}
