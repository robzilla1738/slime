//! Check the diagnostics and runtime meaning of indexed view stores together.
use slime_lsp::json::{parse_json, JsonValue};
use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

fn slime(file: &Path, command: &str, options: &[&str], status: i32) -> JsonValue {
    let output = Command::new(env!("CARGO_BIN_EXE_slime"))
        .arg(command)
        .arg(file)
        .arg("--json")
        .args(options)
        .output()
        .expect("run slime");
    assert_eq!(
        output.status.code(),
        Some(status),
        "{command} {file:?}: {output:?}"
    );
    parse_json(std::str::from_utf8(&output.stdout).expect("UTF-8")).expect("JSON response")
}

fn rejected(file: &Path, source: &str, expected: &[(&str, u64)]) {
    fs::write(file, source).expect("write invalid program");
    let result = slime(file, "check", &[], 1);
    let mut errors = result
        .as_array()
        .expect("diagnostics")
        .iter()
        .filter(|d| d.get("severity").and_then(JsonValue::as_str) == Some("error"))
        .map(|d| {
            let code = d
                .get("code")
                .and_then(JsonValue::as_str)
                .expect("error code");
            let line = d
                .get("primary_span")
                .and_then(|s| s.get("start_line"))
                .and_then(JsonValue::as_u64)
                .expect("error location");
            (code, line)
        })
        .collect::<Vec<_>>();
    errors.sort_unstable();
    assert_eq!(errors, expected, "{source}");
}

#[test]
fn changing_indices_preserve_siblings_and_retain_all_possible_owners() {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("slime-indexed-{}-{nonce}", std::process::id()));
    fs::create_dir(&dir).expect("scratch directory");
    let file = dir.join("indexed.slime");
    let source = r#"view struct Pair { first: str, second: str, extra: str }
pub fn inspect(seed: i32) -> i32 {
    let mut a = String.from("discard")
    let mut b = String.from("hello")
    let mut rows = [Pair { first: "a", second: "bb", extra: a.as_str() },
                    Pair { first: "ccc", second: "dddd", extra: a.as_str() }]
    let mut i = if seed == 0 { 0usize } else { 1usize }
    rows[i].first = b.as_str()
    i = 1usize - i
    rows[i].first = rows[1usize - i].second
    a.clear()
    if rows[0].second != "bb" || rows[1].second != "dddd" { return 0 }
    if rows[0].first == "hello" && rows[1].first == "bb" { return 52 }
    if rows[1].first == "hello" && rows[0].first == "dddd" { return 45 }
    1
}"#;
    fs::write(&file, source).expect("write program");
    assert!(slime(&file, "check", &[], 0)
        .as_array()
        .expect("diagnostics")
        .is_empty());
    for backend in ["vm", "native"] {
        for (seed, expected) in [("i32:0", 52), ("i32:1", 45)] {
            let result = slime(
                &file,
                "run",
                &["--backend", backend, "--fn", "inspect", "--arg", seed],
                0,
            );
            assert_eq!(
                result.get("backend").and_then(JsonValue::as_str),
                Some(backend)
            );
            assert_eq!(
                result.get("result").and_then(JsonValue::as_u64),
                Some(expected),
                "{backend}: {seed}"
            );
        }
    }

    for owner in ['a', 'b'] {
        let opaque = format!(
            r#"fn inspect(mut a: String, mut b: String, i: usize, flag: bool) -> bool {{
    let mut rows = if flag {{ [a.as_str(), "tea"] }} else {{ ["tea", a.as_str()] }}
    rows[i] = b.as_str()
    {owner}.clear()
    rows[0] == "tea"
}}"#
        );
        rejected(&file, &opaque, &[("E0404", 4), ("E0409", 5)]);
    }

    let escape = r#"view struct Pair { first: str, second: str }
fn inspect(a: String, i: usize) -> str from a {
    let c = String.new()
    let mut rows = [Pair { first: a.as_str(), second: a.as_str() },
                    Pair { first: a.as_str(), second: a.as_str() }]
    rows[i].first = c.as_str()
    rows[0].first
}"#;
    rejected(&file, escape, &[("E0409", 7)]);
}
