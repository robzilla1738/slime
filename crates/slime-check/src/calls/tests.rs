
fn check(src: &str) -> Vec<(Option<&'static str>, String)> {
    let parsed = slime_syntax::parse(slime_diagnostics::FileId(0), src);
    assert!(!parsed.diagnostics.has_errors(), "parse: {:?}", parsed.diagnostics);
    let hir = slime_hir::lower_module(slime_hir::ModuleId(0), &parsed.module);
    assert!(!hir.diagnostics.has_errors(), "hir: {:?}", hir.diagnostics);
    crate::check_module(&hir)
        .diagnostics
        .into_vec()
        .into_iter()
        .filter(|d| d.is_error())
        .map(|d| (d.code.map(|c| c.as_str()), d.message))
        .collect()
}

#[test]
fn duplicate_call_slots_and_missing_arguments_are_rejected() {
    let src = "fn f(a: u32, b: u32) -> u32 { a + b }
fn g() -> u32 { f(a: 1u32, a: 2u32) }";
    let errs = check(src);
    assert!(errs.iter().any(|(c, m)| *c == Some("E0309") && m.contains("supplied more than once")), "{errs:?}");
}

#[test]
fn argument_exclusivity_and_mut_call_site_are_enforced() {
    let errs = check("fn swap(mut a: i32, mut b: i32) {}\nfn f() { let mut x = 1\nswap(mut x, mut x) }");
    assert!(errs.iter().any(|(c, m)| *c == Some("E0404") && m.contains("Law of Exclusivity")), "{errs:?}");
    let errs = check("fn inc(mut x: i32) { x += 1 }\nfn f() { let mut x = 0\ninc(x) }");
    assert!(errs.iter().any(|(c, m)| *c == Some("E0406") && m.contains("write `mut`")), "{errs:?}");
}

#[test]
fn field_windows_keep_distinct_owners() {
    let src = include_str!("../../tests/field_windows.slime");
    let errs = check(src);
    assert!(errs.is_empty(), "{errs:?}");
    let errs = check(r#"
struct Rows { left: Vec<i32>, right: Vec<i32> }
fn mix(mut x: [i32], y: [i32]) { x[0usize] = y[0usize] }
fn write(mut rows: Rows) {
    let mut x = rows.left.as_mut_slice()
    let y = rows.right.as_slice()
    mix(mut x, y)
    mix(mut x, rows.right.as_slice())
}"#);
    assert!(errs.is_empty(), "{errs:?}");
}

#[test]
fn field_windows_still_reject_overlaps() {
    let src = include_str!("../../tests/field_windows.slime");
    for bad in [
        src.replace("rows.right.as_mut_slice()", "rows.left.as_mut_slice()"),
        src.replace("let lo=", "rows.left.push(1i32)\n    let lo="),
        src.replace("let hi=", "reset(mut rows)\n    let hi=")
            + "\nfn reset(mut r: TwoRows) { r.left.push(2i32) }",
    ] {
        let errs = check(&bad);
        assert!(errs.iter().any(|(c, _)| *c == Some("E0404")), "{errs:?}");
    }
}

#[test]
fn field_output_disjoint_from_input_windows() {
    let errors = check(include_str!("../../tests/field_output.slime"));
    assert!(errors.is_empty(), "{errors:?}");
}

#[test]
fn field_output_conflicts_with_either_input_or_parent() {
    let src = include_str!("../../tests/field_output.slime");
    for bad in [
        src.replace("mut table_data.hits", "mut table_data.keys"),
        src.replace("mut table_data.hits", "mut table_data.values"),
        src.replace("mut table_data.hits", "mut table_data")
            .replace("mut hits: Vec<i32>", "mut hits: Buffers")
            .replace("hits.push", "hits.hits.push"),
    ] {
        let errors = check(&bad);
        assert!(errors.iter().any(|(c, _)| *c == Some("E0404")), "{errors:?}");
    }
}
