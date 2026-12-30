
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
fn out_of_range_literals_and_refinement_violations_keep_codes() {
    let errs = check("fn f() -> u8 { 256 }");
    assert!(errs.iter().any(|(c, _)| *c == Some("E0319")), "{errs:?}");
    let refs = check("@copy\nstruct Particle { life: f32 where self >= 0.0 }\nfn f() -> Particle { Particle { life: -1.0 } }");
    assert!(refs.iter().any(|(c, m)| *c == Some("E0501") && m.contains("Particle.life")), "{refs:?}");
}

#[test]
fn swizzle_validation_and_const_evaluation_follow_vector_rules() {
    assert_eq!(
        super::check_swizzle(crate::ty::VecElem::F32, 3, "xy"),
        Some(crate::ty::Ty::Vec(crate::ty::VecElem::F32, 2))
    );
    assert_eq!(super::check_swizzle(crate::ty::VecElem::F32, 2, "xz"), None);
    assert!(super::has_duplicate_chars("xx"));
    assert_eq!(
        super::op_to_bin(slime_syntax::ast::AssignOp::AddAssign),
        slime_syntax::ast::BinaryOp::Add
    );
}
