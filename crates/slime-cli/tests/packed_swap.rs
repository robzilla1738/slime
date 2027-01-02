//! A packed byte or halfword exchange cannot overwrite a neighboring row.
use std::process::Command;

#[test]
fn native_exchange_uses_element_storage_width() {
    let output = Command::new(env!("CARGO_BIN_EXE_slime"))
        .args([
            "run",
            "tests/packed_swap.slime",
            "--no-record",
            "--backend",
            "native",
        ])
        .output()
        .expect("run native exchange");
    assert!(output.status.success(), "{output:?}");
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "0");
}
