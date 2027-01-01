//! Observable evaluation order across mutations in value expressions.

use std::process::Command;

#[test]
fn read_each_value_at_its_source_position() {
    let result = Command::new(env!("CARGO_BIN_EXE_slime"))
        .args(["test", "tests/operand_order/values.slime", "--no-record"])
        .output()
        .expect("run slime");
    assert!(
        result.status.success(),
        "{}{}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr),
    );
}
