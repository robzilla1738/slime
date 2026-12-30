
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
fn missing_capability_and_unknown_operation_are_rejected() {
    let errs = check("pub fn pure() -> f32 { Clock.delta_secs() }");
    assert!(errs.iter().any(|(c, m)| *c == Some("E0315") && m.contains("requires explicit `uses { Clock }`")), "{errs:?}");
    let errs = check("fn f() uses { Clock } { Clock.delta() }");
    assert!(errs.iter().any(|(c, _)| *c == Some("E0310")), "{errs:?}");
}

#[test]
fn explicit_capability_and_provider_scope_are_accepted() {
    let ok = "fn f() -> f32 uses { Clock } { Clock.delta_secs() }";
    assert!(check(ok).is_empty(), "{:?}", check(ok));
    let with = "fn f() -> f32 { with { Clock.Fixed(dt: 0.5) } { Clock.delta_secs() } }";
    assert!(check(with).is_empty(), "{:?}", check(with));
}
