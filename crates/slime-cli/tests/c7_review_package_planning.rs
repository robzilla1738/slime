//! Editing a path dependency must invalidate every affected verdict.
use slime_lsp::json::{parse_json, JsonValue};
use std::fs;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

#[test]
fn package_plan_survives_compile_failure_and_invalidates_a_changed_dependency() {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("slime plan {} {stamp}", std::process::id()));
    let dep = dir.join("dep");
    let dependencies = "[dependencies]\nanswers = { path = \"dep\", capabilities = [] }\n";
    for (root, name, deps) in [(&dir, "plan_probe", dependencies), (&dep, "answers", "")] {
        fs::create_dir_all(root.join("src")).expect("package");
        let manifest = format!(
            "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2026\"\n[lib]\npath = \"src/lib.slime\"\n{deps}"
        );
        fs::write(root.join("slime.toml"), manifest).expect("manifest");
    }
    fs::write(dir.join("src/lib.slime"),
        "use answers.{answer}\ntest \"value\" { assert answer() == 42 }\ntest \"unrelated\" { assert true }\n"
    ).expect("root suite");
    let run = |mode: &str, expr: &str, pass: bool| {
        let text =
            format!("fn helper() -> i32 {{ {expr} }}\npub fn answer() -> i32 {{ helper() }}\n");
        fs::write(dep.join("src/lib.slime"), text).expect("dependency");
        let output = Command::new(env!("CARGO_BIN_EXE_slime"))
            .current_dir(&dir)
            .env("SLIME_CACHE_DIR", dir.join("cache"))
            .args(["test", ".", "--offline", "--no-record", "--json", mode])
            .output()
            .expect("slime test");
        let out = String::from_utf8(output.stdout).expect("json");
        let err = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.success(), pass, "{out} {err}");
        if expr == "unknown_callee()" {
            assert!(format!("{out}{err}").contains("unknown_callee"));
            return;
        }
        let report = parse_json(&out).expect("JSON report");
        let count = |key| {
            report
                .get(key)
                .and_then(JsonValue::as_u64)
                .expect("test count")
        };
        let expected = match (mode, expr) {
            ("--plan", _) => (2, 0, 0),
            ("--reuse", "42") => (0, 2, 0),
            _ => (1, 1, 1),
        };
        assert_eq!(
            (count("executed"), count("reused"), count("failed")),
            expected,
            "{out}"
        );
    };
    run("--plan", "42", true);
    run("--reuse", "unknown_callee()", false);
    run("--reuse", "42", true);
    run("--reuse", "41", false);
    fs::remove_dir_all(dir).expect("cleanup scratch package");
}
