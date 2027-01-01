#[path = "fixtures/display.rs"]
mod reference;

use slime_migrate::{translate_source, MigrateOptions};
use std::{fs, path::PathBuf, process::Command};

#[test]
fn standard_formatters_run_as_owned_text_methods() {
    run_translation("display", include_str!("fixtures/display.rs"), 1);
}

#[test]
fn custom_trait_is_not_the_standard_display_adapter() {
    let output = translate_source(
        "use user::fmt; impl fmt::Display for A { fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result { f.write_str(\"ok\") } }",
        "lib.rs", &MigrateOptions::default()
    ).unwrap();
    assert!(output.slime_source.contains("impl fmt.Display for A"));
}

#[test]
fn formatter_state_needs_manual_review() {
    let output = translate_source(
        "impl std::fmt::Display for A { fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.pad(\"ok\") } }",
        "lib.rs", &MigrateOptions::default()
    ).unwrap();
    assert!(output.functions[0]
        .diag_codes
        .iter()
        .any(|code| code == "M_DISPLAY"));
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
