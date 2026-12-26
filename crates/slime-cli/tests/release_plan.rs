//! A release guard can change without changing a single MIR instruction.
use slime_lsp::json::{parse_json, JsonValue};
use std::{fs, process::Command, time::SystemTime};

#[test]
fn guard_edits_invalidate_only_the_matching_test() {
    let nonce = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .expect("system clock")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("slime-guard-{}-{nonce}", std::process::id()));
    fs::create_dir(&dir).expect("create fixture");
    let helper = include_str!("../../../bench/v06/replay/automatic.slime")
        .split_once("fn debit")
        .expect("count helper")
        .0;
    let valid = r#"releases "v1:3:t2,t3,t1""#;
    let wrong = r#"releases "v1:3:t3,t2,t1""#;
    for (guard, reason, pass, reused) in [
        ("", "cache_empty", true, 0),
        (valid, "behavior_changed", true, 1),
        (valid, "unchanged_pass", true, 2),
        (wrong, "behavior_changed", false, 1),
        (wrong, "previous_failure", false, 1),
        (valid, "previous_failure", true, 1),
        ("", "behavior_changed", true, 1),
    ] {
        let source = format!(
            "{helper}test \"guarded\" {guard} {{ assert count() == 2u32 }}\ntest \"independent\" {{ assert true }}\n"
        );
        fs::write(dir.join("case.slime"), source).expect("write revision");
        let run = Command::new(env!("CARGO_BIN_EXE_slime"))
            .current_dir(&dir)
            .env("SLIME_CACHE_DIR", dir.join("cache"))
            .args([
                "test",
                "case.slime",
                "--reuse",
                "--no-record",
                "--offline",
                "--json",
            ])
            .output()
            .expect("test");
        assert_eq!(run.status.code(), Some(i32::from(!pass)), "{run:?}");
        let row = parse_json(std::str::from_utf8(&run.stdout).expect("UTF-8")).expect("report");
        assert_eq!(
            row.get("reused").and_then(JsonValue::as_u64),
            Some(reused),
            "{row:?}"
        );
        let tests = row
            .get("tests")
            .and_then(JsonValue::as_array)
            .expect("tests");
        assert_eq!(
            tests[0].get("reason").and_then(JsonValue::as_str),
            Some(reason)
        );
        assert_eq!(tests[0].get("passed"), Some(&JsonValue::Bool(pass)));
        assert_eq!(tests[1].get("passed"), Some(&JsonValue::Bool(true)));
        if !pass {
            let error = tests[0]
                .get("error")
                .and_then(JsonValue::as_str)
                .expect("diagnostic");
            assert!(error.contains("collection release 1 changed"), "{error}");
        }
    }
}
