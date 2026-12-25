//! Keep the published matrix and target-specific layout contract executable.
use slime_mir::{
    format_matrix_markdown, type_size_align, ElemTypeId, LayoutRule, Module, Type,
    CROSS_BACKEND_SEMANTICS_MATRIX,
};
use std::collections::HashSet;

#[test]
fn matrix_covers_semantic_domains() {
    let markdown = format_matrix_markdown();
    let mut features = HashSet::new();
    for row in CROSS_BACKEND_SEMANTICS_MATRIX {
        assert!(features.insert((row.category, row.feature)));
        assert!(!row.contract.trim().is_empty());
        assert!(
            markdown.contains(&row.feature.replace('|', "\\|")),
            "{}",
            row.feature
        );
    }
    for category in [
        "integer",
        "casts",
        "float",
        "vectors",
        "zst",
        "order",
        "drops",
        "enum",
        "slice",
        "table",
        "capabilities",
    ] {
        assert!(
            features.iter().any(|(domain, _)| *domain == category),
            "{category}"
        );
    }
    for required in [
        "34 CastKinds",
        "F32ToBits",
        "BitsToF32",
        "log2",
        "StaticBytes",
        "Subslice",
        "BufferView",
        "callbacks",
    ] {
        assert!(markdown.contains(required), "missing {required} in matrix");
    }
}

#[test]
fn table_header_sizes_and_strides() {
    let m = Module::new("layouts");
    let table = Type::Table(ElemTypeId(0));
    let pair = Type::Array(Box::new(table.clone()), 2);
    for (rule, bytes, alignment) in [(LayoutRule::Abi, 72, 8), (LayoutRule::Wasm32Abi, 48, 4)] {
        assert_eq!(type_size_align(&m, &table, rule), Some((bytes, alignment)));
        assert_eq!(
            type_size_align(&m, &pair, rule),
            Some((2 * bytes, alignment))
        );
    }
}
