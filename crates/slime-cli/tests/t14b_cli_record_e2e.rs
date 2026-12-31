//! End-to-end tests for `T14b` CLI `--record` native linking and `cmd_run --save-run` trace persistence.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let p = std::env::temp_dir().join(format!(
            "slime_t14b_cli_{label}_{}_{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&p).expect("create temp dir");
        Self(p)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn slime_bin() -> &'static str {
    env!("CARGO_BIN_EXE_slime")
}

#[test]
fn build_release_links_recorder_only_with_record_flag() {
    let dir = TempDir::new("build_record");
    let src = dir.path().join("app.slime");
    fs::write(&src, "pub fn main() -> i32 { 42 }\n").expect("write src");

    let out_off = dir.path().join("out_off");
    let out_on = dir.path().join("out_on");

    let st_off = Command::new(slime_bin())
        .args([
            "build",
            src.to_str().expect("utf8 src"),
            "--target",
            "native",
            "--release",
            "--out",
            out_off.to_str().expect("utf8 out_off"),
        ])
        .output()
        .expect("run build off");
    assert!(
        st_off.status.success(),
        "build --release failed:\n{}{}",
        String::from_utf8_lossy(&st_off.stdout),
        String::from_utf8_lossy(&st_off.stderr)
    );
    let bin_off = out_off.join(format!("app{}", std::env::consts::EXE_SUFFIX));
    assert!(bin_off.is_file(), "missing {}", bin_off.display());

    let st_on = Command::new(slime_bin())
        .args([
            "build",
            src.to_str().expect("utf8 src"),
            "--target",
            "native",
            "--release",
            "--record",
            "--out",
            out_on.to_str().expect("utf8 out_on"),
        ])
        .output()
        .expect("run build on");
    assert!(
        st_on.status.success(),
        "build --release --record failed:\n{}{}",
        String::from_utf8_lossy(&st_on.stdout),
        String::from_utf8_lossy(&st_on.stderr)
    );
    let bin_on = out_on.join(format!("app{}", std::env::consts::EXE_SUFFIX));
    assert!(bin_on.is_file(), "missing {}", bin_on.display());

    // Pure programs link zero recorder/checkpoint bytes even with --record.
    let bin_pure_off_len = fs::metadata(&bin_off).expect("meta off").len();
    let bin_pure_on_len = fs::metadata(&bin_on).expect("meta on").len();
    assert_eq!(
        bin_pure_off_len, bin_pure_on_len,
        "pure app --record unexpectedly changed binary size ({bin_pure_off_len} vs {bin_pure_on_len})"
    );
    #[cfg(not(target_os = "windows"))]
    {
        for (label, bin) in [("default --release", &bin_off), ("pure --release --record", &bin_on)] {
            let nm = Command::new("nm").arg(bin).output().expect("nm pure");
            assert!(nm.status.success());
            let syms = String::from_utf8_lossy(&nm.stdout);
            for forbidden in ["slime_record_", "slime_slimerun_", "slime_ckpt_"] {
                assert!(
                    !syms.contains(forbidden),
                    "{label} unexpectedly linked `{forbidden}`:\n{syms}"
                );
            }
        }
    }
    #[cfg(target_os = "windows")]
    {
        let has = |bytes: &[u8], needle: &[u8]| bytes.windows(needle.len()).any(|w| w == needle);
        for (label, bin) in [("default --release", &bin_off), ("pure --release --record", &bin_on)] {
            let bytes = fs::read(bin).expect("read pure binary");
            assert!(
                !has(&bytes, b"slime: recording disabled"),
                "{label} unexpectedly linked recorder runtime"
            );
        }
    }

    // T02 raised bar: effectful programs enable flight recording by default on native builds,
    // while `--no-record` / `--record=off` opt out cleanly with zero recorder symbols.
    let eff_src = dir.path().join("app_eff.slime");
    fs::write(
        &eff_src,
        "pub fn main() -> i32 uses { Clock } { if Clock.now_ns() == 0u64 { 1 } else { 0 } }\n",
    )
    .expect("write eff_src");
    let eff_off = dir.path().join("eff_off");
    let eff_off_eq = dir.path().join("eff_off_eq");
    let eff_on = dir.path().join("eff_on");
    for (flag, out) in [
        (Some("--no-record"), &eff_off),
        (Some("--record=off"), &eff_off_eq),
        (None, &eff_on),
    ] {
        let mut cmd = Command::new(slime_bin());
        cmd.args([
            "build",
            eff_src.to_str().expect("utf8 eff_src"),
            "--target",
            "native",
            "--release",
            "--out",
            out.to_str().expect("utf8 eff out"),
        ]);
        if let Some(f) = flag {
            cmd.arg(f);
        }
        let st = cmd.output().expect("build eff");
        assert!(
            st.status.success(),
            "build eff (flag={flag:?}) failed:\n{}{}",
            String::from_utf8_lossy(&st.stdout),
            String::from_utf8_lossy(&st.stderr)
        );
    }
    let eff_bin_off = eff_off.join(format!("app_eff{}", std::env::consts::EXE_SUFFIX));
    let eff_bin_off_eq = eff_off_eq.join(format!("app_eff{}", std::env::consts::EXE_SUFFIX));
    let eff_bin_on = eff_on.join(format!("app_eff{}", std::env::consts::EXE_SUFFIX));
    #[cfg(not(target_os = "windows"))]
    {
        for (label, bin) in [("--no-record", &eff_bin_off), ("--record=off", &eff_bin_off_eq)] {
            let nm_off = Command::new("nm").arg(bin).output().expect("nm eff off");
            assert!(nm_off.status.success());
            let syms_off = String::from_utf8_lossy(&nm_off.stdout);
            for forbidden in ["slime_record_", "slime_slimerun_", "slime_ckpt_"] {
                assert!(
                    !syms_off.contains(forbidden),
                    "effectful --release {label} unexpectedly linked `{forbidden}`:\n{syms_off}"
                );
            }
        }
        let nm_on = Command::new("nm").arg(&eff_bin_on).output().expect("nm eff on");
        assert!(nm_on.status.success());
        let syms_on = String::from_utf8_lossy(&nm_on.stdout);
        for expected in ["slime_record_cap", "slime_ckpt_snapshot"] {
            assert!(
                syms_on.contains(expected),
                "effectful --release (default flight recording) missing `{expected}`:\n{syms_on}"
            );
        }
    }
    #[cfg(target_os = "windows")]
    {
        let has = |bytes: &[u8], needle: &[u8]| bytes.windows(needle.len()).any(|w| w == needle);
        for (label, bin) in [("--no-record", &eff_bin_off), ("--record=off", &eff_bin_off_eq)] {
            let off_bytes = fs::read(bin).expect("read eff off");
            assert!(
                !has(&off_bytes, b"slime: recording disabled"),
                "effectful --release {label} unexpectedly linked recorder runtime"
            );
        }
        let on_bytes = fs::read(&eff_bin_on).expect("read eff on");
        assert!(
            has(&on_bytes, b"slime: recording disabled"),
            "effectful --release (default flight recording) missing recorder runtime"
        );
    }

    // All binaries still execute cleanly with identical exit status.
    assert!(Command::new(&bin_off).status().expect("run off").success());
    assert!(Command::new(&bin_on).status().expect("run on").success());
    assert!(Command::new(&eff_bin_off).status().expect("run eff off").success());
    assert!(Command::new(&eff_bin_off_eq).status().expect("run eff off_eq").success());
    assert!(Command::new(&eff_bin_on).status().expect("run eff on").success());

    // Non-native target rejects --record clearly.
    let bad = Command::new(slime_bin())
        .args([
            "build",
            src.to_str().expect("utf8 src"),
            "--target",
            "web",
            "--release",
            "--record",
        ])
        .output()
        .expect("run bad target");
    assert!(!bad.status.success());
    assert!(String::from_utf8_lossy(&bad.stderr).contains("--record requires --target native"));
}

