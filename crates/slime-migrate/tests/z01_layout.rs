//! Fixed Rust sizes must remain constants in Slime array and value contexts.
use slime_migrate::{translate_source, MigrateOptions};

fn translate(code: &str) -> String {
    translate_source(code, "src/lib.rs", &MigrateOptions::default())
        .expect("translate layout fixture")
        .slime_source
}

#[test]
fn aliases_groups_and_nested_arrays() {
    let output = translate(
        r#"
use core::mem::{self, size_of as width};
type Chunk = u32;
type Row = [Chunk; 3];
const BITS: usize = 8 * mem::size_of::<Chunk>();
pub fn answer() -> usize {
    BITS + width::<[Row; 2]>() + std::mem::size_of::<bool>()
}
"#,
    );
    assert!(output.contains("8 * 4usize"), "{output}");
    assert!(output.contains("24usize + 1usize"), "{output}");
}

#[test]
fn distinct_abis_and_shadowed_paths_are_retained() {
    let output = translate(
        r#"
mod mem { pub fn size_of<T>() -> usize { 73 } }
fn size_of<T>() -> usize { 91 }
type Lane = u64;
pub fn opaque<Lane>() -> usize {
    mem::size_of::<u8>() + size_of::<u32>() + core::mem::size_of::<Lane>()
        + std::mem::size_of::<usize>() + std::mem::size_of::<&u32>()
}
"#,
    );
    assert_eq!(output.matches("size_of.").count(), 5, "{output}");
}

#[test]
fn keep_target_dependent_arrays_and_module_local_lookalikes() {
    let output = translate(
        r#"
use std::mem as memory;
type Fixed = [u16; 5];
pub fn count() -> usize { memory::size_of::<Fixed>() }
pub fn open<const N: usize>() -> usize { memory::size_of::<[u8; N]>() }
mod child {
    mod memory { pub fn size_of<T>() -> usize { 87 } }
    pub fn measure() -> usize { memory::size_of::<u8>() }
}
"#,
    );
    assert!(output.contains("10usize"), "{output}");
    assert_eq!(output.matches("memory.size_of.").count(), 2, "{output}");
}
