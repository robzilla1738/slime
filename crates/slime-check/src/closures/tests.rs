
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
fn fn_closure_rejects_mutable_capture() {
    let src = "fn f() { let mut n = 0i32
let cb: Fn(i32) -> i32 = |x| { n = n + x; n }
let _ = cb(1i32) }";
    let errs = check(src);
    assert!(errs.iter().any(|(c, m)| *c == Some("E0405") && m.contains("Fn")), "{errs:?}");
}

#[test]
fn fn_mut_closure_accepts_mutable_capture() {
    let src = "fn f() { let mut n = 0i32
let mut cb: FnMut(i32) -> i32 = |x| { n = n + x; n }
let _ = cb(1i32) }";
    assert!(check(src).is_empty(), "{:?}", check(src));
}
