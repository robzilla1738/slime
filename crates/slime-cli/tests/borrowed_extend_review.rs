//! Exercise the generic Vec extension loop with borrowed text of different lengths.
use std::path::Path;
use std::process::Command;

#[test]
fn extending_text_views_preserves_order_and_utf8_length() {
    let fixture =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/borrowed_extend.slime");
    for backend in ["vm", "jit", "native"] {
        let result = Command::new(env!("CARGO_BIN_EXE_slime"))
            .arg("run")
            .arg(&fixture)
            .args(["--backend", backend, "--no-record"])
            .output()
            .expect("launch Slime");
        assert!(result.status.success(), "{backend}: {result:?}");
        let text = String::from_utf8(result.stdout).expect("UTF-8 output");
        assert_eq!(
            text.lines().collect::<Vec<_>>(),
            ["first", "café", "5", "last"],
            "{backend}"
        );
    }
}
