//! Rust map_or evaluates the receiver and fallback before any successful mapping.
#[path = "fixtures/map_or.rs"]
mod reference;

use slime_migrate::{translate_source, MigrateOptions};
use std::{fs, path::PathBuf, process::Command};

#[test]
fn map_or_is_eager_and_preserves_callback_scope() {
    let expected = reference::answer();
    assert_eq!(expected, 152);
    let output = translate_source(
        include_str!("fixtures/map_or.rs"),
        "lib.rs",
        &MigrateOptions::default(),
    )
    .expect("translation");
    assert!(output.diagnostics.is_empty(), "{:?}", output.diagnostics);
    let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("map_or.slime");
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
fn user_method_is_not_an_option_callback() {
    let out = translate_source(
        "fn check(data: Buffer) -> usize { data.map_or(2, |x| x + 1) }",
        "lib.rs",
        &MigrateOptions::default(),
    )
    .expect("translation");
    assert!(out.slime_source.contains("data.map_or(2, |x| x + 1)"));
}

#[test]
fn callback_return_stays_inside_its_closure() {
    let out = translate_source(
        "fn check(v: Option<i32>) -> i32 { v.map_or(0, |n| { if n > 0 { return n; } -n }) + 10 }",
        "lib.rs",
        &MigrateOptions::default(),
    )
    .expect("translation");
    assert!(out.slime_source.contains("|n|"));
}

#[test]
fn typed_callback_parameter_is_a_pattern_in_the_match() {
    let out = translate_source(
        "fn check(v: Option<&str>) -> bool { v.map_or(false, |s: &str| s.contains('x')) }",
        "lib.rs",
        &MigrateOptions::default(),
    )
    .expect("translation");
    assert!(out.slime_source.contains("Some(s)"), "{}", out.slime_source);
    assert!(
        out.slime_source.contains("s.contains(\"x\")"),
        "{}",
        out.slime_source
    );
}
