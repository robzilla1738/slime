//! Mixed VM runs must neither mask ordinary tests nor lose property witnesses.
use slime_lsp::json::{parse_json, JsonValue};
use std::{fs, process::Command};

#[test]
fn mixed_results_preserve_witnesses_and_the_console_boundary() {
    let dir = std::env::temp_dir().join(format!("slime-mixed-review-{}", std::process::id()));
    fs::create_dir(&dir).expect("private test directory");
    let run = |args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_slime"))
            .current_dir(&dir)
            .args(args)
            .output()
            .expect("run slime");
        let report = String::from_utf8(out.stdout).expect("UTF-8");
        (out.status.success(), report)
    };
    fs::write(
        dir.join("mixed.slime"),
        r#"
pub fn read_frame() -> f32 uses { Clock, Console } {
    println("frame")
    Clock.delta_secs()
}
test "split parser smoke" {
    with { Clock.Fixed(0.5f32) } { assert read_frame() == 0.5f32 }
}
test "split parser property" (forall x: u8) { assert x == x }
test "split parser planted" (forall x: u8) { assert x != x }
"#,
    )
    .expect("mixed suite");
    let base = [
        "test",
        "mixed.slime",
        "--json",
        "--fuzz-cases",
        "4",
        "--seed",
        "17",
    ];
    let (ok, report) = run(&base);
    assert!(!ok, "{report}");
    let all = parse_json(&report).expect("mixed results");
    assert_eq!(all.get("passed").and_then(JsonValue::as_usize), Some(2));
    assert_eq!(all.get("failed").and_then(JsonValue::as_usize), Some(1));
    let rows = all
        .get("tests")
        .and_then(JsonValue::as_array)
        .expect("test rows");
    assert_eq!(rows.len(), 3);
    for (name, passed) in [
        ("split parser smoke", true),
        ("split parser property", true),
        ("split parser planted", false),
    ] {
        let row = rows
            .iter()
            .find(|r| r.get("name").and_then(JsonValue::as_str) == Some(name))
            .expect("expected test");
        assert_eq!(row.get("passed"), Some(&JsonValue::Bool(passed)));
        if !passed {
            assert_eq!(
                row.get("counterexample").and_then(JsonValue::as_str),
                Some("x = U8(0)")
            );
            assert!(row
                .get("replay_token")
                .and_then(JsonValue::as_str)
                .is_some_and(|s| s.starts_with("slime-replay-v1:")));
        }
    }
    let mut filtered = base.to_vec();
    filtered.extend(["--filter", "split parser property"]);
    let (ok, report) = run(&filtered);
    assert!(ok, "{report}");
    let single = parse_json(&report).expect("filtered results");
    assert_eq!(single.get("passed").and_then(JsonValue::as_usize), Some(1));
    assert_eq!(single.get("failed").and_then(JsonValue::as_usize), Some(0));
    let rows = single
        .get("tests")
        .and_then(JsonValue::as_array)
        .expect("test rows");
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows[0].get("name").and_then(JsonValue::as_str),
        Some("split parser property")
    );
    assert_eq!(rows[0].get("forall"), Some(&JsonValue::Bool(true)));
    assert_eq!(rows[0].get("cases").and_then(JsonValue::as_usize), Some(4));

    fs::write(
        dir.join("missing.slime"),
        "pub fn sample() -> f32 uses { Clock } { println(\"frame\")\n Clock.delta_secs() }",
    )
    .expect("missing console");
    let (ok, report) = run(&["check", "missing.slime", "--json"]);
    assert!(
        !ok && report.contains("E0315") && report.contains("Console"),
        "{report}"
    );
    fs::remove_dir_all(dir).expect("remove only the private test artifacts");
}
