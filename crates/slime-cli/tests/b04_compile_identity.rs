//! The planner may read its executable during compilation, but the
//! resulting cache must still depend on the entire executable and only
//! change when a verified test program is ready to run.
use slime_lsp::json::{parse_json, JsonValue};
use std::{fs, io, process::Command};

#[test]
fn compiler_identity_and_failed_compile_preserve_verdicts() -> io::Result<()> {
    let exe = env!("CARGO_BIN_EXE_slime");
    let root = std::env::temp_dir().join(format!("slime_b04_identity_{}", std::process::id()));
    fs::create_dir(&root)?;
    let package = root.join("pkg");
    fs::create_dir_all(package.join("src"))?;
    fs::write(
        package.join("slime.toml"),
        "[package]\nname = \"identity\"\nversion = \"0.1.0\"\nedition = \"2026\"\n[lib]\npath = \"src/lib.slime\"\n",
    )?;
    let source = package.join("src/lib.slime");
    let valid = "pub fn inc(n: i32) -> i32 { n + 1 }\ntest \"check\" { assert inc(4) == 5 }\n";
    let cache = root.join("cache");
    let run = || {
        Command::new(exe)
            .env("SLIME_CACHE_DIR", &cache)
            .arg("test")
            .arg(&package)
            .args(["--reuse", "--no-record", "--json"])
            .output()
    };
    fs::write(&source, valid)?;
    let first = run()?;
    assert!(first.status.success(), "{first:?}");

    let mut entries = fs::read_dir(cache.join("tests-v2"))?;
    let slot = entries.next().expect("one cache slot")?.path();
    assert!(entries.next().is_none());
    let verdicts = fs::read(&slot)?;
    let header = std::str::from_utf8(&verdicts[32..]).expect("text verdicts");
    let mut digest = blake3::Hasher::new();
    io::copy(&mut fs::File::open(exe)?, &mut digest)?;
    let expected = digest.finalize().to_string();
    assert_eq!(header.split_whitespace().nth(2), Some(expected.as_str()));

    fs::write(&source, "pub fn inc(n: i32) -> i32 { missing_name }\n")?;
    let failed = run()?;
    assert_eq!(failed.status.code(), Some(1), "{failed:?}");
    assert_eq!(fs::read(&slot)?, verdicts);
    fs::write(&source, valid)?;
    let restored = run()?;
    assert!(restored.status.success(), "{restored:?}");
    let report = parse_json(std::str::from_utf8(&restored.stdout).expect("UTF-8")).expect("JSON");
    assert_eq!(report.get("reused").and_then(JsonValue::as_u64), Some(1));
    fs::remove_dir_all(root)
}
