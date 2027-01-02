//! Sequence lookups must dispatch to the standard method before .copied() is erased.
use slime_migrate::{translate_source, MigrateOptions};
use std::{fs, path::Path, process::Command};

fn check(name: &str, rust: &str, expected_clean: bool) {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR"));
    let source = root.join(format!("review_{name}.rs"));
    let bin = source.with_extension(std::env::consts::EXE_EXTENSION);
    fs::write(&source, rust).expect("write Rust oracle");
    assert!(Command::new("rustc")
        .arg("--edition=2021")
        .arg(&source)
        .arg("-o")
        .arg(&bin)
        .status()
        .expect("compile Rust oracle")
        .success());
    assert!(Command::new(bin)
        .status()
        .expect("execute Rust oracle")
        .success());
    let module = translate_source(rust, "src/lib.rs", &MigrateOptions::default())
        .expect("translate sequence reads");
    let sample = module
        .functions
        .iter()
        .find(|f| f.name == "sample")
        .expect("sample function record");
    assert_eq!(
        sample.clean, expected_clean,
        "{:?}\n{}",
        sample, module.slime_source
    );
}

#[test]
fn normal_slice() {
    check(
        "slice",
        r#"
pub fn sample(x: &[u16]) -> Option<u16> { x.last().cloned() }
fn main() {
    assert_eq!(sample(&[]), None);
    assert_eq!(sample(&[8,3]), Some(3));
}
"#,
        true,
    );
}

#[test]
fn trait_first_overrides_vec_deref() {
    check(
        "trait",
        r#"
trait Reverse { fn first(&self) -> Option<&u16>; }
impl Reverse for Vec<u16> {
    fn first(&self) -> Option<&u16> { self.as_slice().last() }
}
pub fn sample(x: &Vec<u16>) -> Option<u16> { x.first().copied() }
fn main() { assert_eq!(sample(&vec![8,3]), Some(3)); }
"#,
        false,
    );
}

#[test]
fn imported_generic_record_named_vec() {
    check(
        "alias",
        r#"
mod local {
    pub struct Position<T>(pub T, pub T);
    impl<T> Position<T> {
        pub fn first(&self) -> Option<&T> { Some(&self.1) }
    }
}
use local::Position as Vec;
pub fn sample(x: &Vec<u16>) -> Option<u16> { x.first().cloned() }
fn main() { assert_eq!(sample(&Vec(8,3)), Some(3)); }
"#,
        false,
    );
}
