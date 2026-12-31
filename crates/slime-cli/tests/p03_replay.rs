//! P03 checks candidate code, including observable behavior of source-compatible dependencies.
use std::{
    fs, io,
    path::PathBuf,
    process::{Command, Output},
};

struct Pair(PathBuf);
impl Pair {
    fn create(tag: &str, source: &str) -> io::Result<Self> {
        let path = std::env::temp_dir().join(format!("slime-p03-{tag}-{}", std::process::id()));
        fs::create_dir_all(&path)?;
        let dir = path.canonicalize()?;
        for (rel, version) in [("old", "1.0.0"), ("new", "1.0.1")] {
            let root = dir.join(rel);
            fs::create_dir_all(&root)?;
            fs::write(root.join("slime.toml"),format!("[package]\nname = \"counter\"\nversion = \"{version}\"\ntargets = [\"native\"]\n"))?;
            fs::write(root.join("lib.slime"), source)?;
        }
        let app = dir.join("app");
        fs::create_dir_all(&app)?;
        fs::write(app.join("slime.toml"),"[package]\nname = \"client\"\ntargets = [\"native\"]\nedition = \"0.4\"\n[dependencies]\ncounter = { path = \"../old\" } # keep this line\n")?;
        fs::write(app.join("lib.slime"),"use counter.count\npub fn call(n:u32)->u32 { count(n) }\ntest \"count\" { assert call(3u32) == 3u32 }\n")?;
        Ok(Self(dir))
    }
    fn run(&self, args: &[&str], code: i32) -> io::Result<String> {
        let Output {
            stdout,
            stderr,
            status,
        } = Command::new(env!("CARGO_BIN_EXE_slime"))
            .current_dir(&self.0)
            .arg("upgrade-diff")
            .args(args)
            .arg("--json")
            .output()?;
        assert_eq!(
            status.code(),
            Some(code),
            "{} {}",
            String::from_utf8_lossy(&stdout),
            String::from_utf8_lossy(&stderr)
        );
        Ok(String::from_utf8(stdout).expect("UTF8"))
    }
}

const FUNC: &str = "pub fn count(x:u32)->u32 { x }";

#[test]
fn equal_return_with_increased_peak_is_breaking() -> io::Result<()> {
    let source="pub fn count(x:u32)->u32 { let v: Vec<u32> = Vec.with_capacity(4usize)\nx + v.len().to_u32() }";
    let pair = Pair::create("peak", source)?;
    fs::write(
        pair.0.join("new/lib.slime"),
        source.replace("4usize", "70usize"),
    )?;
    let data = pair.run(&["old", "new", "--consumer", "app"], 3)?;
    assert!(
        data.contains("peak memory 80 -> 1400 bytes") && data.contains("\"tests\":1"),
        "{data}"
    );
    fs::write(
        pair.0.join("new/lib.slime"),
        "pub fn count(x:u32)->u32 { x+1u32 }",
    )?;
    assert!(pair
        .run(&["old", "new", "--consumer", "app"], 3)?
        .contains("trap"));
    Ok(())
}

#[test]
fn replay_demands_agreement_with_baseline_and_exact_requested_result() -> io::Result<()> {
    let pair = Pair::create("records", FUNC)?;
    let path = pair.0.join("cases.jsonl");
    let line =
        r#"{"id":"p01","package":"counter","function":"count","args":["u32:7"],"expect":"u32:7"}"#;
    let args = ["old", "new", "--history", "cases.jsonl"];
    fs::write(&path, line)?;
    assert!(pair.run(&args, 0)?.contains("\"recordings\":1"));
    fs::write(
        pair.0.join("new/lib.slime"),
        "pub fn count(x:u32)->u32 { x+1u32 }",
    )?;
    fs::write(&path, format!("{line}\n{}", line.replace("p01", "p02")))?;
    let out = pair.run(&args, 3)?;
    assert!(out.contains("\"wanted\":false") && out.contains("\"count\":2"));
    fs::write(&path, line.replace('}', ",\"wanted\":\"u32:8\"}"))?;
    assert!(pair.run(&args, 0)?.contains("\"wanted\":true"));
    for bad in [
        String::new(),
        format!("{line}\n{line}"),
        line.replace("counter", "ghost"),
        line.replace("u32:7", "i32:7"),
        line.replace("\"expect\":\"u32:7\"", "\"expect\":\"u32:99\""),
    ] {
        fs::write(&path, bad)?;
        pair.run(&args, 1)?;
    }
    Ok(())
}
