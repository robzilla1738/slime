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

#[test]
fn same_named_user_method_cannot_grant_exclusive_access() {
    let output = Command::new(env!("CARGO_BIN_EXE_slime"))
        .args(["check", "tests/shared_slice_method.slime"])
        .output()
        .expect("check shared access");
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("E0405"),
        "{output:?}"
    );
}
