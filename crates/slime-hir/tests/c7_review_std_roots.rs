//! Match the full parser after pruning for simultaneous imports and implicit helpers.
use slime_diagnostics::FileId;
use slime_hir::{prune_std_items, resolve_std_import, resolve_std_module, StdItemFilter};
use std::collections::BTreeSet;

fn names(xs: &[&str]) -> BTreeSet<String> {
    xs.iter().map(|s| (*s).to_owned()).collect()
}

fn compare(module: &str, roots: &[&str], calls: &[&str], helpers: &[&str]) {
    let seeds = names(roots);
    let referenced_methods = names(calls);
    let required_helpers = names(helpers);
    let full = resolve_std_module(module, FileId(0)).expect("embedded library");
    let indexed = resolve_std_import(module, &seeds, None).expect("indexed library");
    let prune = |parsed: slime_syntax::ParseResult| {
        assert!(parsed.diagnostics.is_empty());
        prune_std_items(
            parsed.module.items,
            StdItemFilter::Reachable {
                seeds: &seeds,
                referenced_methods: &referenced_methods,
                required_helpers: &required_helpers,
            },
        )
    };
    let (expected, calls) = prune(full);
    let (actual, discovered) = prune(indexed);
    assert!(!expected.is_empty(), "empty control for {module}");
    assert_eq!(calls, discovered);
    assert_eq!(actual.len(), expected.len());
    for (a, b) in actual.iter().zip(expected.iter()) {
        assert_eq!(a.span, b.span);
        assert!(a == b, "{module} at {:?}", b.span);
    }
}

#[test]
fn union_of_disjoint_http_roots_keeps_methods_and_dependencies() {
    compare(
        "http",
        &[
            "Method",
            "parse_content_length",
            "write_response_to_stream",
            "Reply",
        ],
        &["from_bytes", "is_idempotent", "reject"],
        &[],
    );
}

#[test]
fn calls_without_explicit_imports_keep_intrinsic_helpers() {
    compare(
        "collections",
        &[],
        &["sort_by_key", "sort_unstable"],
        &["stable_order", "sort_unstable"],
    );
    compare("map", &[], &["remove"], &["erase_index"]);
}
