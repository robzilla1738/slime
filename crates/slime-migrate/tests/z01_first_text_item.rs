//! A split always has a first segment, including for an empty input.
#[path = "fixtures/first_text_item.rs"]
mod reference;

use slime_migrate::{translate_source, MigrateOptions};
use std::{fs, path::PathBuf, process::Command};

#[test]
fn text_iterators_yield_their_first_items() {
    let expected = reference::answer();
    assert_eq!(expected, 10);
    let output = translate_source(
        include_str!("fixtures/first_text_item.rs"),
        "lib.rs",
        &MigrateOptions::default(),
    )
    .expect("translation");
    assert!(output.diagnostics.is_empty(), "{:?}", output.diagnostics);
    let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("first_text_item.slime");
    fs::write(
        &path,
        format!(
            "{}\npub fn main() -> usize {{ answer() }}",
            output.slime_source
        ),
    )
    .expect("write Slime");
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
fn custom_iterator_keeps_method() {
    let out = translate_source(
        "fn check(data: Buffer) -> usize { data.chars().next() }",
        "lib.rs",
        &MigrateOptions::default(),
    )
    .expect("translation");
    assert!(out.slime_source.contains("data.chars().next()"));
}
