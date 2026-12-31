//! Local `from` clauses must use the active pattern scope.
use slime_check::check_module;
use slime_diagnostics::FileId;
use slime_hir::{lower_module, ModuleId};

fn check(body: &str, source: &str, expected: Option<&str>) {
    let src = format!(
        r#"
fn test(source: i32, opt: Option<i32>) -> i32 {{
    {body}
    let answer: i32 from {source} = 0i32
    answer
}}
"#
    );
    let parsed = slime_syntax::parse(FileId(0), &src);
    assert!(!parsed.diagnostics.has_errors(), "{:?}", parsed.diagnostics);
    let hir = lower_module(ModuleId(0), &parsed.module);
    assert!(!hir.diagnostics.has_errors(), "{:?}", hir.diagnostics);
    let result = check_module(&hir);
    let errors: Vec<_> = result
        .diagnostics
        .as_slice()
        .iter()
        .filter(|d| d.is_error())
        .collect();
    if let Some(name) = expected {
        assert_eq!(errors.len(), 1, "{src}\n{errors:?}");
        assert_eq!(errors[0].code.expect("error").as_str(), "E0409");
        assert!(errors[0].message.contains(name), "{errors:?}");
    } else {
        assert!(errors.is_empty(), "{src}\n{errors:?}");
    }
}

#[test]
fn binding_lifetime_across_patterns() {
    let arm = r#"
    let marker = match opt {
        Some(bound) => {
            let inner: i32 from bound = bound
            inner
        },
        None => 0i32,
    }
    "#;
    let loop_body = r#"
    for bound in 0i32..2i32 {
        let inner: i32 from bound = bound
    }
    "#;
    let closure = r#"
    let read = |bound: i32| {
        let inner: i32 from bound = bound
        inner
    }
    "#;
    for body in [arm, loop_body, closure] {
        check(body, "source", None);
        check(body, "bound", Some("bound"));
        check(body, "inner", Some("inner"));
    }
}

#[test]
fn nested_rebinding_restores_outer_parameter() {
    let body = r#"
    let marker = match opt {
        Some(source) => {
            for source in 0i32..2i32 {
                let key: i32 from source = source
            }
            let after: i32 from source = source
            after
        },
        None => 0i32,
    }
    "#;
    check(body, "source", None);
    check(body, "key", Some("key"));
}
