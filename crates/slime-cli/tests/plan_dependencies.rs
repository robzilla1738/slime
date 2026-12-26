//! The plan lists each reachable body once, in the same order on cache hits and misses.
use slime_lsp::json::{parse_json, JsonValue};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    time::SystemTime,
};

fn dependencies(test: &JsonValue) -> Vec<&str> {
    test.get("dependencies")
        .and_then(JsonValue::as_array)
        .expect("dependencies")
        .iter()
        .map(|dep| dep.as_str().expect("dependency name"))
        .collect()
}

fn fixture(name: &str) -> PathBuf {
    let nonce = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .expect("system clock")
        .as_nanos();
    let dir =
        std::env::temp_dir().join(format!("slime-plan-{name}-{}-{nonce}", std::process::id()));
    fs::create_dir(&dir).expect("create fixture");
    dir
}

fn run(dir: &Path, source: &str, status: i32) -> JsonValue {
    fs::write(dir.join("case.slime"), source).expect("write fixture");
    let run = Command::new(env!("CARGO_BIN_EXE_slime"))
        .current_dir(dir)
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
        .expect("run tests");
    assert_eq!(run.status.code(), Some(status), "{run:?}");
    parse_json(std::str::from_utf8(&run.stdout).expect("UTF-8")).expect("JSON")
}

#[test]
fn repeated_diamond_edges_keep_order_and_invalidate_only_their_caller() {
    let dir = fixture("diamond");
    for (value, reason, reused) in [
        (2, "cache_empty", 0),
        (2, "unchanged_pass", 2),
        (3, "behavior_changed", 1),
    ] {
        let source = format!(
            r#"fn shared() -> i32 {{ {value} }}
fn left() -> i32 {{ shared() + shared() }}
fn right() -> i32 {{ shared() + 1 }}
fn total() -> i32 {{ left() + left() + right() }}
test "café \"🍵\" \\ tea" {{ assert total() == 11 }}
test "independent" {{ assert true }}
"#
        );
        let report = run(&dir, &source, i32::from(value == 3));
        assert_eq!(
            report.get("reused").and_then(JsonValue::as_u64),
            Some(reused)
        );
        let [diamond, independent] = report
            .get("tests")
            .and_then(JsonValue::as_array)
            .expect("tests")
        else {
            panic!("{report:?}");
        };
        assert_eq!(
            diamond.get("name").and_then(JsonValue::as_str),
            Some(r#"café "🍵" \ tea"#)
        );
        assert_eq!(
            dependencies(diamond),
            [
                "__test_0_caf________tea",
                "total",
                "right",
                "shared",
                "left"
            ]
        );
        assert_eq!(dependencies(independent), ["__test_1_independent"]);
        assert_eq!(
            diamond.get("reason").and_then(JsonValue::as_str),
            Some(reason)
        );
        assert_eq!(diamond.get("passed"), Some(&JsonValue::Bool(value == 2)));
        assert_eq!(
            independent.get("reused"),
            Some(&JsonValue::Bool(reused > 0))
        );
    }
}

#[test]
fn blocked_traversal_leaves_no_pending_calls_or_visited_marks_for_the_next_test() {
    let dir = fixture("blocked");
    for (pending, shared, reason) in [
        (1, 3, "cache_empty"),
        (2, 3, "unchanged_pass"),
        (2, 4, "behavior_changed"),
    ] {
        // Traversal visits shared first, then stops at print with pending still on the stack.
        let source = format!(
            r#"fn pending() -> i32 {{ {pending} }}
fn print_value() -> i32 {{ println("x")
2 }}
fn shared() -> i32 {{ {shared} }}
test "blocked" {{ assert pending() + print_value() + shared() > 0 }}
test "eligible" {{ assert shared() > 0 }}
"#
        );
        let report = run(&dir, &source, 0);
        let [blocked, eligible] = report
            .get("tests")
            .and_then(JsonValue::as_array)
            .expect("tests")
        else {
            panic!("{report:?}");
        };
        assert_eq!(
            dependencies(blocked),
            ["__test_0_blocked", "shared", "print_value"]
        );
        assert_eq!(
            blocked.get("reason").and_then(JsonValue::as_str),
            Some("unclassified")
        );
        assert_eq!(blocked.get("reused"), Some(&JsonValue::Bool(false)));
        assert_eq!(dependencies(eligible), ["__test_1_eligible", "shared"]);
        assert_eq!(
            eligible.get("reason").and_then(JsonValue::as_str),
            Some(reason)
        );
        assert_eq!(
            eligible.get("reused"),
            Some(&JsonValue::Bool(reason == "unchanged_pass"))
        );
    }
}
