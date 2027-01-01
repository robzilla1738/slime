//! The first item keeps its Option payload when a callback follows immediately.
#[path = "fixtures/first_map.rs"]
mod reference;

use slime_migrate::{translate_source, MigrateOptions};
use std::{fs, path::PathBuf, process::Command};

#[test]
fn first_item_passes_typed_payload_and_runs_default_before_map() {
    let expected = reference::answer();
    assert_eq!(expected, 42);
    let output = translate_source(
        include_str!("fixtures/first_map.rs"),
        "lib.rs",
        &MigrateOptions::default(),
    )
    .expect("translation");
    assert!(output.diagnostics.is_empty(), "{:?}", output.diagnostics);
    let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("first_map.slime");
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
fn custom_chain_keeps_its_own_next_and_map_or() {
    let out = translate_source(
        "fn check(data: Buffer) -> bool { data.chars().next().map_or(false, |x| x.is_ascii_digit()) }",
        "lib.rs", &MigrateOptions::default()).expect("translation");
    assert!(out.slime_source.contains("data.chars().next().map_or("));
}
