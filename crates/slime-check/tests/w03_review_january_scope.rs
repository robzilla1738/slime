//! A fork may update its own world or a fresh local. Neither a helper
//! nor a projected receiver should grant write access to a parent binding.
use slime_check::check_module;
use slime_diagnostics::{FileId, Severity};
use slime_hir::{lower_module, ModuleId};

fn errors(body: &str) -> Vec<String> {
    let source = format!(
        r#"
@copy
struct Counter {{ amount: u64 }}
impl Counter {{
    fn bump(mut self) {{ self.amount += 1u64 }}
}}
fn consume(take list: Vec<u64>) {{ let _ = list.len() }}
fn inc(mut value: u64) {{ value += 1u64 }}
pub fn main() {{
    let mut bank = Counter {{ amount: 7u64 }}
    let mut cache: Vec<u64> = Vec.new()
    let mut values = [0u64, 0u64]
    let _ = forks(Counter {{ amount: 4u64 }}, 2u64) |mut state, index| {{
        {body}
    }}
    bank.bump()
    inc(mut values[0usize])
}}
"#
    );
    let syntax = slime_syntax::parse_with_edition(FileId(0), &source, slime_syntax::Edition::V05);
    assert!(!syntax.diagnostics.has_errors(), "{:?}", syntax.diagnostics);
    let hir = lower_module(ModuleId(0), &syntax.module);
    assert!(!hir.diagnostics.has_errors(), "{:?}", hir.diagnostics);
    check_module(&hir)
        .diagnostics
        .as_slice()
        .iter()
        .filter(|d| d.severity == Severity::Error)
        .map(|d| format!("{:?} {}", d.code, d.message))
        .collect()
}

#[test]
fn local_shadow_and_post_fork_writes_are_isolated() {
    let result = errors(
        r#"
        let mut bank = Counter { amount: index }
        bank.bump()
        state.amount += bank.amount
        inc(mut state.amount)
    "#,
    );
    assert!(result.is_empty(), "{result:?}");
}

#[test]
fn parent_method_call_is_rejected() {
    let result = errors("if index == 0u64 { bank.bump() }");
    assert!(
        result.iter().any(|error| error.contains("E0421")),
        "{result:?}"
    );
}

#[test]
fn helper_must_not_borrow_parent_array_cells() {
    let result = errors("inc(mut values[index.to_usize()])");
    assert!(
        result.iter().any(|error| error.contains("E0421")),
        "{result:?}"
    );
}

#[test]
fn nested_fork_cannot_mutate_the_enclosing_lane() {
    let result = errors(
        r#"
        let _ = forks(5u64, 2u64) |mut inner, j| {
            if j == 1u64 { state.bump() }
            inner += j
        }
    "#,
    );
    assert!(
        result.iter().any(|error| error.contains("E0421")),
        "{result:?}"
    );
}

#[test]
fn nested_closure_must_not_write_the_parent() {
    let result = errors(
        r#"
        let mut add: FnMut(u64) -> u64 = |x| { bank.amount += x; bank.amount }
        state.amount = add(index)
    "#,
    );
    assert!(
        result.iter().any(|error| error.contains("E0421")),
        "{result:?}"
    );
}

#[test]
fn steps_must_not_mutate_or_consume_the_parent_vector() {
    for body in ["cache.push(index)", "consume(take cache)"] {
        let result = errors(body);
        assert!(
            result.iter().any(|error| error.contains("E0421")),
            "{body} {result:?}"
        );
    }
}
