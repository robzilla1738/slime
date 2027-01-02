//! Option callbacks and let-else bindings retain the text payload type.
#[path = "fixtures/option_patterns.rs"]
mod reference;

use slime_migrate::{translate_source, MigrateOptions};
use std::{fs, path::PathBuf, process::Command};

#[test]
fn option_callbacks_keep_borrowed_text_patterns() {
    let expected = reference::answer();
    assert_eq!(expected, 42);
    let output = translate_source(
        include_str!("fixtures/option_patterns.rs"),
        "lib.rs",
        &MigrateOptions::default(),
    )
    .expect("translation");
    assert!(output.diagnostics.is_empty(), "{:?}", output.diagnostics);
    let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("option_patterns.slime");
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
fn named_payload_and_custom_map_keep_char_methods() {
    let out = translate_source(
        "fn check(x: Option<Other>, y: Custom) -> bool { let Some(t) = x else { return false; }; t.contains('y') && y.map(|z| z.contains('x')) }",
        "lib.rs", &MigrateOptions::default()).expect("translation");
    assert!(out.slime_source.contains("t.contains('y')"));
    assert!(out.slime_source.contains("z.contains('x')"));
}
