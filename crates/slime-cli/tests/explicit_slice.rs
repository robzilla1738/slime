//! An explicit element type must preserve an exclusive view.
use std::process::Command;

#[test]
fn explicit_slice_retains_mutability() {
    let output = Command::new(env!("CARGO_BIN_EXE_slime"))
        .args([
            "run",
            "tests/explicit_slice.slime",
            "--no-record",
            "--backend",
            "native",
        ])
        .output()
        .expect("run native update");
    assert!(output.status.success(), "{output:?}");
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "0");
}
