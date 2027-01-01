//! Rust resolves names from the whole module, including later imports.
use slime_migrate::{translate_source, MigrateOptions};

fn translate(src: &str) -> String {
    translate_source(src, "binding.rs", &MigrateOptions::default())
        .expect("valid Rust source")
        .slime_source
}

#[test]
fn later_alias_changes_the_meaning_of_an_earlier_core_path() {
    let src = r#"
mod substitute {
    pub mod mem { pub const fn size_of<T>() -> usize { 61 } }
}
use core::mem::size_of as width;
use substitute as core;
pub const CUSTOM: usize = width::<u8>();
"#;
    let emitted = translate(src);
    assert!(emitted.contains("const CUSTOM:"), "{emitted}");
    // Rust's width here is a user function returning 61.
    assert!(!emitted.contains("CUSTOM: usize = 1usize"), "{emitted}");
}

#[test]
fn wildcard_import_can_replace_a_primitive_name() {
    let src = r#"
mod scalar {
    #[allow(non_camel_case_types)]
    pub type u8 = [u16; 3];
}
use scalar::*;
pub const WIDTH: usize = std::mem::size_of::<u8>();
"#;
    let emitted = translate(src);
    assert!(emitted.contains("const WIDTH:"), "{emitted}");
    // The array alias occupies six bytes, not one.
    assert!(!emitted.contains("WIDTH: usize = 1usize"), "{emitted}");
}

#[test]
fn nested_fixed_arrays_fold_and_nested_machine_words_do_not() {
    let emitted = translate(
        r#"
pub const FIXED: usize = std::mem::size_of::<[[i32; 3]; 2]>();
pub const DYNAMIC: usize = std::mem::size_of::<[usize; 5]>();
"#,
    );
    assert!(emitted.contains("FIXED: usize = 24usize"), "{emitted}");
    let dynamic = emitted
        .lines()
        .find(|line| line.contains("const DYNAMIC:"))
        .expect("word array");
    assert!(dynamic.contains("size_of"), "{emitted}");
}
