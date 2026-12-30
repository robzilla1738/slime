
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
fn missing_trait_impl_is_rejected_and_matching_impl_checks_clean() {
    let base = "trait Tag { fn enabled(self) -> bool }
struct Flag { bit: bool }
fn enabled<T: Tag>(x: T) -> bool { x.enabled() }
fn run(x: Flag) -> bool { enabled(x) }";
    let errs = check(base);
    assert!(errs.iter().any(|(c, _)| *c == Some("E0318")), "{errs:?}");
    let ok = format!("{base}\nimpl Tag for Flag {{ fn enabled(self) -> bool {{ self.bit }} }}");
    assert!(check(&ok).is_empty(), "{:?}", check(&ok));
}

#[test]
fn trait_self_substitution_replaces_only_matching_named_self() {
    use crate::ty::Ty;
    use slime_hir::DefId;
    let trait_id = DefId(1);
    assert_eq!(super::subst_trait_self_ty(&Ty::Named(trait_id, vec![]), trait_id, &Ty::Unit), Ty::Unit);
    let other = Ty::Named(DefId(2), vec![]);
    assert_eq!(
        super::subst_trait_self_ty(&Ty::Tuple(vec![other.clone()]), trait_id, &Ty::Unit),
        Ty::Tuple(vec![other])
    );
}
