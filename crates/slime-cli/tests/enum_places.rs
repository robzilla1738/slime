//! Read-mode parameters and copy-only alternative arms keep their owner.
use std::process::Command;

#[test]
fn enum_access_only_moves_selected_payloads() {
    for file in ["tests/option-else.slime", "tests/partial-match.slime"] {
        let output = Command::new(env!("CARGO_BIN_EXE_slime"))
            .args(["run", file, "--no-record"])
            .output()
            .expect("run enum case");
        assert!(output.status.success(), "{file}: {output:?}");
        assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "0");
    }
}
