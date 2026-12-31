//! Standard binding must preserve source identities, recovered nodes, and diagnostics.
use slime_diagnostics::SourceMap;
use slime_hir::{resolve_std_bindings, resolve_std_bindings_ast};
use std::collections::BTreeSet;

#[test]
fn compiler_and_lossless_imports_agree_on_globs_implicit_and_named_roots() {
    for module in slime_stdlib::ALL_MODULES {
        let glob = BTreeSet::from(["*".to_owned()]);
        let full = resolve_std_bindings(module.name, &glob, None).expect("bundled module");
        let tokens = slime_syntax::parse_with_edition(
            full.module.span.file,
            &module.source_no_tests(),
            module.edition,
        )
        .tokens;
        assert_eq!(full.tokens, tokens, "tooling tokens for {}", module.name);
        let names = match module.name {
            "http" => ["write_response_to_stream", "HttpServerResp"],
            "utf8" => ["to_lower_ascii", "not_a_binding"],
            _ => ["missing_one", "missing_two"],
        };
        for roots in [glob, BTreeSet::new(), names.map(str::to_owned).into()] {
            let expected = resolve_std_bindings(module.name, &roots, None).expect("lossless");
            let mut sources = SourceMap::new();
            let actual = resolve_std_bindings_ast(module.name, &roots, Some(&mut sources))
                .expect("compiler import");
            assert_eq!(actual.module, expected.module, "{} {roots:?}", module.name);
            assert_eq!(
                actual.diagnostics.as_slice(),
                expected.diagnostics.as_slice()
            );
            assert_eq!(
                sources
                    .get(actual.module.span.file)
                    .expect("source")
                    .source(),
                module.source()
            );
        }
    }
    assert!(resolve_std_bindings_ast("missing_module", &BTreeSet::new(), None).is_none());
}
