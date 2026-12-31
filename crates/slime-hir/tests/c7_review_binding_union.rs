//! Exact source and retained syntax across multi-name imports.
use slime_diagnostics::SourceMap;
use slime_hir::{
    prune_std_items, resolve_std_bindings, resolve_std_module_with_sources, StdItemFilter,
};
use std::collections::BTreeSet;

#[test]
fn private_public_unknown_and_transitive_names_keep_spans() {
    for (name, requested) in [
        (
            "http",
            [
                "is_tchar",
                "header_name_eq",
                "default_pool_options",
                "unknown",
            ],
        ),
        (
            "http",
            [
                "is_valid_header_name",
                "to_lower_ascii",
                "status_class",
                "unknown",
            ],
        ),
        (
            "utf8",
            [
                "escape_json_bytes",
                "gcb_class",
                "utf8_encoded_len",
                "unknown",
            ],
        ),
        (
            "utf8",
            [
                "finish_utf8_chunk",
                "Utf8Decoder",
                "text_metrics_slice",
                "unknown",
            ],
        ),
    ] {
        let seeds: BTreeSet<_> = requested.map(String::from).into_iter().collect();
        let mut full = SourceMap::new();
        let mut lean = SourceMap::new();
        let oracle = resolve_std_module_with_sources(name, &mut full).expect("whole module");
        let actual = resolve_std_bindings(name, &seeds, Some(&mut lean)).expect("named bindings");
        assert!(actual.diagnostics.is_empty());
        assert!(oracle.diagnostics.is_empty());
        assert!(full
            .files()
            .map(|f| (f.name(), f.source()))
            .eq(lean.files().map(|f| (f.name(), f.source()))));
        let empty = BTreeSet::new();
        let filter = || StdItemFilter::Reachable {
            seeds: &seeds,
            referenced_methods: &empty,
            required_helpers: &empty,
        };
        let expected = prune_std_items(oracle.module.items, filter());
        let kept = prune_std_items(actual.module.items, filter());
        assert!(expected.0.len() >= 3);
        assert_eq!(expected.1, kept.1);
        assert_eq!(expected.0.len(), kept.0.len());
        for (i, (a, b)) in expected.0.iter().zip(&kept.0).enumerate() {
            assert!(a == b, "{name} item {i} differs for {requested:?}");
        }
    }
}
