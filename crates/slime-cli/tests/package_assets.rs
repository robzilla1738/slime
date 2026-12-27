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

#[test]
fn embed_preserves_every_byte_on_vm_verified_jit_and_native() {
    let root = std::env::temp_dir().join(format!("slime-binary-asset-{}", std::process::id()));
    fs::create_dir_all(root.join("src")).expect("create binary package");
    fs::write(
        root.join("slime.toml"),
        "[package]\nname = \"ramp\"\nedition = \"0.5\"\n",
    )
    .expect("write manifest");
    fs::write(root.join("shader.spv"), (0..=255u8).collect::<Vec<_>>()).expect("write binary");
    fs::write(
        root.join("src/main.slime"),
        r#"
fn verify() -> bool {
    let data = embed("shader.spv")
    if data.len() != 256usize { return false }
    let mut i = 0usize
    while i < data.len() {
        if data[i].to_usize() != i { return false }
        i += 1usize
    }
    true
}
fn main() -> bool { verify() }
test "raw bytes" { assert verify() }
"#,
    )
    .expect("write source");
    for args in [
        &["test", ".", "--backend", "vm", "--no-record"][..],
        &["test", ".", "--backend", "jit", "--jit-verify", "--no-record"],
        &["build", ".", "--target", "native", "--release", "--out", "out"],
    ] {
        let result = Command::new(env!("CARGO_BIN_EXE_slime"))
            .current_dir(&root)
            .args(args)
            .output()
            .expect("run slime");
        assert!(result.status.success(), "{args:?}: {result:?}");
        if args[0] == "test" {
            assert!(String::from_utf8_lossy(&result.stdout).contains("raw bytes ... ok"), "{result:?}");
        }
    }
    fs::remove_file(root.join("shader.spv")).expect("unlink build input before running");
    let exe = root.join("out").join(format!("ramp{}", std::env::consts::EXE_SUFFIX));
    let result = Command::new(exe).current_dir(&root).output().expect("run native binary");
    assert!(result.status.success(), "{result:?}");
    assert_eq!(String::from_utf8_lossy(&result.stdout).trim(), "true");
    fs::remove_dir_all(root).expect("remove binary package");
}
