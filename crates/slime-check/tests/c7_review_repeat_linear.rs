//! A single checker sees repeated plain and generic uses of the same declarations.
use slime_check::check_module;
use slime_diagnostics::{FileId, Severity};
use slime_hir::{lower_module, ModuleId};

fn check(source: &str, leaked: &[&str]) {
    let source = format!(
        r#"
@linear
struct Ticket {{ id: i32 }}
struct Slot<T> {{ item: T }}
enum Status {{ Empty, Held(Slot<Ticket>) }}
struct Bag {{ status: Status }}
struct Parcel {{ bag: Bag }}
struct Label {{ value: Slot<i32> }}
{source}
"#
    );
    let parsed = slime_syntax::parse(FileId(0), &source);
    assert!(!parsed.diagnostics.has_errors(), "{:?}", parsed.diagnostics);
    let hir = lower_module(ModuleId(0), &parsed.module);
    assert!(!hir.diagnostics.has_errors(), "{:?}", hir.diagnostics);
    let checked = check_module(&hir);
    let errors: Vec<_> = checked
        .diagnostics
        .as_slice()
        .iter()
        .filter(|d| d.severity == Severity::Error)
        .collect();
    assert_eq!(errors.len(), leaked.len(), "{errors:?}");
    for (diagnostic, local) in errors.iter().zip(leaked) {
        assert_eq!(
            diagnostic.code.expect("diagnostic code").as_str(),
            "E_LINEAR_UNCONSUMED"
        );
        assert!(
            diagnostic.message.contains(&format!("`{local}`")),
            "{diagnostic:?}"
        );
    }
}

#[test]
fn repeated_generic_arguments_and_named_containers_keep_the_right_obligations() {
    check("fn keep(take plain: Slot<i32>, take closed: Slot<Ticket>, take first: Parcel, take label: Label, take other: Slot<Ticket>, take second: Parcel, take extra: Slot<i32>) -> Parcel { first }",&["closed","other","second"]);
    check("fn keep(take first: Parcel, take held: Slot<Ticket>, take ordinary: Slot<i32>, take second: Parcel, take label: Label, take more: Slot<i32>) -> Slot<Ticket> { held }",&["first","second"]);
}

#[test]
fn non_linear_containers_stay_unrestricted_after_a_taken_return() {
    check("fn keep(take first: Parcel, take label: Label, take extra: Label, take again: Slot<i32>) -> Parcel { first }",&[]);
}
