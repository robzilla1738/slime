//! A divergent edge carries moves only for places that can outlive that iteration.
use slime_check::check_module;
use slime_diagnostics::{Diagnostic, SourceMap};
use slime_hir::{lower_module, ModuleId};
use slime_syntax::parse;

fn errors(src: &str) -> Vec<Diagnostic> {
    let mut sources = SourceMap::new();
    let parsed = parse(sources.add_file("loop_join.slime", src), src);
    assert!(!parsed.diagnostics.has_errors(), "{:?}", parsed.diagnostics);
    let hir = lower_module(ModuleId(0), &parsed.module);
    assert!(!hir.diagnostics.has_errors(), "{:?}", hir.diagnostics);
    check_module(&hir)
        .diagnostics
        .into_vec()
        .into_iter()
        .filter(|d| d.is_error())
        .collect()
}

#[test]
fn divergent_moves_of_iteration_local_values_do_not_reach_siblings() {
    let found = errors(include_str!("loop_move_join.slime"));
    assert!(found.is_empty(), "{found:?}");
}

#[test]
fn live_moves_still_rejected() {
    for body in [
        "loop { if b { let gone = v; break }; return 0usize }; v.len()",
        "for i in 0usize..3usize { if b { let gone = v; continue } }; v.len()",
        "loop { let local = v; if b { let gone = local }; return local.len() }",
        "loop { let local = v; loop { if b { let gone = local; break }; return 0usize }; return local.len() }",
    ] {
        assert_move(body);
    }
}

#[test]
fn explicit_alternate_does_not_erase_outer_moves() {
    for body in [
        "loop { if b { let gone = v; break } else { return 0usize } }; v.len()",
        "while b { if b { let gone = v; break } else { assert b } }; v.len()",
        "for i in 0usize..2usize { if b { assert b } else { let gone = v; continue } }; v.len()",
    ] {
        assert_move(body);
    }
}

#[test]
fn back_edge_does_not_revive_an_outer_local() {
    assert_move("for i in 0usize..2usize { if i == 0usize { let gone = v; continue }; return v.len() }; 0usize");
    assert_move("for i in 0usize..2usize { if i == 0usize { let gone = v; continue } else { assert b }; return v.len() }; 0usize");
}

fn assert_move(body: &str) {
    let found = errors(&format!(
        "fn f(take v: Vec<u8>, b: bool) -> usize {{ {body} }}"
    ));
    assert!(
        found
            .iter()
            .any(|d| d.code.map(|c| c.as_str()) == Some("E0407")),
        "{body}: {found:?}"
    );
}
