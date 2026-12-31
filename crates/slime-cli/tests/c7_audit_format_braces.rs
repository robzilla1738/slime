//! Escaped braces must leave following interpolations visible to the audit output.
use std::fs;
use std::process::Command;

#[test]
fn literal_and_interpolated_method_names_in_one_string() {
    let file = std::env::temp_dir().join(format!("c7_braces_{}.slime", std::process::id()));
    let src = r#"
pub fn report() {
    let _ = "{{text.expose_secret()}} {value.expose_secret()} {{text.expose_secret()}}"
}
"#;
    fs::write(&file, src).expect("write source");
    let audit = Command::new(env!("CARGO_BIN_EXE_slime"))
        .arg("audit")
        .arg(&file)
        .args(["--trusted", "--json"])
        .output()
        .expect("run trusted audit");
    fs::remove_file(file).expect("clean source");
    assert!(audit.status.success(), "{audit:?}");
    let report = String::from_utf8(audit.stdout).expect("read audit JSON");
    assert_eq!(report.matches(".expose_secret").count(), 1, "{report}");
}
