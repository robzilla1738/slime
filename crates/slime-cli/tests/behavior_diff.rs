//! CLI tests for ordered comparisons, scoped expectations and incomplete observations.
use slime_lsp::json::{parse_json, JsonValue as Json};
use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};

struct Fixture(PathBuf);

impl Fixture {
    fn new(label: &str, base: &str, candidate: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "slime_diff_{label}_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos(),
        ));
        fs::create_dir(&dir).expect("create workspace");
        fs::write(dir.join("base.slime"), base).expect("baseline");
        fs::write(dir.join("new.slime"), candidate).expect("candidate");
        Self(dir)
    }

    fn run(&self, case: &str, args: &[&str]) -> Output {
        fs::write(self.0.join("inputs.case"), case).expect("case");
        Command::new(env!("CARGO_BIN_EXE_slime"))
            .current_dir(&self.0)
            .args([
                "diff",
                "base.slime",
                "new.slime",
                "--case",
                "inputs.case",
                "--json",
            ])
            .args(args)
            .output()
            .expect("run slime diff")
    }

    fn check(&self, case: &str, args: &[&str], code: i32, verdict: &str) -> Json {
        let run = self.run(case, args);
        assert_eq!(run.status.code(), Some(code), "{run:?}");
        let json = parse_json(std::str::from_utf8(&run.stdout).expect("utf8")).expect("JSON");
        assert_eq!(
            json.get("verdict").and_then(Json::as_str),
            Some(verdict),
            "{json:?}"
        );
        json
    }
}

const BASE: &str = r#"
pub struct Counter { value: u64 }
pub fn start() -> Counter { Counter { value: 9007199254740992u64 } }
pub fn add(mut c: Counter, n: u64) { c.value += n }
pub fn clear(mut c: Counter) { c.value = 0u64 }
"#;

const OBSERVE: &str = "case v1 changes
init start
watch state.value
step first add u64:0
step next add u64:1
step reset clear
";

#[test]
fn first_difference_survives_reconvergence_and_large_integers() {
    let fixture = Fixture::new("counter", BASE, &BASE.replace("+= n", "+= n + 1u64"));
    let report = fixture.check(OBSERVE, &["--prefix", "one.case"], 1, "needs_review");
    let first = report.get("first_difference").expect("difference");
    assert_eq!(
        first.get("before").and_then(Json::as_str),
        Some("u64:9007199254740992")
    );
    assert_eq!(
        first.get("after").and_then(Json::as_str),
        Some("u64:9007199254740993")
    );
    assert_eq!(
        report.get("last_compared_step_equal"),
        Some(&Json::Bool(true))
    );
    let prefix = fs::read_to_string(fixture.0.join("one.case")).expect("prefix");
    let reduced = fixture.check(&prefix, &[], 1, "needs_review");
    assert_eq!(reduced.get("first_difference"), Some(first));
    assert_eq!(
        reduced.get("steps_compared").and_then(Json::as_u64),
        Some(1)
    );
    let retry = fixture.run(OBSERVE, &["--prefix", "one.case"]);
    assert!(!retry.status.success());
    assert_eq!(
        fs::read_to_string(fixture.0.join("one.case")).expect("prefix"),
        prefix
    );
}

#[test]
fn expectations_are_exact_and_cannot_hide_later_changes() {
    let fixture = Fixture::new("expected", BASE, &BASE.replace("+= n", "+= n + 1u64"));
    let partial =
        format!("{OBSERVE}accept first state.value u64:9007199254740992 u64:9007199254740993\n");
    let report = fixture.check(&partial, &[], 1, "needs_review");
    assert_eq!(
        report
            .get("first_review")
            .and_then(|o| o.get("step"))
            .and_then(Json::as_str),
        Some("next")
    );
    let full =
        format!("{partial}accept next state.value u64:9007199254740993 u64:9007199254740995\n");
    fixture.check(&full, &[], 0, "intended_change");
    let equal = Fixture::new("same", BASE, BASE);
    equal.check(OBSERVE, &[], 0, "equivalent_observations");
    equal.check(&full, &[], 1, "needs_review");
}

#[test]
fn unsupported_and_missing_observations_are_never_equivalent() {
    let program="pub fn read() -> f32 uses { Clock } { Clock.delta_secs() }\npub fn id(x: u32) -> u32 { x }";
    let fixture = Fixture::new("clock", program, program);
    let case = "case v1 io\nwatch result\nstep ok id u32:1\nstep missing read";
    let report = fixture.check(case, &[], 4, "missing_coverage");
    assert_eq!(report.get("steps_compared").and_then(Json::as_u64), Some(1));
    assert!(report
        .get("missing")
        .and_then(Json::as_str)
        .expect("explanation")
        .contains("Clock"));
    for invalid in [
        "watch result.wrong\nstep x id u32:1",
        "watch result\nstep x id i32:1",
        "watch result\nstep x unknown",
    ] {
        fixture.check(
            &format!("case v1 bad\n{invalid}"),
            &[],
            4,
            "missing_coverage",
        );
    }
}

