//! Fail-closed controls for mutation and whole-program campaigns.
use slime_fuzz::runner::Engine;
use std::process::Command;

#[test]
fn no_engines_cannot_certify_a_program() {
    assert!(Engine::parse_list(", ,").is_err());
}

#[test]
fn no_examples_cannot_certify_a_generator() {
    let result = Command::new(env!("CARGO_BIN_EXE_slime-fuzz"))
        .args(["check", "--count", "0", "--slime", "absent", "--dir", "."])
        .output()
        .expect("run fuzz harness");
    assert!(!result.status.success(), "empty corpus passed");
}

#[test]
fn missing_extra_key_fails() {
    let result = Command::new(env!("CARGO_BIN_EXE_slime-fuzz"))
        .args([
            "extras",
            "--only",
            "no-such-probe",
            "--slime",
            "absent",
            "--dir",
            ".",
        ])
        .output()
        .expect("run extras harness");
    assert!(!result.status.success(), "unknown probe passed");
}

#[test]
fn source_tags_cannot_certify_an_unrun_feature() {
    let result = Command::new(env!("CARGO_BIN_EXE_slime-fuzz"))
        .args(["features", "--slime", "no-such-compiler", "--dir", "missing-compiler"])
        .output()
        .expect("run feature audit");
    assert!(!result.status.success(), "certified an unrun corpus");
}
