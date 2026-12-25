//! Exercise command-line compatibility status, consumer coverage and machine output.
use std::{fs, process::Command};

#[test]
fn upgrade_diff_distinguishes_breakage_invalid_input_and_compatible_updates() {
    let ws = std::env::temp_dir().join(format!("slime_upgrade_cli_{}", std::process::id()));
    for (dir, name, extra, source) in [
        (
            "before",
            "math",
            "",
            "pub fn twice(x: i32) -> i32 { x + x }",
        ),
        ("after", "math", "", "pub fn twice(x: i64) -> i64 { x + x }"),
        (
            "client",
            "client",
            "[dependencies]\nmath = \"../before\"",
            "use math.twice\npub fn calc(x: i32) -> i32 { twice(x) }",
        ),
    ] {
        let path = ws.join(dir);
        fs::create_dir_all(&path).expect("create fixture");
        fs::write(
            path.join("slime.toml"),
            format!("[package]\nname = \"{name}\"\n{extra}\n"),
        )
        .expect("manifest");
        fs::write(path.join("lib.slime"), source).expect("source");
    }
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_slime"))
            .current_dir(&ws)
            .arg("upgrade-diff")
            .args(args)
            .output()
            .expect("run slime")
    };
    assert_eq!(run(&[]).status.code(), Some(2));
    assert_eq!(run(&["before", "before", "after"]).status.code(), Some(2));
    assert!(run(&["before"]).status.success());
    assert_eq!(run(&["before", "client"]).status.code(), Some(1));
    assert!(run(&["before", "before", "--consumer", "client"])
        .status
        .success());
    let result = run(&["before", "after", "--consumer", "client", "--json"]);
    assert_eq!(result.status.code(), Some(3), "{result:?}");
    let json = String::from_utf8(result.stdout).expect("UTF-8 JSON");
    assert!(Command::new("python3")
        .args([
            "-c",
            r#"
import json, sys
report = json.loads(sys.argv[1])
assert report["breaking"] is True
assert any(c["item"] == "twice" and c["aspect"] == "signature" for c in report["changes"])
assert [c["target"] for c in report["consumers"]] == ["native", "web"]
assert all(c["errors"] for c in report["consumers"])
"#
        ])
        .arg(json)
        .status()
        .expect("parse report")
        .success());
    assert!(!ws.join("client/slime.lock").exists());
}
