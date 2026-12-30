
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
fn type_mismatch_default_cycle_and_missing_argument_are_reported() {
    let mism = check("fn f() -> bool { 1 }");
    assert!(mism.iter().any(|(c, m)| *c == Some("E0301") && m.contains("type mismatch")), "{mism:?}");
    let cyc = check("fn f(a: u32 = a) -> u32 { a }");
    assert!(cyc.iter().any(|(c, m)| *c == Some("E0301") && m.contains("default")), "{cyc:?}");
    let diag = super::missing_argument("demo", "value", slime_diagnostics::Span::new(slime_diagnostics::FileId(0), 0, 0));
    assert_eq!(diag.code.map(|c| c.as_str()), Some("E0309"));
    assert!(diag.message.contains("`value`") && diag.message.contains("`demo`"));
}
