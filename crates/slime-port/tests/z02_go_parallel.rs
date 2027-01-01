//! Run the same Go tests natively and after translation.
use slime_port::{port_source, SourceLang};
use std::{fs, path::PathBuf, process::Command};

#[test]
fn go_sequence_reference() {
    let out = Command::new("go")
        .args(["test", "tests/fixtures/sequence_test.go"])
        .output()
        .expect("go test");
    assert!(
        out.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn parallel_assignments_and_named_returns_preserve_values_and_types() {
    let src = include_str!("fixtures/sequence_test.go");
    let module = port_source(SourceLang::Go, src, "sequence_test.go", true).expect("translate");
    assert!(
        module.diagnostics.is_empty(),
        "{:?}\n{}",
        module.diagnostics,
        module.slime_source
    );
    for call in ["carry(250u8, 18u8)", "carry(5u8, 0u8)"] {
        assert_eq!(
            module.slime_source.matches(call).count(),
            1,
            "{call} should run once"
        );
    }
    let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("sequence.slime");
    fs::write(&path, &module.slime_source).expect("write Slime");
    let slime = std::env::var_os("SLIME_BIN")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            let exe = format!("slime{}", std::env::consts::EXE_SUFFIX);
            let sibling = PathBuf::from(env!("CARGO_BIN_EXE_slime-port")).with_file_name(&exe);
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
        out.status.success() && stdout.contains("3 passed"),
        "{}\n{stdout}\n{}",
        module.slime_source,
        String::from_utf8_lossy(&out.stderr)
    );
}
