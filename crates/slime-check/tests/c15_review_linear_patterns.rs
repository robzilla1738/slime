//! Omitted and discarded fields pass through both extracted checker modules.
use slime_check::check_module;
use slime_diagnostics::{FileId, Severity};
use slime_hir::{lower_module, ModuleId};
use slime_syntax::parse;

#[test]
fn linear_diagnostics_name_the_payload_and_underline_its_pattern() {
    let prelude = r#"
@linear struct Ticket { id: i32 }
struct Mail { seq: i64, payload: Option<(Ticket, i32)> }
"#;
    let omitted = "Mail { seq, .. }";
    for (pattern, blame, message) in [
        (
            omitted,
            omitted,
            "pattern `..` omits `@linear` field `payload` of type `Option<(Ticket, i32)>`",
        ),
        (
            "Mail { seq, payload: _ }",
            "_",
            "wildcard pattern `_` discards `@linear` value of type `Option<(Ticket, i32)>`",
        ),
        ("Mail { seq, payload }", "", ""),
    ] {
        let (result, body) = if message.is_empty() {
            ("(i64, Option<(Ticket, i32)>)", "(seq, payload)")
        } else {
            ("i64", "seq")
        };
        let source = format!(
            "{prelude}fn accept(take mail: Mail) -> {result} {{ let {pattern} = mail; {body} }}"
        );
        let parsed = parse(FileId(17), &source);
        assert!(!parsed.diagnostics.has_errors(), "{:?}", parsed.diagnostics);
        let hir = lower_module(ModuleId(0), &parsed.module);
        assert!(!hir.diagnostics.has_errors(), "{:?}", hir.diagnostics);
        let errors: Vec<_> = check_module(&hir)
            .diagnostics
            .into_vec()
            .into_iter()
            .filter(|d| d.severity == Severity::Error)
            .collect();
        if message.is_empty() {
            assert!(errors.is_empty(), "{errors:?}");
            continue;
        }
        assert_eq!(errors.len(), 1, "{errors:?}");
        let error = &errors[0];
        assert_eq!(
            error.code.map(|code| code.as_str()),
            Some("E_LINEAR_UNCONSUMED")
        );
        assert_eq!(error.message, message);
        let span = error.labels[0].span;
        assert_eq!(span.file, FileId(17));
        assert_eq!(&source[span.start as usize..span.end as usize], blame);
    }
}
