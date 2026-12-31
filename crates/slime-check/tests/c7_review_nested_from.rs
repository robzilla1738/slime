//! Nested pattern and closure names must be unwound in reverse order.
use slime_check::check_module;
use slime_diagnostics::FileId;
use slime_hir::{lower_module, ModuleId};

fn errors(sibling: &str, after: &str) -> Vec<String> {
    let src = format!(
        r#"
struct Cell {{ origin: i32 }}
fn run(origin: i32, value: Option<Cell>) -> i32 {{
    let result = match value {{
        Some(Cell {{ origin }}) => {{
            let reader = |origin: i32| {{
                let saved: i32 from origin = origin
                saved
            }}
            let first: i32 from origin = origin
            let again: i32 from first = first
            again
        }},
        None => {{
            let fallback: i32 from {sibling} = 0i32
            fallback
        }},
    }}
    let final_value: i32 from {after} = result
    final_value
}}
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
        .map(|d| {
            assert_eq!(d.code.expect("diagnostic code").as_str(), "E0409", "{d:?}");
            d.message
        })
        .collect()
}

#[test]
fn matching_and_closure_shadowing_restore_outer_parameter() {
    assert_eq!(errors("origin", "origin"), Vec::<String>::new());
}

#[test]
fn unrelated_inner_names_expire_in_sibling_and_after_the_match() {
    for inner in ["reader", "saved", "first", "again"] {
        let messages = errors(inner, inner);
        assert_eq!(messages.len(), 2, "{messages:?}");
        for name in ["fallback", "final_value"] {
            assert!(
                messages
                    .iter()
                    .any(|m| m.contains(inner) && m.contains(name)),
                "{messages:?}"
            );
        }
    }
}
