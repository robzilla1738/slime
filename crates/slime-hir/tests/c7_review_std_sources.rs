//! An editor may have a placeholder under an embedded source ID. Bindings must
//! recover the original library text without changing a retained revision.
use std::collections::BTreeSet;

use slime_diagnostics::{FileId, SourceMap};
use slime_hir::{
    resolve_std_bindings, resolve_std_bindings_ast, resolve_std_import, resolve_std_module,
};
use slime_syntax::token::TriviaKind;

#[test]
fn mixed_roots_refresh_only_the_reserved_source_and_keep_full_tooling_tokens() {
    for name in ["http", "utf8"] {
        let module = slime_stdlib::ALL_MODULES
            .iter()
            .find(|m| m.name == name)
            .expect("embedded");
        let full = resolve_std_module(name, FileId(0)).expect("complete module");
        let id = full.module.span.file;
        let mut retained = SourceMap::new();
        let user = retained.add_file(module.path, "user file with the same name");
        retained
            .add_file_with_id(id, "placeholder", "stale text")
            .expect("placeholder");
        let mut current = retained.clone();
        for roots in [
            vec!["to_lower_ascii", "missing"],
            vec!["*", "to_lower_ascii"],
            vec![],
        ] {
            let requests = roots.iter().map(|s| s.to_string()).collect::<BTreeSet<_>>();
            let parsed = resolve_std_bindings(name, &requests, None).expect("tooling");
            let ast =
                resolve_std_bindings_ast(name, &requests, Some(&mut current)).expect("compiler");
            assert_eq!(ast.module, parsed.module, "{name} {roots:?}");
            assert_eq!(ast.diagnostics.as_slice(), parsed.diagnostics.as_slice());
            let library = current.get(id).expect("registered source");
            assert_eq!(library.source(), module.source());
            assert_eq!(library.name(), module.path);
            assert_eq!(
                current.get(user).expect("user").source(),
                "user file with the same name"
            );
            assert_eq!(
                retained.get(id).expect("old revision").source(),
                "stale text"
            );
            let signatures = resolve_std_import(name, &requests, None).expect("signatures");
            for tooling in [&parsed, &signatures] {
                assert!(tooling
                    .tokens
                    .iter()
                    .flat_map(|t| &t.leading_trivia)
                    .any(|trivia| trivia.kind == TriviaKind::Whitespace));
                if requests.contains("*") {
                    assert_eq!(tooling.tokens, full.tokens);
                    assert_eq!(tooling.module, full.module);
                }
            }
        }
        assert!(
            resolve_std_bindings_ast("not_a_module", &BTreeSet::new(), Some(&mut current))
                .is_none()
        );
        assert_eq!(
            current.get(id).expect("existing library").source(),
            module.source()
        );
    }
}
