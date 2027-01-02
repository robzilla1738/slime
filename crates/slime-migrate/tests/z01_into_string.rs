//! Differential coverage for input-position text conversion bounds.
#[path = "fixtures/into_string.rs"]
mod reference;
use slime_migrate::{translate_source, MigrateOptions};
use std::{fs, path::PathBuf, process::Command};

#[test]
fn standard_text_conversions() {
    run_translation("into_text", include_str!("fixtures/into_string.rs"), 1);
}

#[test]
fn unsupported_and_shadowed_bounds_stay_visible() {
    for src in [
        "trait Into<T> {} fn keep(x: impl Into<String>) {}",
        "use local::Into; fn keep(x: impl Into<String>) {}",
        "struct String; fn keep(x: impl Into<String>) {}",
        "fn keep(x: impl Into<String> + Send) {}",
        "fn keep(x: impl Into<i32>) {}",
        "fn keep() -> impl Into<String> { 1 }",
    ] {
        let module =
            translate_source(src, "src/lib.rs", &MigrateOptions::default()).expect("parse");
        assert!(
            module.diagnostics.iter().any(|d| d.code == "M_IMPL_TRAIT"),
            "{src}\\n{}",
            module.slime_source
        );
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
