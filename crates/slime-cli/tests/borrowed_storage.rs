//! R03 CLI checks: the historical check-only programs are refused without
//! being run, stored-text conflicts land on the offending line, and valid
//! stored views run on VM, JIT and native.

use slime_lsp::json::{parse_json, JsonValue};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

fn temp_file(name: &str, source: &str) -> PathBuf {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let path = std::env::temp_dir().join(format!(
        "slime-r03-{name}-{}-{nonce}.slime",
        std::process::id()
    ));
    fs::write(&path, source).expect("write source");
    path
}

fn check_json(path: &Path) -> (i32, Vec<(String, u64, String)>) {
    let output = Command::new(env!("CARGO_BIN_EXE_slime"))
        .args(["check", path.to_str().expect("utf8 path"), "--json"])
        .output()
        .expect("slime check");
    let status = output.status.code().unwrap_or(-1);
    let diagnostics = parse_json(std::str::from_utf8(&output.stdout).expect("utf8"))
        .expect("json diagnostics");
    let mut errors = Vec::new();
    for item in diagnostics.as_array().expect("diagnostics array") {
        if item.get("severity").and_then(JsonValue::as_str) != Some("error") {
            continue;
        }
        let code = item
            .get("code")
            .and_then(JsonValue::as_str)
            .expect("error code")
            .to_owned();
        let line = item
            .get("primary_span")
            .and_then(|s| s.get("start_line"))
            .and_then(JsonValue::as_u64)
            .expect("primary line");
        let message = item
            .get("message")
            .and_then(JsonValue::as_str)
            .unwrap_or_default()
            .to_owned();
        errors.push((code, line, message));
    }
    (status, errors)
}

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../docs/v0.1.0/evidence/0.0.10/check-only")
        .join(name)
}

#[test]
fn historical_check_only_programs_are_refused_at_their_conflicts() {
    for (name, expected_code, expected_line) in [
        ("loop.slime", "E0404", 4),
        ("entry.slime", "E0404", 5),
    ] {
        let (status, errors) = check_json(&fixture(name));
        assert_eq!(status, 1, "{name}: {errors:?}");
        assert!(
            errors
                .iter()
                .any(|(code, line, _)| code == expected_code && *line == expected_line),
            "{name}: expected {expected_code} at line {expected_line}, got {errors:?}"
        );
    }
    let (status, errors) = check_json(&fixture("insert.slime"));
    assert_eq!(status, 1, "insert.slime: {errors:?}");
    assert!(
        errors.iter().any(|(code, line, _)| {
            code == "E0404" && matches!(*line, 6 | 7)
        }),
        "insert.slime: expected E0404 at the mutation line, got {errors:?}"
    );
}

