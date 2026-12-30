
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

#[test]
fn edition_rewriter_adds_console_effect_idempotently() {
    let src = r#"fn say(msg: str) {
    println(msg)
}

pub fn greet(msg: str) {
    say(msg)
}

pub fn greet_with_clock(msg: str) uses { Clock } {
    let _ = Clock.delta_secs()
    println(msg)
}

pub fn main() {
    greet("hi")
}

pub fn pure_add(a: i32, b: i32) -> i32 {
    a + b
}
"#;
    let (rewritten, edits) = crate::rewrite_console_uses(src, slime_syntax::Edition::V04);
    assert_eq!(edits.len(), 2, "expected edits for greet & greet_with_clock: {edits:?}");
    assert!(rewritten.contains("pub fn greet(msg: str) uses { Console } {"), "{rewritten}");
    assert!(
        rewritten.contains("pub fn greet_with_clock(msg: str) uses { Clock, Console } {"),
        "{rewritten}"
    );
    assert!(rewritten.contains("pub fn main() {"), "{rewritten}");
    assert!(rewritten.contains("pub fn pure_add(a: i32, b: i32) -> i32 {"), "{rewritten}");

    // Must be strictly idempotent.
    let (second, second_edits) =
        crate::rewrite_console_uses(&rewritten, slime_syntax::Edition::V05);
    assert!(second_edits.is_empty(), "rewriter must be idempotent: {second_edits:?}");
    assert_eq!(second, rewritten);

    // Rewritten program must pass strict Edition 0.5 checking.
    let parsed = slime_syntax::parse_with_edition(
        slime_diagnostics::FileId(0),
        &rewritten,
        slime_syntax::Edition::V05,
    );
    assert!(!parsed.diagnostics.has_errors(), "{:?}", parsed.diagnostics);
    let hir = slime_hir::lower_module(slime_hir::ModuleId(0), &parsed.module);
    let checked = crate::check_module_with_edition(&hir, slime_syntax::Edition::V05);
    assert!(
        !checked.diagnostics.has_errors(),
        "rewritten program must pass Edition 0.5: {:?}",
        checked.diagnostics
    );
}
