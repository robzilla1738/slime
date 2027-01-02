//! Independent soundness tests for `is_static_view_expr` call-loan tracking.
use slime_check::check_module;
use slime_diagnostics::FileId;
use slime_hir::{lower_module, ModuleId};

fn check_errors(src: &str) -> Vec<(String, String)> {
    let parsed = slime_syntax::parse(FileId(0), src);
    assert!(!parsed.diagnostics.has_errors(), "{:?}", parsed.diagnostics);
    let hir = lower_module(ModuleId(0), &parsed.module);
    assert!(!hir.diagnostics.has_errors(), "{:?}", hir.diagnostics);
    check_module(&hir)
        .diagnostics
        .into_vec()
        .into_iter()
        .filter(|d| d.is_error())
        .map(|d| {
            (
                d.code.expect("diagnostic code").as_str().to_owned(),
                d.message,
            )
        })
        .collect()
}

#[test]
fn multi_param_static_only_passes_and_mixed_local_rejects() {
    let good = r#"
@no_alloc
fn pick(flag: bool, a: str, b: str) -> str from a, b {
    if flag { a } else { b }
}
pub fn run(flag: bool) -> i32 {
    let head = match (Some(pick(flag, "alpha", "beta")), "") {
        (Some(part), _) => part,
        (None, fallback) => fallback,
    }
    if head == "alpha" { 0 } else { 1 }
}
"#;
    assert_eq!(check_errors(good), vec![]);

    let bad_mixed = r#"
@no_alloc
fn pick(flag: bool, a: str, b: str) -> str from a, b {
    if flag { a } else { b }
}
pub fn run(flag: bool) -> i32 {
    let head = {
        let owned = String.from("local")
        match (Some(pick(flag, "alpha", owned.as_str())), "") {
            (Some(part), _) => part,
            (None, fallback) => fallback,
        }
    }
    if head == "alpha" { 0 } else { 1 }
}
"#;
    let errs = check_errors(bad_mixed);
    assert!(
        errs.iter().any(|(code, _)| code == "E0409"),
        "expected E0409 for mixed static+local return loan, got {errs:?}"
    );
}

#[test]
fn nested_static_view_call_passes_and_nested_local_rejects() {
    let good = r#"
@no_alloc
fn first(text: str, sep: str) -> str from text {
    if sep.is_empty() { return text[..0usize] }
    match text.find(sep) {
        Some(at) => text[..at],
        None => text,
    }
}
pub fn run() -> i32 {
    let head = match (Some(first(first("a:b/c", "/"), ":")), "") {
        (Some(part), _) => part,
        (None, fallback) => fallback,
    }
    if head == "a" { 0 } else { 1 }
}
"#;
    assert_eq!(check_errors(good), vec![]);

    let bad_nested = r#"
@no_alloc
fn first(text: str, sep: str) -> str from text {
    if sep.is_empty() { return text[..0usize] }
    match text.find(sep) {
        Some(at) => text[..at],
        None => text,
    }
}
pub fn run() -> i32 {
    let head = {
        let owned = String.from("a:b/c")
        match (Some(first(first(owned.as_str(), "/"), ":")), "") {
            (Some(part), _) => part,
            (None, fallback) => fallback,
        }
    }
    if head == "a" { 0 } else { 1 }
}
"#;
    let errs = check_errors(bad_nested);
    assert!(
        errs.iter().any(|(code, _)| code == "E0409"),
        "expected E0409 for nested local return loan, got {errs:?}"
    );
}

#[test]
fn mutable_return_loan_never_treated_as_static() {
    let bad_mut = r#"
fn head_text(mut s: String) -> str from s {
    s.as_str()
}
pub fn run() -> i32 {
    let mut owned = String.from("abc")
    let view = match (Some(head_text(mut owned)), "") {
        (Some(part), _) => part,
        (None, fallback) => fallback,
    }
    owned.push('d')
    view.len().to_i32()
}
"#;
    let errs = check_errors(bad_mut);
    assert!(
        errs.iter().any(|(code, _)| code.starts_with("E04")),
        "expected borrow error for mut return loan, got {errs:?}"
    );
}
