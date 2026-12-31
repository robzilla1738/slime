//! Resolving one method call must not specialize the next receiver.
use slime_check::{check_module, CheckSigCache};
use slime_diagnostics::FileId;
use slime_hir::{lower_module, ModuleId};

fn check(body: &str) -> Vec<String> {
    let src = format!(
        r#"
trait Compare {{
    fn compare(self, other: Self) -> i32 {{ 1i32 }}
}}
@copy
struct Left {{ v: i32 }}
@copy
struct Right {{ v: i32 }}
impl Compare for Left {{}}
impl Compare for Right {{}}
fn test(a: Left, b: Right) -> i32 {{ {body} }}
"#
    );
    let parsed = slime_syntax::parse(FileId(0), &src);
    assert!(!parsed.diagnostics.has_errors(), "{:?}", parsed.diagnostics);
    let hir = lower_module(ModuleId(0), &parsed.module);
    assert!(!hir.diagnostics.has_errors(), "{:?}", hir.diagnostics);
    check_module(&hir)
        .diagnostics
        .into_vec()
        .into_iter()
        .filter(|d| d.is_error())
        .map(|d| d.message)
        .collect()
}

#[test]
fn trait_specialization_is_isolated() {
    for body in [
        "a.compare(a) + b.compare(b) + a.compare(a)",
        "b.compare(b) + a.compare(a) + b.compare(b)",
    ] {
        assert_eq!(check(body), Vec::<String>::new());
    }
    for body in [
        "a.compare(a) + b.compare(a) + a.compare(a)",
        "b.compare(b) + a.compare(b) + b.compare(b)",
    ] {
        let errors = check(body);
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(
            errors[0].contains("Left") && errors[0].contains("Right"),
            "{errors:?}"
        );
    }
}

#[test]
fn cache_retains_public_thread_safety() {
    fn transferable<T: Send + Sync>() {}
    transferable::<CheckSigCache>();
}
