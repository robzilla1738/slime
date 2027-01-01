//! The source doubles as the Rust reference and the unedited migration input.
#[path = "fixtures/updates.rs"]
mod reference;

use slime_migrate::{translate_source, MigrateOptions};
use std::{fs, path::PathBuf, process::Command};

#[test]
fn struct_updates_evaluate_the_base_once_after_the_explicit_fields() {
    let src = include_str!("fixtures/updates.rs");
    let module =
        translate_source(src, "src/lib.rs", &MigrateOptions::default()).expect("translate");
    assert!(
        module.diagnostics.is_empty(),
        "{:?}\n{}",
        module.diagnostics,
        module.slime_source
    );
    let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("updates.slime");
    fs::write(&path, &module.slime_source).expect("write Slime");
    let slime = std::env::var_os("SLIME_BIN")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../../target/release")
                .join(format!("slime{}", std::env::consts::EXE_SUFFIX))
        });
    let out = Command::new(slime)
        .arg("test")
        .arg(path)
        .arg("--no-record")
        .output()
        .expect("slime test");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success() && stdout.contains("3 passed"),
        "{}\n{stdout}\n{}",
        module.slime_source,
        String::from_utf8_lossy(&out.stderr)
    );
}
