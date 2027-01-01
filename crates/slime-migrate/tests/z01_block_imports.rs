//! Leave opaque or conditional Rust imports visible for manual resolution.
use slime_migrate::{translate_source, MigrateOptions};

#[test]
fn conditional_and_unknown_imports_keep_their_diagnostic() {
    let module = translate_source(
        r#"
mod a { pub fn value() -> i32 { 41 } }
pub fn answer() -> i32 {
    #[cfg(feature = "a")]
    use crate::a::value;
    #[cfg(not(feature = "a"))]
    use dep::value;
    value()
}
pub fn another() -> i32 {
    use dep::other;
    other()
}
"#,
        "lib.rs",
        &MigrateOptions::default(),
    )
    .expect("valid syntax");
    assert_eq!(module.clean_prod_fn_count(), 0, "{module:#?}");
    assert!(module.diagnostics.iter().all(|d| d.code == "M_BLOCK_IMPORT"));
    assert!(module.slime_source.contains("use dep.other"));
    assert!(!module.slime_source.contains("__block_"));
}
