//! Linearity belongs to a fully instantiated type and to its declaring module.
use slime_check::check_module;
use slime_diagnostics::{FileId, Severity};
use slime_hir::{lower_module, ModuleId};

fn assert_diagnostics(source: &str, expected: &[&str]) {
    let parsed = slime_syntax::parse(FileId(0), source);
    assert!(!parsed.diagnostics.has_errors(), "{:?}", parsed.diagnostics);
    let hir = lower_module(ModuleId(0), &parsed.module);
    assert!(!hir.diagnostics.has_errors(), "{:?}", hir.diagnostics);
    let result = check_module(&hir);
    let codes: Vec<_> = result
        .diagnostics
        .as_slice()
        .iter()
        .filter(|d| d.severity == Severity::Error)
        .map(|d| d.code.expect("diagnostic code").as_str())
        .collect();
    assert_eq!(codes, expected, "{source}\n{:?}", result.diagnostics);
}

#[test]
fn generic_arguments_are_distinct_in_both_orders() {
    for params in [
        "take x: Wrap<i32>, take y: Wrap<Ticket>",
        "take y: Wrap<Ticket>, take x: Wrap<i32>",
    ] {
        let source = format!("@linear\nstruct Ticket {{ id: i32 }}\nstruct Wrap<T> {{ item: T }}\nfn leak({params}) {{ }}");
        assert_diagnostics(&source, &["E_LINEAR_UNCONSUMED"]);
    }
}

#[test]
fn same_declaration_indices_in_different_modules() {
    for (annotation, expected) in [
        ("", &[][..]),
        ("@linear", &["E_LINEAR_UNCONSUMED"][..]),
        ("", &[][..]),
    ] {
        let source = format!(
            r#"
@linear
struct Other {{ id: i32 }}
{annotation}
struct Ticket {{ id: i32 }}
struct Holder {{ token: Ticket }}
fn keep(take a: Holder, take b: Holder) -> Holder {{
    a
}}
"#
        );
        assert_diagnostics(&source, expected);
    }
}
