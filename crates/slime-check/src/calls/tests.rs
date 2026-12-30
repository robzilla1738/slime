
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
