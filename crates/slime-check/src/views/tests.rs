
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
fn view_returns_preserve_shared_and_reject_mutability_escalation() {
    let ok = "struct User { name: String }
fn shared(u: view User) -> view User { u }";
    assert!(check(ok).is_empty(), "{:?}", check(ok));
    let errs = check("struct User { name: String }
fn escalate(u: User) -> mut User { u }");
    assert!(errs.iter().any(|(c, _)| *c == Some("E0405")), "{errs:?}");
}
