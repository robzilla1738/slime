//! Reuse must track changed code even when the working directory needs escaping.
use std::fs;
use std::process::Command;

#[test]
fn web_reuse_invalidates_after_source_change_in_a_spaced_directory() {
    let dir = std::env::temp_dir().join(format!("slime wasm (review) {}", std::process::id()));
    fs::create_dir_all(&dir).expect("create output fixture");
    let src = dir.join("sample.slime");
    let out = dir.join("web output");
    let build = |expected: &str| {
        let run = Command::new(env!("CARGO_BIN_EXE_slime"))
            .current_dir(&dir)
            .env("SLIME_CACHE_DIR", dir.join("cache"))
            .args([
                "build",
                "sample.slime",
                "--target",
                "web",
                "--reuse",
                "--json",
                "--out",
            ])
            .arg(&out)
            .output()
            .expect("invoke Slime web build");
        assert!(run.status.success(), "{run:?}");
        let json = String::from_utf8(run.stdout).expect("decode build JSON");
        assert!(
            json.contains(&format!(r#""wasm_reuse":"{expected}""#)),
            "{json}"
        );
        fs::read(out.join("sample.wasm")).expect("read emitted Wasm")
    };
    fs::write(&src, "pub fn amount() -> i32 { 37 }\n").expect("write initial source");
    let first = build("miss");
    assert_eq!(first, build("hit"));
    fs::write(&src, "pub fn amount() -> i32 { 38 }\n").expect("write updated source");
    let second = build("miss");
    assert_ne!(first, second);
    assert_eq!(second, build("hit"));
    fs::remove_dir_all(dir).expect("remove output fixture");
}
