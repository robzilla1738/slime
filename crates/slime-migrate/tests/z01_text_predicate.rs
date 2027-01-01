//! Rust predicate searches stop at the first match from the right.
#[path = "fixtures/text_predicate.rs"]
mod reference;

use slime_migrate::{translate_source, MigrateOptions};
use std::{fs, path::PathBuf, process::Command};

#[test]
fn right_to_left_predicates_preserve_offsets_and_effects() {
    let expected = reference::answer();
    assert_eq!(expected, 60);
    let output = translate_source(
        include_str!("fixtures/text_predicate.rs"),
        "lib.rs",
        &MigrateOptions::default(),
    )
    .expect("translation");
    assert!(output.diagnostics.is_empty(), "{:?}", output.diagnostics);
    let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("text_predicate.slime");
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
fn custom_predicate_method_is_untouched() {
    let out = translate_source(
        "fn check(data: Buffer) -> usize { data.rfind(|x| x > 1) }",
        "lib.rs",
        &MigrateOptions::default(),
    )
    .expect("translation");
    assert!(out.slime_source.contains("data.rfind(|x| x > 1)"));
}