#[test]
fn empty_or_ambiguous_cases_fail_before_comparison() {
    let fixture = Fixture::new("bad", BASE, BASE);
    for invalid in [
        "case v1 empty\nwatch result",
        "case v1 dup\nwatch result\nstep a start\nstep a start",
        "case v1 fail\nwatch result result\nstep a start",
        "case v1 fail\nwatch result\nstep a start\naccept unknown result u32:1 u32:2",
    ] {
        let report = fixture.run(invalid, &[]);
        assert!(!report.status.success());
        assert!(report.stdout.is_empty());
    }
}

#[test]
fn stdout_is_an_explicit_exact_byte_projection() {
    let fixture = Fixture::new(
        "output",
        r#"pub fn show() uses { Console } { println("A") }"#,
        r#"pub fn show() uses { Console } { println("B") }"#,
    );
    let case="case v1 output\nwatch stdout\nstep a show\nstep b show\naccept a stdout hex:410a hex:420a\naccept b stdout hex:410a hex:420a";
    fixture.check(case, &[], 0, "intended_change");
}

#[test]
fn mcp_shares_cli_observations_without_leaking_extra_stdout() {
    use std::io::Write;
    use std::process::Stdio;

    let fixture = Fixture::new("mcp", BASE, &BASE.replace("+= n", "+= n + 1u64"));
    let expected = fixture.check(OBSERVE, &[], 1, "needs_review");
    let mut child = Command::new(env!("CARGO_BIN_EXE_slime"))
        .current_dir(&fixture.0)
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("start MCP");
    let requests = [
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#,
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"slime_diff","arguments":{"base":"base.slime","candidate":"new.slime","case":"inputs.case"}}}"#,
        r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"slime_ci_plan","arguments":{"base":"HEAD"}}}"#,
        r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"slime_diff","arguments":{"base":"base.slime","candidate":"base.slime","case":"inputs.case"}}}"#,
    ];
    let mut input = child.stdin.take().expect("stdin");
    for request in requests {
        writeln!(input, "{request}").expect("write request");
    }
    drop(input);
    let output = child.wait_with_output().expect("read replies");
    assert!(output.status.success());
    let lines = String::from_utf8(output.stdout).expect("UTF-8");
    let replies: Vec<_> = lines
        .lines()
        .map(|line| parse_json(line).expect("RPC JSON"))
        .collect();
    assert_eq!(replies.len(), requests.len());
    let list = replies[0].to_json_string();
    assert!(list.contains("slime_diff") && list.contains("slime_ci_plan"));
    let report = |index: usize, error: bool| {
        let result = replies[index].get("result").expect("tool reply");
        assert_eq!(result.get("isError"), Some(&Json::Bool(error)));
        let content = result
            .get("content")
            .and_then(Json::as_array)
            .expect("content");
        parse_json(
            content[0]
                .get("text")
                .and_then(Json::as_str)
                .expect("report"),
        )
        .expect("JSON report")
    };
    assert_eq!(report(1, true), expected);
    let plan = report(2, false);
    assert_eq!(plan.get("shadow_only"), Some(&Json::Bool(true)));
    assert_eq!(plan.get("full"), Some(&Json::Bool(true)));
    assert_eq!(
        report(3, false).get("verdict").and_then(Json::as_str),
        Some("equivalent_observations")
    );
}

#[test]
fn identical_source_and_changed_embedded_bytes_have_distinct_identities() {
    let src = "pub fn sample() -> u32 { let data = embed(\"price.bin\")\n data[0usize].to_u32() }";
    let fixture = Fixture::new("embed", src, src);
    let case = "case v1 price\nwatch result\nstep read sample";
    let observe = |byte| {
        fs::write(fixture.0.join("price.bin"), [byte]).expect("asset");
        let result = fixture.check(case, &[], 0, "equivalent_observations");
        assert_eq!(
            result.get("baseline_blake3"),
            result.get("candidate_blake3")
        );
        result.get("baseline_blake3").expect("identity").clone()
    };
    let first = observe(42);
    assert_ne!(first, observe(43));
    assert_eq!(first, observe(42));
}