#[test]
fn stored_text_conflicts_are_reported_at_the_mutation_or_move() {
    let cases = [
        (
            "vec_insert_mutation",
            "fn bad() {\n    let mut s = String.from(\"alpha beta\")\n    let mut v: Vec<str> = Vec.new()\n    v.insert(0usize, s.as_str())\n    s.clear()\n    println(v[0])\n}\n",
            "E0404",
            5,
        ),
        (
            "map_insert_mutation",
            "fn bad() {\n    let mut s = String.from(\"alpha beta\")\n    let mut m: Map<i32, str> = Map.new()\n    m.insert(1, s.as_str())\n    s.push_str(\"!\")\n    println(m[1])\n}\n",
            "E0404",
            5,
        ),
        (
            "or_insert_owner_move",
            "fn bad() {\n    let o = String.from(\"alpha alpha\")\n    let parts = o.split(\"zz\")\n    let mut m: Map<i32, String> = Map.new()\n    m.entry(1).or_insert(o)\n    println(parts[0])\n}\n",
            "E0404",
            5,
        ),
        (
            "loop_break_owner_move",
            "fn bad() {\n    let o = String.from(\"alpha alpha\")\n    let parts = o.split(\"zz\")\n    let mut w = loop { break o }\n    println(parts[0])\n}\n",
            "E0404",
            4,
        ),
        (
            "helper_store_owner_move",
            "fn keep(mut out: Vec<str>, text: str) {\n    out.push(text)\n}\nfn bad() {\n    let o = String.from(\"alpha alpha\")\n    let mut v: Vec<str> = Vec.new()\n    keep(mut v, o.as_str())\n    let moved = o\n    println(v[0])\n}\n",
            "E0404",
            8,
        ),
        (
            "view_struct_field_mutation",
            "view struct Holder { text: str }\nfn bad() {\n    let mut s = String.from(\"alpha\")\n    let mut h = Holder { text: s.as_str() }\n    s.clear()\n    println(h.text)\n}\n",
            "E0404",
            5,
        ),
        (
            "nested_mut_view_alias_mutation",
            "fn bad() {\n    let mut s = String.from(\"alpha\")\n    let mut outer: Vec<Vec<str>> = Vec.new()\n    outer.push(Vec.new())\n    match outer.get_mut(0usize) {\n        Some(row) => { row.push(s.as_str()) }\n        None => {}\n    }\n    s.clear()\n    s.push_str(\"omega omega omega omega\")\n    println(outer[0][0])\n}\n",
            "E0404",
            9,
        ),
        (
            "chained_mut_view_field_assignment",
            "view struct Holder { text: str }\nfn bad() {\n    let mut s = String.from(\"alpha\")\n    let mut outer: Vec<Holder> = Vec.new()\n    outer.push(Holder { text: \"static\" })\n    outer.get_mut(0usize).unwrap().text = s.as_str()\n    s.clear()\n    s.push_str(\"omega omega omega omega\")\n    println(outer[0].text)\n}\n",
            "E0404",
            7,
        ),
        (
            "chained_mut_view_index_assignment",
            "fn bad() {\n    let mut s = String.from(\"alpha\")\n    let mut outer: Vec<Vec<str>> = Vec.new()\n    let inner: Vec<str> = [\"static\"]\n    outer.push(inner)\n    outer.get_mut(0usize).unwrap()[0usize] = s.as_str()\n    s.clear()\n    s.push_str(\"omega omega omega omega\")\n    println(outer[0][0])\n}\n",
            "E0404",
            7,
        ),
        (
            "helper_returned_holder_field_assignment",
            "view struct Holder { text: str }\nfn borrow_holder(mut outer: Vec<Holder>) -> mut Holder from outer {\n    outer.get_mut(0usize).unwrap()\n}\nfn bad() {\n    let mut s = String.from(\"alpha\")\n    let mut outer: Vec<Holder> = Vec.new()\n    outer.push(Holder { text: \"static\" })\n    borrow_holder(mut outer).text = s.as_str()\n    s.clear()\n    s.push_str(\"omega omega omega omega\")\n    println(outer[0].text)\n}\n",
            "E0404",
            10,
        ),
        (
            "helper_returned_vec_index_assignment",
            "fn borrow_row(mut outer: Vec<Vec<str>>) -> mut Vec<str> from outer {\n    outer.get_mut(0usize).unwrap()\n}\nfn bad() {\n    let mut s = String.from(\"alpha\")\n    let mut outer: Vec<Vec<str>> = Vec.new()\n    let inner: Vec<str> = [\"static\"]\n    outer.push(inner)\n    borrow_row(mut outer)[0usize] = s.as_str()\n    s.clear()\n    s.push_str(\"omega omega omega omega\")\n    println(outer[0][0])\n}\n",
            "E0404",
            10,
        ),
        (
            "helper_returned_vec_insert_call",
            "fn borrow_row(mut outer: Vec<Vec<str>>) -> mut Vec<str> from outer {\n    outer.get_mut(0usize).unwrap()\n}\nfn bad() {\n    let mut s = String.from(\"alpha\")\n    let mut outer: Vec<Vec<str>> = Vec.new()\n    outer.push(Vec.new())\n    borrow_row(mut outer).insert(0usize, s.as_str())\n    s.clear()\n    s.push_str(\"omega omega omega omega\")\n    println(outer[0][0])\n}\n",
            "E0404",
            9,
        ),
        (
            "labeled_helper_argument_reorder",
            "fn pick(tag: i32, mut outer: Vec<Vec<str>>) -> mut Vec<str> from outer {\n    outer.get_mut(0usize).unwrap()\n}\nfn bad() {\n    let mut s = String.from(\"alpha\")\n    let mut outer: Vec<Vec<str>> = Vec.new()\n    outer.push([\"static\"])\n    pick(outer: mut outer, tag: 1)[0usize] = s.as_str()\n    s.clear()\n    s.push_str(\"omega omega omega omega\")\n    println(outer[0][0])\n}\n",
            "E0404",
            9,
        ),
        (
            "labeled_method_argument_reorder",
            "struct K { tag: i32 }\nimpl K {\n    fn pick(self, tag: i32, mut outer: Vec<Vec<str>>) -> mut Vec<str> from outer {\n        outer.get_mut(0usize).unwrap()\n    }\n}\nfn bad() {\n    let mut s = String.from(\"alpha\")\n    let k = K { tag: 0 }\n    let mut outer: Vec<Vec<str>> = Vec.new()\n    outer.push([\"static\"])\n    k.pick(outer: mut outer, tag: 1)[0usize] = s.as_str()\n    s.clear()\n    s.push_str(\"omega omega omega omega\")\n    println(outer[0][0])\n}\n",
            "E0404",
            13,
        ),
    ];
    for (label, source, expected_code, expected_line) in cases {
        let path = temp_file(label, source);
        let (status, errors) = check_json(&path);
        let _ = fs::remove_file(&path);
        assert_eq!(status, 1, "{label}: {errors:?}");
        assert!(
            errors
                .iter()
                .any(|(code, line, _)| code == expected_code && *line == expected_line),
            "{label}: expected {expected_code} at line {expected_line}, got {errors:?}"
        );
    }
}

#[test]
fn valid_stored_view_runs_on_all_engines() {
    let source = r#"fn count(len: usize) -> usize {
    let mut s = String.from("alpha beta")
    let mut v: Vec<str> = Vec.new()
    v.insert(0usize, s.as_str())
    let n = v[0].len()
    s.clear()
    len + n
}
pub fn main() {
    println(count(1usize))
}
"#;
    let path = temp_file("valid_run", source);
    let (status, errors) = check_json(&path);
    assert_eq!(status, 0, "valid stored view refused: {errors:?}");
    for backend in ["vm", "jit", "native"] {
        let output = Command::new(env!("CARGO_BIN_EXE_slime"))
            .args([
                "run",
                path.to_str().expect("utf8 path"),
                "--backend",
                backend,
                "--no-record",
            ])
            .output()
            .expect("slime run");
        assert!(
            output.status.success(),
            "{backend}: {output:?}"
        );
        assert_eq!(
            String::from_utf8_lossy(&output.stdout).trim(),
            "11",
            "{backend}"
        );
    }
    let _ = fs::remove_file(&path);
}
