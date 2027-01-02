//! Compare Rust Display adapters against their translated Slime methods.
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
    ).expect("translate formatter");
    assert!(output.slime_source.contains("impl fmt.Display for A"));
}

#[test]
fn formatter_state_needs_manual_review() {
    let output = translate_source(
        "impl std::fmt::Display for A { fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.pad(\"ok\") } }",
        "lib.rs", &MigrateOptions::default()
    ).expect("translate formatter");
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

#[test]
fn inspecting_the_formatter_inside_a_write_keeps_the_diagnostic() {
    for body in [
        r#"f.write_str(if f.alternate() { "alt" } else { "plain" })"#,
        r#"write!(f, "{}", f.width().unwrap_or(0))"#,
    ] {
        let source = format!("impl core::fmt::Display for A {{ fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {{ {body} }} }}");
        let output =
            translate_source(&source, "lib.rs", &MigrateOptions::default()).expect("parse");
        assert!(output.functions[0]
            .diag_codes
            .iter()
            .any(|code| code == "M_DISPLAY"));
    }
}

#[path = "fixtures/display_match.rs"]
mod match_reference;

#[test]
fn match_arms_write_owned_text() {
    run_translation("display_match", include_str!("fixtures/display_match.rs"), 1);
}

#[test]
fn inspecting_formatter_in_a_branch_keeps_the_whole_adapter_unresolved() {
    for body in [
        r#"match f.alternate() { true => f.write_str("a"), false => f.write_str("b") }"#,
        r#"match self { _ if f.alternate() => f.write_str("a"), _ => f.write_str("b") }"#,
        r#"match self { A::First => write!(f, "a"), _ => f.pad("b") }"#,
    ] {
        let source = format!("enum A {{ First, Second }} impl core::fmt::Display for A {{ fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {{ {body} }} }}");
        let output = translate_source(&source, "lib.rs", &MigrateOptions::default()).expect("parse");
        assert!(output.functions[0].diag_codes.iter().any(|code| code == "M_DISPLAY"));
        assert!(!output.slime_source.contains("fn to_string("));
    }
}