#[test]
fn cmd_run_save_run_persists_cap_trace_and_stdout_to_slimerun() {
    let dir = TempDir::new("save_run_trace");
    let src = dir.path().join("cap_app.slime");
    let sr = dir.path().join("run.slimerun");
    fs::write(
        &src,
        "pub fn main() -> i32 {\n    println(\"hello-trace\")\n    7\n}\n",
    )
    .expect("write src");

    let run = Command::new(slime_bin())
        .args([
            "run",
            src.to_str().expect("utf8 src"),
            "--save-run",
            sr.to_str().expect("utf8 sr"),
        ])
        .output()
        .expect("slime run --save-run");
    assert!(
        run.status.success(),
        "slime run failed:\n{}{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert!(sr.is_file(), "missing saved .slimerun");

    let events = Command::new(slime_bin())
        .args(["query", sr.to_str().expect("utf8 sr"), "events", "--json"])
        .output()
        .expect("slime query events");
    assert!(
        events.status.success(),
        "slime query failed:\n{}",
        String::from_utf8_lossy(&events.stderr)
    );
    let body = String::from_utf8_lossy(&events.stdout);
    assert!(
        body.contains("Console"),
        "expected Console cap event: {body}"
    );
    assert!(
        body.contains("hello-trace"),
        "expected captured stdout: {body}"
    );
    assert!(
        !body.contains("TRAP("),
        "successful --save-run must not emit a fake TRAP: {body}"
    );
}

fn run_case(dir: &TempDir, args: &[&str], expected_code: i32) -> String {
    let output = Command::new(slime_bin())
        .current_dir(dir.path())
        .args(args)
        .output()
        .expect("execute slime");
    assert_eq!(
        output.status.code(),
        Some(expected_code),
        "{args:?}: {}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).expect("utf8 output")
}

#[test]
fn prove_and_keep_require_an_independent_check() {
    let dir = TempDir::new("scalar");
    let program = |body: &str| format!("pub fn debit(a: u32, b: u32) -> u32 {{ {body} }}\n");
    let original = program("a - b");
    let correct = program("if a < b { a } else { a - b }");
    let wrong = program("999u32");
    for (file, text) in [
        ("original.slime", &original),
        ("wrong.slime", &wrong),
        ("fixed.slime", &correct),
    ] {
        fs::write(dir.path().join(file), text).expect("save fixture");
    }
    run_case(
        &dir,
        &[
            "run",
            "original.slime",
            "--fn",
            "debit",
            "--arg",
            "u32:2",
            "--arg",
            "u32:5",
            "--save-run",
            "debit.slimerun",
        ],
        1,
    );
    let prove = |changes: &[&str], expected_code, verdict: &str| {
        let mut args = vec!["prove", "debit.slimerun", "--json"];
        args.extend_from_slice(changes);
        let text = run_case(&dir, &args, expected_code);
        assert!(
            text.contains(&format!(r#""verdict":"{verdict}""#)),
            "{text}"
        );
        text
    };
    let guessed = prove(&["--source", "wrong.slime"], 3, "no_longer_traps");
    assert!(guessed.contains("999"));
    fs::write(
        dir.path().join("secret.slime"),
        program("let _hidden = Secret.new(a)\n a"),
    )
    .expect("write candidate using secret values");
    let hidden = prove(
        &["--source", "secret.slime", "--expect", "u32:2"],
        4,
        "inconclusive",
    );
    assert!(hidden.contains("Secret<T>"), "{hidden}");
    prove(
        &["--source", "wrong.slime", "--expect", "u32:2"],
        1,
        "still_broken",
    );
    prove(
        &["--source", "fixed.slime", "--expect", "i32:2"],
        4,
        "inconclusive",
    );
    let sim = prove(
        &[
            "--source",
            "fixed.slime",
            "--expect",
            "u32:2",
            "--sims",
            "10",
        ],
        4,
        "inconclusive",
    );
    assert!(sim.contains(r#""sim_runs_passed":0"#));
    prove(
        &["--source", "fixed.slime", "--expect", "u32:2"],
        0,
        "fixed_for_case",
    );
    let keep = |source: &str, code| {
        run_case(
            &dir,
            &[
                "keep",
                "debit.slimerun",
                "--name",
                "reject oversell",
                "--source",
                source,
                "--expect",
                "u32:2",
                "--out",
                "guard.slime",
            ],
            code,
        )
    };
    keep("wrong.slime", 1);
    assert!(!dir.path().join("guard.slime").exists());
    keep("fixed.slime", 0);
    let snippet = fs::read_to_string(dir.path().join("guard.slime")).expect("regression");
    assert!(snippet.contains("assert debit("));
    for (implementation, expected_code) in [(&original, 1), (&wrong, 1), (&correct, 0)] {
        fs::write(
            dir.path().join("joined.slime"),
            format!("{implementation}{snippet}"),
        )
        .expect("append test");
        let report = run_case(
            &dir,
            &["test", "joined.slime", "--no-record"],
            expected_code,
        );
        assert!(report.contains("reject oversell"));
    }
    fs::write(dir.path().join("old.slime"), original).expect("retain baseline");
    fs::write(dir.path().join("original.slime"), correct).expect("edit in place");
    prove(&["--expect", "u32:2"], 4, "inconclusive");
    prove(
        &["--original", "old.slime", "--expect", "u32:2"],
        0,
        "fixed_for_case",
    );
}

#[test]
fn frozen_assertion_must_be_unchanged_and_reached() {
    let dir = TempDir::new("assertion");
    let test = r#"test "check" { if active() { assert number() == 7 } }"#;
    let write = |file: &str, active: bool, value, check| {
        fs::write(
            dir.path().join(file),
            format!(
                "fn active() -> bool {{ {active} }}\nfn number() -> i32 {{ {value} }}\n{check}\n"
            ),
        )
        .expect("write fixture");
    };
    write("bad.slime", true, 0, test);
    write("good.slime", true, 7, test);
    write("bypass.slime", false, 0, test);
    write(
        "tautology.slime",
        true,
        0,
        r#"test "check" { assert true }"#,
    );
    run_case(
        &dir,
        &["test", "bad.slime", "--save-run", "case.slimerun"],
        1,
    );
    for (source, code) in [
        ("bad.slime", 1),
        ("good.slime", 0),
        ("bypass.slime", 4),
        ("tautology.slime", 2),
    ] {
        run_case(&dir, &["prove", "case.slimerun", "--source", source], code);
    }
}

#[test]
fn vm_trace_resolves_the_actual_slice_index_and_source_writer() {
    let dir = TempDir::new("slice");
    fs::write(
        dir.path().join("slice.slime"),
        r#"fn update(mut xs: [u32]) {
    for i in 0usize..2usize {
        xs[i] += 1u32
    }
}
pub fn main() -> u32 {
    let mut values = [2u32, 5u32, 8u32]
    update(mut values[1usize..3usize])
    values[1usize] -= 10u32
    values[1usize]
}
"#,
    )
    .expect("write Slime fixture");
    run_case(
        &dir,
        &["run", "slice.slime", "--save-run", "case.slimerun"],
        1,
    );
    let query = |kind| {
        run_case(
            &dir,
            &[
                "query",
                "case.slimerun",
                kind,
                "--target",
                "values[1]",
                "--json",
            ],
            0,
        )
    };
    let write = query("last-write");
    for fragment in [
        r#""func":"update""#,
        r#""line":3"#,
        r#""target":"values[1]""#,
        r#""before":"u32:5""#,
        r#""after":"u32:6""#,
    ] {
        assert!(write.contains(fragment), "{write}");
    }
    // The trapping subtraction may not commit its result.
    let value = query("value");
    assert!(value.contains(r#""value":"u32:6""#), "{value}");
    assert!(value.contains(r#""hex":"06000000""#), "{value}");
}

#[test]
fn separate_failed_tests_keep_distinct_writes() {
    let dir = TempDir::new("failures");
    fs::write(
        dir.path().join("tests.slime"),
        r#"@copy
struct Stock { left: u32 }
fn reserve(mut basket: Stock, qty: u32) {
    basket.left -= qty
}
test "initial" {
    let mut state = Stock { left: 5u32 }
    reserve(mut state, 3u32)
    reserve(mut state, 9u32)
}
test "later" {
    let mut z = 4u32
    z = z + 2u32
    assert z < 5u32
}
"#,
    )
    .expect("write Slime fixture");
    let report = run_case(
        &dir,
        &[
            "test",
            "tests.slime",
            "--save-run",
            "case.slimerun",
            "--json",
        ],
        1,
    );
    let query = |path, target| {
        run_case(
            &dir,
            &["query", path, "last-write", "--target", target, "--json"],
            0,
        )
    };
    assert!(
        report.contains(r#""recording":"case.slimerun""#),
        "{report}"
    );
    assert!(
        report.contains(r#""recording":"case.2.slimerun""#),
        "{report}"
    );
    let first = query("case.slimerun", "state.left");
    assert!(first.contains(r#""func":"reserve""#), "{first}");
    assert!(first.contains(r#""after":"u32:2""#), "{first}");
    let second = query("case.2.slimerun", "z");
    assert!(second.contains(r#""after":"u32:6""#), "{second}");
    assert!(query("case.2.slimerun", "state.left").contains(r#""hit":null"#));
}

#[test]
fn vm_trace_redacts_secret_arguments_writes_and_output() {
    let dir = TempDir::new("private");
    fs::write(
        dir.path().join("private.slime"),
        r#"pub fn fail(n: i32) -> i32 uses { Console } {
    let value = Secret.new(n)
    let revealed = value.expose_secret()
    println(revealed)
    assert false
    revealed
}
"#,
    )
    .expect("write Slime fixture");
    run_case(
        &dir,
        &[
            "run",
            "private.slime",
            "--fn",
            "fail",
            "--arg",
            "i32:987654321",
            "--save-run",
            "case.slimerun",
        ],
        1,
    );
    let archive = fs::read(dir.path().join("case.slimerun")).expect("read recording");
    assert!(!String::from_utf8_lossy(&archive).contains("987654321"));
    let opened = run_case(&dir, &["open", "case.slimerun", "--json"], 0);
    assert!(opened.contains(r#""coverage":"redacted""#), "{opened}");
    let proof = run_case(&dir, &["prove", "case.slimerun", "--json"], 4);
    assert!(proof.contains(r#""verdict":"inconclusive""#), "{proof}");
}

#[test]
fn truncated_vm_trace_cannot_claim_a_final_writer_or_a_fix() {
    let dir = TempDir::new("truncated");
    fs::write(
        dir.path().join("long.slime"),
        r#"pub fn main() -> u32 {
    let mut total = 0u32
    for i in 0usize..3000usize { total += 1u32 }
    assert false
    total
}
"#,
    )
    .expect("write Slime fixture");
    run_case(
        &dir,
        &["run", "long.slime", "--save-run", "case.slimerun"],
        1,
    );
    for kind in ["last-write", "value"] {
        run_case(
            &dir,
            &[
                "query",
                "case.slimerun",
                kind,
                "--target",
                "total",
                "--json",
            ],
            1,
        );
    }
    let early = run_case(
        &dir,
        &[
            "query",
            "case.slimerun",
            "value",
            "--target",
            "total",
            "--at",
            "1",
            "--json",
        ],
        0,
    );
    assert!(early.contains(r#""value":"u32:0""#), "{early}");
    let proof = run_case(&dir, &["prove", "case.slimerun", "--json"], 4);
    assert!(proof.contains(r#""verdict":"inconclusive""#), "{proof}");
}

#[test]
fn secret_markers_survive_erasure_and_uninstantiated_generics() {
    let dir = TempDir::new("erased");
    for source in [
        "pub fn fail(n: Secret<i32>) -> i32 { assert false\n0 }",
        "pub fn fail(n: i32) -> i32 { let _ignored = Secret.new(n)\n assert false\n0 }",
        "fn ignored<T>(x: T) { let _secret = Secret.new(x) }\npub fn fail(n: i32) -> i32 { assert false\nn }",
    ] {
        fs::write(dir.path().join("erased.slime"), source).expect("write secret fixture");
        run_case(&dir, &["run", "erased.slime", "--fn", "fail", "--arg", "i32:987654321", "--save-run", "case.slimerun"], 1);
        let opened = run_case(&dir, &["open", "case.slimerun", "--json"], 0);
        assert!(opened.contains(r#""coverage":"redacted""#), "{source}: {opened}");
    }
}

#[test]
fn package_recording_yields_a_checked_test_without_editing_the_package() {
    let dir = TempDir::new("package_keep");
    for (name, body) in [("old", "a - b"), ("fixed", "if a < b { a } else { a - b }")] {
        let root = dir.path().join(name);
        fs::create_dir_all(root.join("src")).expect("create package directory");
        fs::write(root.join("slime.toml"),
            "[package]\nname = \"cart\"\nversion = \"0.1.0\"\nedition = \"2026\"\n[lib]\npath = \"src/lib.slime\"\n").expect("write manifest");
        fs::write(
            root.join("src/lib.slime"),
            format!("pub fn debit(a: u32, b: u32) -> u32 {{ {body} }}\n"),
        )
        .expect("write entry");
    }
    run_case(
        &dir,
        &[
            "run",
            "old",
            "--fn",
            "debit",
            "--arg",
            "u32:2",
            "--arg",
            "u32:5",
            "--save-run",
            "cart.slimerun",
        ],
        1,
    );
    run_case(
        &dir,
        &[
            "keep",
            "cart.slimerun",
            "--source",
            "fixed",
            "--expect",
            "u32:2",
            "--name",
            "stock",
            "--out",
            "guard.slime",
        ],
        0,
    );
    let snippet =
        fs::read_to_string(dir.path().join("guard.slime")).expect("read generated regression");
    for (name, status) in [("old", 1), ("fixed", 0)] {
        let file = dir.path().join(name).join("src/lib.slime");
        let original = fs::read_to_string(&file).expect("read original");
        assert!(!original.contains("test "));
        fs::write(file, format!("{original}\n{snippet}")).expect("append verified regression");
        run_case(
            &dir,
            &[
                "test",
                name,
                "--offline",
                "--no-record",
                "--filter",
                "stock",
            ],
            status,
        );
    }
}

#[test]
fn clock_proof_requires_matching_typed_trace_and_binary_events() {
    use slime_replay::slimerun::{decode_slimerun_bin, encode_slimerun_bin, ReplayFidelity};

    let dir = TempDir::new("clock_history");
    let src = include_str!("../../../bench/v06/replay/clock/timers.slime");
    fs::write(dir.path().join("timers.slime"), src).expect("write original");
    let fixed = src.replace("/ divisor", "/ max(divisor, 1u32)");
    fs::write(dir.path().join("fix.slime"), fixed).expect("write candidate");
    run_case(
        &dir,
        &["run", "timers.slime", "--fn", "rate", "--arg", "u32:0",
          "--record-clock", "--save-run", "clock.slimerun"],
        1,
    );
    let path = dir.path().join("clock.slimerun");
    let original = decode_slimerun_bin(&fs::read(&path).expect("read archive")).expect("decode archive");
    assert_eq!(original.header.fidelity, ReplayFidelity::Exact);
    assert_eq!(original.events.len(), 5);
    assert_eq!(original.events[1].arg_hash, original.events[0].value);
    let prove = ["prove", "clock.slimerun", "--source", "fix.slime", "--expect", "u32:10", "--json"];
    assert!(run_case(&dir, &prove, 0).contains("fixed_for_case"));
    for damage in ["missing", "task", "order", "argument", "outcome", "method"] {
        let mut archive = original.clone();
        match damage {
            "missing" => archive.events.truncate(4),
            "task" => archive.events[1].task_id += 1,
            "order" => archive.events.swap(1, 2),
            "argument" => archive.events[1].arg_hash ^= 1,
            "outcome" => archive.events[3].value ^= 1,
            "method" => archive.events[1].target_id = 3,
            _ => unreachable!(),
        }
        fs::write(&path, encode_slimerun_bin(&archive).expect("encode modified archive")).expect("write modified archive");
        let report = run_case(&dir, &prove, 4);
        assert!(report.contains("inconclusive"), "{damage}: {report}");
    }
}