#[test]
fn keeping_a_baseline_requires_an_observed_unapproved_failure() {
    let fixture = Fixture::new("keep", BASE, &BASE.replace("+= n", "+= n + 1u64"));
    let keep = ["--keep-baseline", "test.slime"];
    let path = fixture.0.join("test.slime");
    let partial =
        format!("{OBSERVE}accept first state.value u64:9007199254740992 u64:9007199254740993\n");
    let missing = format!("{OBSERVE}step missing absent");
    for case in [partial, missing] {
        let run = fixture.run(&case, &keep);
        assert!(!run.status.success());
        assert!(!path.exists());
    }
    let report = fixture.check(OBSERVE, &keep, 1, "needs_review");
    assert_eq!(
        report.get("verified_test").and_then(Json::as_str),
        Some("test.slime")
    );
    let saved = fs::read_to_string(&path).expect("read generated test");
    assert!(saved.contains("== 9007199254740992"));
    assert!(saved.contains("== 9007199254740993"));
    assert!(saved.contains("== 0"));
    let again = fixture.run(OBSERVE, &keep);
    assert!(String::from_utf8_lossy(&again.stderr).contains("cannot create test"));
    assert_eq!(
        fs::read_to_string(path).expect("verify preserved test"),
        saved
    );
}

#[test]
fn reduction_retains_approved_transitions_and_the_first_unapproved_observation() {
    let fixture = Fixture::new("reduce", BASE, &BASE.replace("+= n", "+= n + 1u64"));
    let case =
        format!("{OBSERVE}accept first state.value u64:9007199254740992 u64:9007199254740993\n");
    let report = fixture.check(&case, &["--reduce", "smaller.case"], 1, "needs_review");
    let saved = fs::read_to_string(fixture.0.join("smaller.case")).expect("read reduced case");
    assert!(saved.contains("accept first"));
    assert!(!saved.contains("step reset"));
    let replay = fixture.check(&saved, &[], 1, "needs_review");
    assert_eq!(report.get("first_review"), replay.get("first_review"));
}

#[test]
fn impact_tracks_callers_even_when_observed_result_is_unchanged() {
    let base = "pub fn inner() -> u32 { 1u32 }
pub fn outer() -> u32 { inner() }";
    let f = Fixture::new("impact", base, &base.replace("1u32", "1u32 + 0u32"));
    let report = f.check("case v1 impact\nwatch result\nstep check outer\n", &[], 0, "equivalent_observations");
    let impact = report.get("impact").expect("impact");
    assert!(impact.get("affected").expect("callers").to_json_string().contains("outer"));
    assert_eq!(impact.get("can_skip_tests"), Some(&Json::Bool(false)));
}

#[test]
fn unchanged_observation_still_reports_record_layout_change() {
    let base = "pub struct Point { x: u32, y: u32 }\npub fn outer() -> u32 { 7u32 }";
    let fixture = Fixture::new("layout", base, &base.replace("y: u32", "y: u64"));
    let report = fixture.check("case v1 layout\nwatch result\nstep check outer\n", &[], 0, "equivalent_observations");
    let impact = report.get("impact").expect("impact");
    let layouts = impact.get("layout_changes").expect("layouts").to_json_string();
    assert!(layouts.contains("Point"), "{layouts}");
    assert!(layouts.contains("\"size\":16"), "{layouts}");
    assert!(layouts.contains("\"std430\":null"), "{layouts}");
    assert!(impact.get("affected").expect("affected").to_json_string().contains("outer"));
}

#[test]
fn retained_cases_preserve_target_and_reject_ambiguous_selection() {
    let fixture = Fixture::new("web", BASE, &BASE.replace("+= n", "+= n + 1u64"));
    let (header, rest) = OBSERVE.trim().split_once('\n').expect("case header");
    let case = format!("{header}\ntarget web\n{rest}\n");
    for mode in ["--prefix", "--reduce"] {
        let path = format!("saved{mode}.case");
        let report = fixture.check(&case, &[mode, &path], 1, "needs_review");
        assert_eq!(report.get("target").and_then(Json::as_str), Some("web"));
        let saved = fs::read_to_string(fixture.0.join(&path)).expect("saved case");
        assert_eq!(saved.lines().nth(1), Some("target web"));
        let replay = fixture.check(&saved, &[], 1, "needs_review");
        assert_eq!(report.get("first_difference"), replay.get("first_difference"));
    }
    for directive in ["target web\ntarget native", "target gpu", "target web extra"] {
        let run = fixture.run(&format!("{header}\n{directive}\n{rest}"), &[]);
        assert!(!run.status.success());
        assert!(String::from_utf8_lossy(&run.stderr).contains("invalid diff directive"));
    }
}
