//! Blind adversarial review tests for PR #562 (Z01 count_json_diagnostics via check_with_slime).

use slime_migrate::verify::check_with_slime;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

fn run_fake_check(payload: &str, exit_code: i32) -> (bool, usize) {
    let dir = std::env::temp_dir().join(format!(
        "slime-z01-spruce-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("time")
            .as_nanos()
    ));
    fs::create_dir_all(&dir).expect("mkdir");
    let script: PathBuf = dir.join("fake_slime.sh");
    let body = format!(
        "#!/bin/sh\ncat <<'EOF_JSON'\n{payload}\nEOF_JSON\nexit {exit_code}\n"
    );
    fs::write(&script, body).expect("write script");
    let mut perms = fs::metadata(&script).expect("meta").permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&script, perms).expect("chmod");
    let outcome = check_with_slime(&script, &dir, false, false);
    let _ = fs::remove_dir_all(&dir);
    (outcome.check_ok, outcome.diag_count)
}

#[test]
fn clean_package_json_reports_zero_diagnostics() {
    let (ok, count) = run_fake_check(r#"{"ok":true,"package":"demo","packages":1}"#, 0);
    assert!(ok);
    assert_eq!(count, 0);

    let (ok2, count2) = run_fake_check("", 0);
    assert!(ok2);
    assert_eq!(count2, 0);

    let (ok3, count3) = run_fake_check("[]", 0);
    assert!(ok3);
    assert_eq!(count3, 0);
}

#[test]
fn error_and_contradictory_json_must_report_nonzero_diagnostics() {
    for (label, payload) in [
        ("ok_false", r#"{"ok":false}"#),
        ("diag_error", r#"{"diagnostics":[{"severity":"error","message":"boom"}]}"#),
        ("error_code", r#"{"code":"E0100","message":"bad"}"#),
        ("malformed", "{not json"),
        ("contradictory_errors_array", r#"{"ok":true,"errors":["something broke"]}"#),
        ("contradictory_ok_false", r#"{"ok":true,"ok":false}"#),
        ("tab_spaced_error_field", "{\"ok\":true,\"error\"\t:\"boom\"}"),
        ("trailing_garbage", r#"{"ok":true} trailing-error"#),
        ("nested_ok_false", r#"{"ok":true,"result":{"ok":false}}"#),
    ] {
        let (_ok, count) = run_fake_check(payload, 0);
        assert!(
            count >= 1,
            "case {label} ({payload}) must report diag_count >= 1, got {count}"
        );
    }
}
