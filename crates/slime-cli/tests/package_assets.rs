//! Embedded assets resolve relative to their declaring package on every invocation.
use std::{fs, path::Path, process::Command};

fn package(dir: &Path, name: &str, deps: &str, source: &str, data: &[u8]) {
    fs::create_dir_all(dir.join("src")).expect("create source directory");
    fs::write(dir.join("slime.toml"), format!(
        "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n[lib]\npath = \"src/lib.slime\"\n{deps}"
    )).expect("write manifest");
    fs::write(dir.join("src/lib.slime"), source).expect("write source");
    fs::write(dir.join("sample.bin"), data).expect("write asset");
}

#[test]
fn dependency_asset_and_root_asset_use_independent_bases() {
    let root = std::env::temp_dir().join(format!("slime-pkg-assets-{}", std::process::id()));
    let app = root.join("app");
    let dep = root.join("weights");
    package(
        &dep,
        "weights",
        "",
        r#"
pub fn weight() -> usize {
    let data = embed("sample.bin")
    data.len()
}
"#,
        b"abc",
    );
    package(
        &app,
        "app",
        "[dependencies]\nweights = { path = \"../weights\" }\n",
        r#"
use weights.*
test "local" { let values = embed("sample.bin")
    assert values.len() == 2usize }
test "imported" { assert weight() == 3usize }
"#,
        b"ab",
    );
    fs::write(root.join("sample.bin"), b"unrelated").expect("write unrelated file");
    let run = || {
        Command::new(env!("CARGO_BIN_EXE_slime"))
            .current_dir(&root)
            .env("SLIME_CACHE_DIR", root.join("cache"))
            .args(["test", "app", "--no-record", "--reuse", "--json"])
            .output()
            .expect("launch slime")
    };
    let first = run();
    assert!(first.status.success(), "{first:?}");
    fs::write(dep.join("sample.bin"), b"changed").expect("change dependency asset only");
    let second = run();
    assert_eq!(second.status.code(), Some(1));
    let output = String::from_utf8_lossy(&second.stdout);
    assert!(
        output.contains(r#""name":"imported","passed":false"#),
        "{second:?}"
    );
    assert!(
        output.contains(r#""name":"local","passed":true"#),
        "{second:?}"
    );
}
