//! Ownership across divergent let-else fallbacks.
use slime_check::check_module;
use slime_diagnostics::{Diagnostic, SourceMap};
use slime_hir::{lower_module, HirModule, ModuleId};
use slime_syntax::parse;

fn lower(src: &str) -> HirModule {
    let mut sources = SourceMap::new();
    let file = sources.add_file("moves.slime", src);
    let parsed = parse(file, src);
    assert!(
        !parsed.diagnostics.has_errors(),
        "unexpected parse errors in:\n{src}\n{:?}",
        parsed.diagnostics
    );
    let hir = lower_module(ModuleId(0), &parsed.module);
    assert!(
        !hir.diagnostics.has_errors(),
        "unexpected HIR errors in:\n{src}\n{:?}",
        hir.diagnostics
    );
    hir
}

fn check_errors(src: &str) -> Vec<Diagnostic> {
    let hir = lower(src);
    check_module(&hir)
        .diagnostics
        .into_vec()
        .into_iter()
        .filter(|d| d.is_error())
        .collect()
}

#[test]
fn returning_mismatch_does_not_consume_success_inputs() {
    let errors = check_errors(include_str!("let_else_moves.slime"));
    assert!(errors.is_empty(), "{errors:?}");
}

#[test]
fn moves_on_reachable_paths_still_count() {
    for body in [
        "let .Ok(n) = consume(v) else { return 0usize }; v.len() + n",
        "let .Ok(n) = opt else { let gone = v; return v.len() }; n",
        "let .Ok(n) = opt else { return 0usize }; let gone = v; v.len() + n",
        "loop { let .Ok(n) = opt else { let gone = v; break }; return n }; v.len()",
    ] {
        let errors = check_errors(&format!(
            "fn consume(take v: Vec<u8>) -> Result<usize, ()> {{ Ok(v.len()) }}
             fn f(take v: Vec<u8>, opt: Result<usize, ()>) -> usize {{ {body} }}"
        ));
        assert!(
            errors
                .iter()
                .any(|d| d.code.map(|c| c.as_str()) == Some("E0407")),
            "{body}: {errors:?}"
        );
    }
}
