//! A caller can determine a nested argument after an earlier bounded call.
//! The impl probe must never interpret a caller's variable as its own.
use slime_check::{check_module_with_edition, Edition};
use slime_diagnostics::SourceMap;
use slime_hir::{lower_module, ModuleId};
use slime_syntax::parse;

fn errors(implementation: &str, entry: &str, ty: &str) -> Vec<String> {
    let src = format!(
        r#"
struct Row<T> {{ entry: Option<T> }}
trait Count {{ fn count(self) -> usize }}
{implementation} {{ fn count(self) -> usize {{ 5usize }} }}
fn total<K: Count>(k: K) -> usize {{ k.count() }}
fn main() {{
    let first = 1
    let second = 2
    let row = Row {{ entry: {entry} }}
    assert total(row) == 5usize
    let assigned: Row<{ty}> = row
}}
"#
    );
    let mut sources = SourceMap::new();
    let parsed = parse(sources.add_file("late.slime", &src), &src);
    assert!(!parsed.diagnostics.has_errors(), "{:?}", parsed.diagnostics);
    let hir = lower_module(ModuleId(0), &parsed.module);
    assert!(!hir.diagnostics.has_errors(), "{:?}", hir.diagnostics);
    check_module_with_edition(&hir, Edition::V05)
        .diagnostics
        .into_vec()
        .into_iter()
        .filter(|d| d.is_error())
        .map(|d| d.code.expect("error code").as_str().to_string())
        .collect()
}

#[test]
fn concrete_control() {
    assert!(errors("impl Count for Row<u8>", ".Some(0u8)", "u8").is_empty());
    assert_eq!(
        errors("impl Count for Row<u8>", ".Some(0u64)", "u64"),
        ["E0318"]
    );
}

#[test]
fn generic_and_specialized_impls_follow_late_input() {
    assert!(errors("impl<T> Count for Row<T>", ".None", "u64").is_empty());
    assert!(errors("impl Count for Row<u8>", ".None", "u8").is_empty());
    assert!(errors("impl Count for Row<u8>", ".Some(1)", "u8").is_empty());
}

#[test]
fn a_different_late_input_still_rejects_the_specialization() {
    assert_eq!(errors("impl Count for Row<u8>", ".None", "u64"), ["E0318"]);
}
