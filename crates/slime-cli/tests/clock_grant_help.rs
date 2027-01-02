//! All test modes must remain discoverable, including clock opt-in.
use std::process::Command;

#[test]
fn test_usage_exposes_each_mode() {
    let output = Command::new(env!("CARGO_BIN_EXE_slime"))
        .args(["test", "--help"])
        .output()
        .expect("read test help");
    assert!(output.status.success());
    let text = String::from_utf8(output.stdout).expect("usage text");
    for form in ["TEST.slimecase", "TEST.slime ", "<file|pkg>", "--allow-clock"] {
        assert!(text.contains(form), "missing {form} in {text}");
    }
}
