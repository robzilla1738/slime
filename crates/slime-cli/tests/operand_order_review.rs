//! A nested index can advance a cursor after earlier tuple operands read it.
use std::process::Command;

#[test]
fn capture_projections_before_each_cursor_advance() {
    let result = Command::new(env!("CARGO_BIN_EXE_slime"))
        .args([
            "run",
            "tests/operand_review/projection.slime",
            "--no-record",
        ])
        .output()
        .expect("run projection example");
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&result.stdout)
            .lines()
            .collect::<Vec<_>>(),
        ["0", "51", "1", "1", "26", "2"]
    );
}
