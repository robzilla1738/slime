//! A Rust char Pattern on a text receiver consumes one Unicode scalar.
#[path = "fixtures/text_patterns.rs"]
mod reference;

use slime_migrate::{translate_source, MigrateOptions};
use std::{fs, path::PathBuf, process::Command};

#[test]
fn scalar_patterns_preserve_utf8_offsets_and_escaped_literals() {
    let expected = reference::answer();
    assert_eq!(expected, 45);
    let source = include_str!("fixtures/text_patterns.rs");
    let output =
        translate_source(source, "lib.rs", &MigrateOptions::default()).expect("translation");
    assert!(output.diagnostics.is_empty(), "{:?}", output.diagnostics);
    let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("text_patterns.slime");
    fs::write(
        &path,
        format!(
            "{}\npub fn main() -> usize {{ answer() }}",
            output.slime_source
        ),
    )
    .expect("Slime");
    let cli = std::env::var_os("SLIME_BIN")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_BIN_EXE_slime-migrate"))
                .with_file_name(format!("slime{}", std::env::consts::EXE_SUFFIX))
        });
    for engine in ["vm", "jit", "native"] {
        let out = Command::new(&cli)
            .args(["run", "--no-record", "--backend", engine])
            .arg(&path)
            .output()
            .expect("run");
        assert!(
            out.status.success(),
            "{}\n{}",
            output.slime_source,
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(out.stdout, format!("{expected}\n").as_bytes(), "{engine}");
    }
}

#[test]
fn collection_and_custom_char_methods_keep_their_types() {
    let output = translate_source(
        "fn test(s: Set, a: &[char]) -> bool { s.contains('a') && a.contains(&'b') }",
        "lib.rs",
        &MigrateOptions::default(),
    )
    .expect("translation");
    assert!(output.slime_source.contains("s.contains('a')"));
    assert!(output.slime_source.contains("a.contains('b')"));
}
