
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
fn recursive_value_layouts_and_generic_specialization_cycles_are_rejected() {
    let errs = check("@copy\nstruct R { next: R }");
    assert!(errs.iter().any(|(c, m)| *c == Some("E0408") && m.contains("infinite size")), "{errs:?}");
    let growth = check("enum Holder<T> { Value(T) }\nenum Loop { Next(Holder<Loop>) }");
    assert!(growth.iter().any(|(c, _)| *c == Some("E0408")), "{growth:?}");
}

#[test]
fn copy_world_and_place_contracts_are_enforced() {
    let err = check("@world\nstruct BadClosureWorld { cb: fn(i32) -> i32 }");
    assert!(err.iter().any(|(c, m)| *c == Some("E0402") && m.contains("cb")), "{err:?}");
    let ok = check("enum Rec<T> { Leaf(T), Children(Vec<Rec<T>>) }");
    assert!(ok.is_empty(), "{:?}", ok);
}
