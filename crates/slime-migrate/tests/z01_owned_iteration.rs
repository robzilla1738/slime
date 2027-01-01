//! Compare implicit, explicit and partially consumed IntoIterator values to Rust.
#[path = "fixtures/owned_iteration.rs"]
mod reference;

use slime_migrate::{translate_source, MigrateOptions};
use std::{fs, path::PathBuf, process::Command};

#[test]
fn preserves_the_standard_iterator_order_and_position() {
    let expected = reference::answer();
    assert_eq!(expected, 9_424_242);
    let source = include_str!("fixtures/owned_iteration.rs");
    let output = translate_source(source, "lib.rs", &MigrateOptions::default()).expect("translate");
    assert!(output.diagnostics.is_empty(), "{:?}", output.diagnostics);
    let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("owned_iteration.slime");
    fs::write(
        &path,
        format!(
            "{}\npub fn main() -> i32 {{ answer() }}",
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
            .arg("run")
            .args(["--no-record", "--backend", engine])
            .arg(&path)
            .output()
            .expect("Slime");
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
fn custom_trait_and_iterator_types_stay_intact() {
    let source = include_str!("fixtures/owned_iteration.rs");
    for variant in [
        format!("use own::IntoIterator;\n{source}"),
        source.replace("std::vec::IntoIter", "custom::IntoIter"),
        format!("{source}\nimpl Bag {{ fn into_iter(self) -> i32 {{ self.tag }} }}"),
    ] {
        let output =
            translate_source(&variant, "lib.rs", &MigrateOptions::default()).expect("translate");
        assert!(
            output.slime_source.contains("impl IntoIterator for Bag"),
            "{}",
            output.slime_source
        );
    }
}
