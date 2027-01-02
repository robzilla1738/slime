//! Trait dispatch must distinguish an inherent finalizer from the standard one.
#[path = "fixtures/hash_sink.rs"]
mod reference;
#[path = "fixtures/hash_signed.rs"]
mod signed;

use slime_migrate::{translate_source, MigrateOptions};
use std::{fs, path::PathBuf, process::Command};

#[test]
fn standard_scalar_defaults_override_and_inherent_method() {
    let expected = reference::answer();
    assert_eq!(expected, 42);
    let source = include_str!("fixtures/hash_sink.rs");
    compare("hash_sink", source, expected);
}

#[test]
fn signed_default_calls_unsigned_override() {
    let expected = signed::answer();
    assert_eq!(expected, 259);
    compare(
        "hash_signed",
        include_str!("fixtures/hash_signed.rs"),
        expected,
    );
}

fn compare(name: &str, source: &str, expected: u64) {
    let output = translate_source(source, "lib.rs", &MigrateOptions::default()).expect("translate");
    assert!(output.diagnostics.is_empty(), "{:?}", output.diagnostics);
    let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("{name}.slime"));
    fs::write(
        &path,
        format!(
            "{}\npub fn main() -> u64 {{ answer() }}",
            output.slime_source
        ),
    )
    .expect("Slime");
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
fn user_trait_and_hidden_std_root_remain_unchanged() {
    let source = include_str!("fixtures/hash_sink.rs");
    for variant in [
        source.replace("core::hash::Hasher", "custom::Hasher"),
        format!("struct RustHasher;\n{source}"),
        format!("use custom as core;\n{source}"),
    ] {
        let output =
            translate_source(&variant, "lib.rs", &MigrateOptions::default()).expect("translate");
        assert!(output.slime_source.contains("impl Sink for Meter"));
        assert!(output.slime_source.contains("fn measure<H: Sink>"));
    }
}
