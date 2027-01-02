//! Both pre-existing lookup conversions must require the same type proof.
use slime_migrate::{translate_source, MigrateOptions};

#[test]
fn reject_range_lookups_and_preserve_known_collection_imports() {
    let module = translate_source(
        r#"
use std::collections::{HashMap, BTreeMap};
fn bounds(x: &[i32]) -> Option<&[i32]> { x.get(..).as_ref().copied() }
fn keys(x: &HashMap<i32, i32>) -> Option<i32> { x.get(&3).copied() }
fn end(x: &Vec<i32>) -> Option<i32> { (x.last()).cloned() }
fn pick(x: &Vec<i32>, index: usize) -> Option<i32> { (x.get(index)).copied() }
"#,
        "src/lib.rs",
        &MigrateOptions::default(),
    )
    .expect("translate standard collection lookups");
    assert_eq!(module.functions.len(), 4);
    assert!(!module.functions[0].clean);
    for f in &module.functions[1..] {
        assert!(f.clean, "{f:?}");
    }
    assert!(
        module
            .slime_source
            .contains("x.get(x.len().saturating_sub(1usize))"),
        "{}",
        module.slime_source
    );
}

#[test]
fn parenthesized_alias_cannot_find_an_alternate_rewrite() {
    let module = translate_source(
        "use other::Container as Vec; fn by_key(x: &Vec<i32>) -> Option<i32> { (x.get(3)).copied() }",
        "src/lib.rs", &MigrateOptions::default()
    ).expect("translate custom lookup");
    assert!(module.functions[0]
        .diag_codes
        .iter()
        .any(|c| c == "M_CLONED_COPIED"));
}
