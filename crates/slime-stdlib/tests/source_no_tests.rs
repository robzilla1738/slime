//! Verifies build-time `source_no_tests` stripping across every bundled `std` module.

use slime_diagnostics::SourceMap;
use slime_stdlib::{get_module, ALL_MODULES};
use slime_syntax::ast::ItemKind;
use slime_syntax::parse_with_edition;

#[test]
fn source_no_tests_preserves_ast_bytes_and_spans_for_all_std_modules() {
    assert_eq!(ALL_MODULES.len(), 54, "expected 54 std modules");

    for module in ALL_MODULES {
        assert_eq!(
            module.source_no_tests.len(),
            module.source.len(),
            "{}: byte length mismatch",
            module.path
        );

        let orig_newlines: Vec<(usize, u8)> = module
            .source
            .bytes()
            .enumerate()
            .filter(|&(_, b)| b == b'\n' || b == b'\r')
            .collect();
        let stripped_newlines: Vec<(usize, u8)> = module
            .source_no_tests
            .bytes()
            .enumerate()
            .filter(|&(_, b)| b == b'\n' || b == b'\r')
            .collect();
        assert_eq!(
            stripped_newlines, orig_newlines,
            "{}: newline byte offsets changed",
            module.path
        );

        let mut sources = SourceMap::new();
        let file = sources.add_file(module.path, module.source);

        let full = parse_with_edition(file, module.source, module.edition);
        assert!(
            !full.diagnostics.has_errors(),
            "{}: full parse failed: {:?}",
            module.path,
            full.diagnostics
        );
        let stripped = parse_with_edition(file, module.source_no_tests, module.edition);
        assert!(
            !stripped.diagnostics.has_errors(),
            "{}: stripped parse failed: {:?}",
            module.path,
            stripped.diagnostics
        );

        assert!(
            stripped
                .module
                .items
                .iter()
                .all(|item| !matches!(item.kind, ItemKind::Test(_))),
            "{}: ItemKind::Test survived source_no_tests",
            module.path
        );

        let expected: Vec<_> = full
            .module
            .items
            .into_iter()
            .filter(|item| !matches!(item.kind, ItemKind::Test(_)))
            .collect();
        assert_eq!(
            stripped.module.items.len(),
            expected.len(),
            "{}: non-test item count mismatch",
            module.path
        );

        for (idx, (actual_item, expected_item)) in
            stripped.module.items.iter().zip(&expected).enumerate()
        {
            assert_eq!(
                actual_item.span, expected_item.span,
                "{}: item #{idx} span mismatch",
                module.path
            );
            let (_, actual_start, actual_end) = sources
                .locate(actual_item.span)
                .expect("locate stripped item span");
            let (_, expected_start, expected_end) = sources
                .locate(expected_item.span)
                .expect("locate full item span");
            assert_eq!(
                (actual_start.line, actual_start.column, actual_end.line, actual_end.column),
                (expected_start.line, expected_start.column, expected_end.line, expected_end.column),
                "{}: item #{idx} line/col mismatch",
                module.path
            );
            assert_eq!(
                actual_item, expected_item,
                "{}: item #{idx} AST mismatch",
                module.path
            );
        }
    }

    for name in ["utf8", "str", "http"] {
        let module = get_module(name).expect("module exists");
        let orig_non_ws = module.source.bytes().filter(|b| !b.is_ascii_whitespace()).count();
        let stripped_non_ws = module
            .source_no_tests
            .bytes()
            .filter(|b| !b.is_ascii_whitespace())
            .count();
        assert!(
            stripped_non_ws < orig_non_ws,
            "std/{name}.slime tests were not blanked"
        );
    }
}
