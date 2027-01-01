//! The source doubles as the Rust reference and the unedited migration input.
#[path = "fixtures/updates.rs"]
mod reference;

#[path = "fixtures/lookups.rs"]
mod lookups;

use slime_migrate::{translate_source, MigrateOptions};
use std::{fs, path::PathBuf, process::Command};

#[test]
fn struct_updates_evaluate_the_base_once_after_the_explicit_fields() {
    run_translation("updates", include_str!("fixtures/updates.rs"), 4);
}

#[test]
fn copied_lookups_preserve_values_missing_keys_and_slice_edges() {
    run_translation("lookups", include_str!("fixtures/lookups.rs"), 1);
}

#[test]
fn borrowed_unknown_and_raw_values_still_require_review() {
    let module = translate_source(
        r#"
fn by_option(x: Option<&i32>) -> Option<i32> { x.copied() }
fn by_raw(values: &[*const u8]) -> Option<*const u8> { values.first().copied() }
fn by_unknown<T: Copy>(values: &[T]) -> Option<T> { values.get(0).copied() }
fn by_clone(xs: &[String]) -> Option<String> { xs.first().cloned() }
"#,
        "src/lib.rs",
        &MigrateOptions::default(),
    )
    .expect("translate");
    assert_eq!(module.functions.len(), 4);
    for f in &module.functions {
        assert!(f.diag_codes.iter().any(|c| c == "M_CLONED_COPIED"), "{f:?}");
    }
}

fn run_translation(name: &str, src: &str, tests: usize) {
    let module =
        translate_source(src, "src/lib.rs", &MigrateOptions::default()).expect("translate");
    assert!(
        module.diagnostics.is_empty(),
        "{:?}\n{}",
        module.diagnostics,
        module.slime_source
    );
    let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("{name}.slime"));
    fs::write(&path, &module.slime_source).expect("write Slime");
    let slime = std::env::var_os("SLIME_BIN")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            let exe = format!("slime{}", std::env::consts::EXE_SUFFIX);
            let sibling = PathBuf::from(env!("CARGO_BIN_EXE_slime-migrate")).with_file_name(&exe);
            if sibling.is_file() {
                sibling
            } else {
                PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                    .join("../../target/release")
                    .join(exe)
            }
        });
    let out = Command::new(slime)
        .arg("test")
        .arg(path)
        .arg("--no-record")
        .output()
        .expect("slime test");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success() && stdout.contains(&format!("test result: {tests} passed; 0 failed")),
        "{}\n{stdout}\n{}",
        module.slime_source,
        String::from_utf8_lossy(&out.stderr)
    );
}
