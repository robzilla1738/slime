//! A combined edition and version change must preserve unrelated bytes.
use slime_lsp::json::{parse_json, JsonValue};
use std::{fs, io, process::Command};

#[test]
fn upgrade_paths_with_spaces_and_literal_braces_round_trip() -> io::Result<()> {
    let root = std::env::temp_dir().join(format!("slime edition review {}", std::process::id()));
    fs::create_dir(&root)?;
    for (name, version) in [("dep lib 1", "1.0.0"), ("dep lib 2", "1.0.1")] {
        let dep = root.join(name);
        fs::create_dir_all(dep.join("src"))?;
        fs::write(dep.join("slime.toml"), format!("[package]\nname = \"counter\"\nversion = \"{version}\"\nedition = \"0.4\"\n[lib]\npath = \"src/lib.slime\"\n"))?;
        fs::write(dep.join("src/lib.slime"), "pub fn answer() -> i32 { 42 }\n")?;
    }
    let app = root.join("demo");
    fs::create_dir_all(app.join("src"))?;
    let manifest = app.join("slime.toml");
    let source = app.join("src/lib.slime");
    let before = concat!(
        "[package]\r\nname = \"demo\"\r\nversion = \"1.0.0\"\r\n",
        "edition = \"0.4\" # retain\r\n[lib]\r\npath = \"src/lib.slime\"\r\n",
        "[dependencies]\r\ncounter = { path = \"../dep lib 1\" } # \"../dep lib 1\"\r\n",
    );
    let program = r#"use counter.{answer}
// keep me
pub fn announce() { println("literal {twenty}") }
test "keep" { assert answer() == 42 }
"#;
    fs::write(&manifest, before)?;
    fs::write(&source, program)?;
    let run = |args: &[&str]| -> io::Result<JsonValue> {
        let out = Command::new(env!("CARGO_BIN_EXE_slime"))
            .current_dir(&root)
            .arg("upgrade-diff")
            .args(args)
            .arg("--json")
            .output()?;
        assert!(out.status.success(), "{args:?}: {out:?}");
        Ok(parse_json(&String::from_utf8_lossy(&out.stdout)).expect("upgrade report"))
    };
    let upgrade = |flag| {
        run(&[
            "dep lib 1",
            "dep lib 2",
            "--consumer",
            "demo",
            "--edition",
            "0.5",
            flag,
        ])
    };
    let preview = upgrade("--plan")?;
    let plan = preview.get("proposal").expect("plan");
    assert_eq!(plan.get("applied"), Some(&JsonValue::Bool(false)));
    assert_eq!(fs::read_to_string(&manifest)?, before);
    assert_eq!(fs::read_to_string(&source)?, program);
    assert_eq!(fs::read_dir(&app)?.count(), 2);
    let report = upgrade("--apply")?;
    let applied = report.get("proposal").expect("applied proposal");
    assert_eq!(applied.get("applied"), Some(&JsonValue::Bool(true)));
    assert_eq!(applied.get("edits"), plan.get("edits"));
    assert_eq!(
        fs::read_to_string(&manifest)?,
        before
            .replace("0.4", "0.5")
            .replacen("dep lib 1", "dep lib 2", 1)
    );
    let rewritten = fs::read_to_string(&source)?;
    for part in ["Console", "// keep me", "{{twenty}}"] {
        assert!(rewritten.contains(part), "{rewritten}");
    }
    assert!(!app.join("slime.lock").exists());
    let token = applied
        .get("restore")
        .and_then(JsonValue::as_str)
        .expect("restore digest");
    let restored = run(&["demo", "--restore", token])?;
    assert_eq!(
        restored.get("restored").and_then(JsonValue::as_str),
        Some(token)
    );
    assert_eq!(fs::read_to_string(&manifest)?, before);
    assert_eq!(fs::read_to_string(&source)?, program);
    assert!(!app.join("slime.lock").exists());
    fs::remove_dir_all(root)
}
