//! An inline module can inherit a private alias without exporting it.
use slime_migrate::{translate_crate, MigrateOptions};
use std::{fs, path::PathBuf, process::Command};

fn compare(name: &str, imports: &str, nested: &str) {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    let root = dir.join("input");
    let src = root.join("src");
    fs::create_dir_all(&src).expect("create Rust source directory");
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname=\"globcase\"\nversion=\"0.1.0\"\nedition=\"2021\"\n[workspace]\n",
    )
    .expect("write manifest");
    fs::write(src.join("lib.rs"), "pub mod consumer; pub mod data;").expect("write library root");
    fs::write(
        src.join("data.rs"),
        r#"
pub fn value() -> i32 { 38 }
pub fn other() -> i32 { 99 }
pub fn unit() -> i32 { 1 }
"#,
    )
    .expect("write data module");
    let module = r#"
#[cfg(test)]
mod inline {
    IMPORTS
    fn other() -> i32 { 2 }
    use crate::data::unit as offset;
    mod nested {
        NESTED
        #[test]
        fn total() { assert_eq!(inherited() + offset() + 3, 42); }
    }
    #[test]
    fn total_inline() { assert_eq!(inherited() + offset() + other() + local(), 42); }
}
use crate::data::{value as inherited, other, other as offset};
pub fn local() -> i32 { 1 }
pub fn baseline() -> i32 { inherited() + other() + offset() }
"#;
    fs::write(
        src.join("consumer.rs"),
        module.replace("IMPORTS", imports).replace("NESTED", nested),
    )
    .expect("write consumer module");
    let rust = Command::new("cargo")
        .args(["test", "--offline", "--manifest-path"])
        .arg(root.join("Cargo.toml"))
        .output()
        .expect("run Cargo test");
    assert!(
        rust.status.success(),
        "{}",
        String::from_utf8_lossy(&rust.stderr)
    );
    let cli = std::env::var_os("SLIME_BIN")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_BIN_EXE_slime-migrate"))
                .with_file_name(format!("slime{}", std::env::consts::EXE_SUFFIX))
        });
    let options = MigrateOptions {
        verify_with_slime: Some(cli),
        ..Default::default()
    };
    let dest = dir.join("out");
    let report = translate_crate(&root, &dest, &options).expect("translate package");
    let source =
        fs::read_to_string(dest.join("src/consumer.slime")).expect("read translated consumer");
    assert!(!source.contains("pub use crate.data"), "{source}");
    let check = report.slime_check.expect("run Slime verification");
    assert!(
        check.check_ok && check.tests_passed == 2,
        "{source}\n{check:?}"
    );
}

#[test]
fn retains_alias_through_two_globs_and_prefers_local_bindings() {
    compare("inline_inherited", "use super::*;", "use super::*;");
}

#[test]
fn nested_inherits_both_direct_names() {
    compare(
        "inline_mixed",
        "use crate::data::value as inherited; use super::*;",
        "use crate::data::value as inherited; use super::*;",
    );
}

#[test]
fn direct_bindings() {
    compare(
        "inline_explicit",
        "use crate::data::value as inherited; use super::*;",
        "use crate::data::{value as inherited, unit as offset};",
    );
}

#[test]
fn restricted_glob_cannot_publish_a_private_alias() {
    let translated = slime_migrate::translate_source(
        "use crate::data::unit as secret; mod child { pub(crate) use super::*; }",
        "lib.rs",
        &MigrateOptions::default(),
    )
    .expect("translate restricted import");
    assert!(translated.slime_source.contains("pub use super.*"));
    assert!(!translated
        .slime_source
        .contains("pub use crate.data.unit as secret"));
}
