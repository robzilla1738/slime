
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
fn generic_identity_infers_argument_and_rejects_mismatched_return() {
    let ok = "fn identity<T>(x: T) -> T { x }
fn main() -> i32 { identity(7) }";
    assert!(check(ok).is_empty(), "{:?}", check(ok));
    let bad = "fn identity<T>(x: T) -> T { x }
fn main() -> bool { identity(7) }";
    let errs = check(bad);
    assert!(errs.iter().any(|(c, m)| *c == Some("E0301") && m.contains("type mismatch")), "{errs:?}");
}

#[test]
fn subst_ty_replaces_type_params_and_preserves_named_args() {
    use crate::ty::Ty;
    use slime_hir::DefId;
    let param = Ty::TypeParam(0, "T".into());
    assert_eq!(super::subst_ty(&param, &[Ty::Unit]), Ty::Unit);
    assert_eq!(
        super::subst_ty(&Ty::Named(DefId(9), vec![param]), &[Ty::Bool]),
        Ty::Named(DefId(9), vec![Ty::Bool])
    );
}
