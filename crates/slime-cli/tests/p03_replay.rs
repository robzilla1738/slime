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

#[test]
fn preview_apply_and_restore_preserve_bytes_and_reject_stale_writes() -> io::Result<()> {
    use slime_replay::mini_json::parse;
    let pair = Pair::create("apply", FUNC)?;
    let app = pair.0.join("app");
    let source = app.join("lib.slime");
    let manifest = app.join("slime.toml");
    let contents = fs::read_to_string(&source)?
        + "\n// Keep this note\npub fn note()->str { \"{literal}\" }\n";
    fs::write(&source, &contents)?;
    let before = fs::read_to_string(&manifest)?;
    let options = ["old", "new", "--consumer", "app", "--edition", "0.5"];
    let mut cmd = options.to_vec();
    cmd.push("--plan");
    let plan = pair.run(&cmd, 0)?;
    assert!(
        plan.contains("../new") && plan.contains("keep this line"),
        "{plan}"
    );
    assert_eq!(fs::read_to_string(&manifest)?, before);
    assert_eq!(fs::read_to_string(&source)?, contents);
    let mut cmd = options.to_vec();
    cmd.push("--apply");
    let result = pair.run(&cmd, 0)?;
    let data = parse(&result).expect("JSON");
    let token = data
        .get("proposal")
        .and_then(|x| x.get("restore"))
        .and_then(|x| x.as_str())
        .expect("undo id");
    let changed = fs::read_to_string(&manifest)?;
    assert_eq!(
        changed,
        before.replace("../old", "../new").replace("0.4", "0.5")
    );
    let edited = fs::read_to_string(&source)?;
    assert!(
        edited.contains("// Keep this note") && edited.contains("{{literal}}"),
        "{edited}"
    );
    let restore = ["app", "--restore", token];
    fs::write(&source, format!("{edited}// New comment\n"))?;
    pair.run(&restore, 1)?;
    assert_eq!(fs::read_to_string(&manifest)?, changed);
    fs::write(&source, edited)?;
    pair.run(&restore, 0)?;
    assert_eq!(fs::read_to_string(&manifest)?, before);
    assert_eq!(fs::read_to_string(&source)?, contents);
    Ok(())
}

#[test]
fn a_new_clock_request_has_no_live_fallback() -> io::Result<()> {
    let source = "pub fn tick()->u64 uses { Clock } { Clock.now_ns() }";
    let pair = Pair::create("ticks", source)?;
    let line = r#"{"id":"timer","package":"counter","function":"tick","args":[],"expect":"u64:5","calls":[{"cap":"Clock","method":"now_ns","args":[],"result":"u64:5"}]}"#;
    fs::write(pair.0.join("clock.jsonl"), line)?;
    let args = ["old", "new", "--history", "clock.jsonl"];
    pair.run(&args, 0)?;
    fs::write(
        pair.0.join("new/lib.slime"),
        "pub fn tick()->u64 uses { Clock } { let a = Clock.now_ns()\n let _b = Clock.now_ns()\n a }",
    )?;
    let result = pair.run(&args, 3)?;
    assert!(result.contains("unrecorded input Clock.now_ns"), "{result}");
    Ok(())
}

#[test]
fn apply_requires_downstream_evidence_and_refuses_regressions() -> io::Result<()> {
    let pair = Pair::create("guard", FUNC)?;
    let args = ["old", "new", "--consumer", "app", "--apply"];
    let manifest = pair.0.join("app/slime.toml");
    let before = fs::read(&manifest)?;
    fs::write(
        pair.0.join("new/lib.slime"),
        "pub fn count(x:u32)->u32 { x+1u32 }",
    )?;
    let report = pair.run(&args, 3)?;
    assert!(report.contains("\"applied\":false"));
    assert_eq!(fs::read(&manifest)?, before);
    fs::write(pair.0.join("new/lib.slime"), FUNC)?;
    fs::write(
        pair.0.join("app/lib.slime"),
        "use counter.count\npub fn call(x:u32)->u32 { count(x) }",
    )?;
    pair.run(&args, 1)?;
    assert_eq!(fs::read(&manifest)?, before);
    Ok(())
}

#[test]
fn downstream_clock_tapes_and_release_guards_are_enforced() -> io::Result<()> {
    let pair = Pair::create("fixture", FUNC)?;
    let test = r#"use counter.count
test "one" uses { Clock } replay "clock-v1|0,now_ns,,u64:9" releases "v1:0:" {
    assert Clock.now_ns() == 9u64
    assert count(1u32) == 1u32
}
"#;
    let path = pair.0.join("app/lib.slime");
    let args = ["old", "new", "--consumer", "app", "--plan"];
    fs::write(&path, test)?;
    pair.run(&args, 0)?;
    for invalid in [
        test.replace("v1:0:", "v1:1:t1"),
        test.replace("0,now_ns", "1,now_ns"),
    ] {
        fs::write(&path, invalid)?;
        pair.run(&args, 1)?;
    }
    Ok(())
}

#[test]
fn quantified_tests_require_concrete_inputs_and_check_them() -> io::Result<()> {
    let pair = Pair::create("property", FUNC)?;
    fs::write(
        pair.0.join("app/lib.slime"),
        r#"use counter.count
test "ok" (forall n:u32) { assert count(n) == n }
"#,
    )?;
    let mut args = vec!["old", "new", "--consumer", "app", "--plan"];
    pair.run(&args, 1)?;
    fs::write(
        pair.0.join("prop.jsonl"),
        r#"{"id":"q1","package":"client","function":"__test_0_ok","args":["u32:7"],"expect":"unit"}"#,
    )?;
    args.extend(["--history", "prop.jsonl"]);
    pair.run(&args, 0)?;
    fs::write(
        pair.0.join("new/lib.slime"),
        "pub fn count(x:u32)->u32 { if x==7u32 { 6u32 } else { x } }",
    )?;
    let result = pair.run(&args, 3)?;
    assert!(result.contains("trap") && result.contains("q1"), "{result}");
    Ok(())
}

#[test]
fn edition_and_dependency_share_one_reversible_manifest_edit() -> io::Result<()> {
    use slime_replay::mini_json::parse;

    let pair = Pair::create("combined-manifest", FUNC)?;
    let path = pair.0.join("app/slime.toml");
    let before = fs::read_to_string(&path)?
        .replace("edition = \"0.4\"", "edition = \"0.4\" # retain edition note")
        .replace('\n', "\r\n");
    fs::write(&path, &before)?;
    let expected = before.replace("0.4", "0.5").replace("../old", "../new");
    for action in ["--plan", "--apply"] {
        let report = pair.run(&["old", "new", "--consumer", "app", "--edition", "0.5", action], 0)?;
        let json = parse(&report).expect("upgrade report");
        let proposal = json.get("proposal").expect("proposal");
        let [edit] = proposal.get("edits").and_then(|v| v.as_arr()).expect("edits") else {
            panic!("expected one combined edit: {report}");
        };
        assert_eq!(edit.get("before").and_then(|v| v.as_str()), Some(before.as_str()));
        assert_eq!(edit.get("after").and_then(|v| v.as_str()), Some(expected.as_str()));
        if action == "--apply" {
            assert_eq!(fs::read_to_string(&path)?, expected);
            let token = proposal.get("restore").and_then(|v| v.as_str()).expect("restore");
            pair.run(&["app", "--restore", token], 0)?;
        }
        assert_eq!(fs::read_to_string(&path)?, before);
    }
    Ok(())
}
