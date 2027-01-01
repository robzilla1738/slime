//! Exercise the shared optional lookup dispatch through compound imports and aliases.
use slime_migrate::{translate_source, MigrateOptions};

#[test]
fn standard_collection_imports_do_not_obscure_slice_boundaries() {
    let source = r#"
use std::{collections::{BTreeSet, HashMap}, vec::Vec};
type Offset = usize;
pub fn pick(data: &[i32], offset: Offset) -> i32 {
    let last = ((data.last())).cloned().unwrap_or(-7);
    ((data.get((offset)))).copied().unwrap_or(last)
}
#[test]
fn edges() {
    assert_eq!(pick(&[], 0), -7);
    assert_eq!(pick(&[9, 3], 0), 9);
    assert_eq!(pick(&[9, 3], 2), 3);
}
"#;
    let module = translate_source(source, "src/lib.rs", &MigrateOptions::default()).expect("parse");
    assert_eq!(module.clean_prod_fn_count(), 1, "{module:#?}");
    assert!(!module.slime_source.contains(".copied("), "{module:#?}");
    assert!(!module.slime_source.contains(".cloned("), "{module:#?}");
    assert!(
        module.slime_source.contains(".saturating_sub(1usize)"),
        "{module:#?}"
    );
}

#[test]
fn group_with_hidden_trait_cannot_prove_slice_dispatch() {
    let source = r#"
use external::{Thing, Override as _};
pub fn pick(data: &Vec<i32>) -> Option<i32> {
    (data.first()).copied()
}
"#;
    let module = translate_source(source, "src/lib.rs", &MigrateOptions::default()).expect("parse");
    assert_eq!(module.clean_prod_fn_count(), 0, "{module:#?}");
    assert!(!module.slime_source.contains(".get(0usize)"), "{module:#?}");
}
