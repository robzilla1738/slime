//! Inline match scrutinees calling `-> str from text` on static text must
//! preserve static origin, while non-static local owners must still fail E0409.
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
fn inline_static_call_in_match_scrutinee_preserves_static_origin() {
    let src = r#"
@no_alloc
fn first(text: str, sep: str) -> str from text {
    if sep.is_empty() { return text[..0usize] }
    match text.find(sep) {
        Some(at) => text[..at],
        None => text,
    }
}

pub fn pick_static() -> str {
    let text = "é7:abc"
    let head = match (Some(first(text, ":")), "") {
        (Some(part), _) => part,
        (None, fallback) => fallback,
    }
    head
}

pub fn pick_single() -> bool {
    let text = "é7:abc"
    let head = match Some(first(text, ":")) {
        Some(part) => part,
        None => "",
    }
    head == "é7"
}

pub fn pick_static_ignoring_non_static_unborrowed_arg() -> str {
    let owned = String.from(":")
    match Some(first("é7:abc", owned.as_str())) {
        Some(part) => part,
        None => "",
    }
}
"#;
    assert_eq!(check_errors(src), Vec::<(String, String)>::new());
}

#[test]
fn inline_non_static_call_in_match_scrutinee_still_rejects_escape() {
    let src = r#"
@no_alloc
fn first(text: str, sep: str) -> str from text {
    if sep.is_empty() { return text[..0usize] }
    match text.find(sep) {
        Some(at) => text[..at],
        None => text,
    }
}

pub fn escape_local() -> str {
    let owned = String.from("é7:abc")
    match (Some(first(owned.as_str(), ":")), "") {
        (Some(part), _) => part,
        (None, fallback) => fallback,
    }
}

pub fn escape_inner_local() -> bool {
    let head = {
        let owned = String.from("é7:abc")
        match Some(first(owned.as_str(), ":")) {
            Some(part) => part,
            None => "",
        }
    }
    head == "é7"
}
"#;
    let errs = check_errors(src);
    assert!(errs.len() >= 2, "expected E0409 escapes, got {errs:?}");
    assert!(
        errs.iter().all(|(code, _)| code == "E0409"),
        "expected only E0409, got {errs:?}"
    );
}
