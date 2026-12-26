//! Replay must exercise the original helper assertion, including its call path.
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

fn workspace(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "slime_{name}_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos()
    ));
    fs::create_dir(&dir).expect("create fixture directory");
    dir
}

fn run(dir: &Path, args: &[&str], exit: i32) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_slime"))
        .current_dir(dir)
        .args(args)
        .output()
        .expect("run Slime");
    assert_eq!(out.status.code(), Some(exit), "{args:?} {out:?}");
    String::from_utf8(out.stdout).expect("UTF-8")
}

fn write(dir: &Path, name: &str, source: &str) {
    fs::write(dir.join(name), source).expect("write fixture");
}

const HELPER: &str = r#"
fn enabled() -> bool { true }
fn compute() -> u32 {
    let values: Vec<u32> = Vec.with_capacity(4usize)
    values.len().to_u32()
}
fn check_count() { assert compute() == 7u32 }
fn validate() { if enabled() { check_count() } }
test "count" { validate() }
"#;

#[test]
fn helper_assertion_is_frozen_reached_and_cleanup_checked() {
    let dir = workspace("helper");
    write(&dir, "base.slime", HELPER);
    run(
        &dir,
        &["test", "base.slime", "--save-run", "case.slimerun"],
        1,
    );
    let good = HELPER.replace("values.len().to_u32()", "values.len().to_u32() + 7u32");
    let cases = [
        (good.clone(), 0, "fixed_for_case"),
        (HELPER.replace("true", "false"), 4, "did not execute"),
        (
            HELPER.replace("assert compute() == 7u32", "assert true"),
            2,
            "frame check_count changed",
        ),
        (
            HELPER.replace("if enabled() { check_count() }", "assert true"),
            2,
            "frame validate changed",
        ),
        (
            good.replace("let values: Vec<u32> = Vec.with_capacity(4usize)", "")
                .replace("values.len().to_u32() + 7u32", "7u32"),
            4,
            "cleanup at assertion changed",
        ),
        (
            HELPER.replace("values.len().to_u32()", "999u32"),
            1,
            "still_broken",
        ),
    ];
    for (source, exit, detail) in cases {
        write(&dir, "new.slime", &source);
        let out = run(
            &dir,
            &["prove", "case.slimerun", "--source", "new.slime", "--json"],
            exit,
        );
        assert!(out.contains(detail), "{out}");
    }
}

#[test]
fn a_different_call_to_the_same_helper_is_not_proof() {
    let dir = workspace("site");
    let old = r#"
fn first() -> bool { true }
fn check(x:u32){ assert x == 2u32 }
test "dispatch" { if first() { check(1u32) } else { check(2u32) } }
"#;
    write(&dir, "base.slime", old);
    write(&dir, "new.slime", &old.replace("true", "false"));
    run(
        &dir,
        &["test", "base.slime", "--save-run", "case.slimerun"],
        1,
    );
    let out = run(
        &dir,
        &["prove", "case.slimerun", "--source", "new.slime", "--json"],
        4,
    );
    assert!(out.contains("did not execute"), "{out}");
}

#[test]
fn scalar_cleanup_before_helper_trap_survives_prove_and_keep() {
    let dir = workspace("owned");
    let old = r#"
fn count() -> u32 {
    let values: Vec<u32> = Vec.with_capacity(4usize)
    values.len().to_u32()
}
fn debit(n:u32) -> u32 { n - 1u32 }
pub fn main() -> u32 { debit(count()) }
"#;
    write(&dir, "base.slime", old);
    let fixed = old.replace("n - 1u32", "if n == 0u32 { 0u32 } else { n - 1u32 }");
    write(&dir, "fixed.slime", &fixed);
    write(&dir, "skip.slime", &fixed.replace("debit(count())", "0u32"));
    run(
        &dir,
        &["run", "base.slime", "--save-run", "case.slimerun"],
        1,
    );
    let out = run(
        &dir,
        &[
            "prove",
            "case.slimerun",
            "--source",
            "skip.slime",
            "--expect",
            "u32:0",
            "--json",
        ],
        4,
    );
    assert!(out.contains("completed cleanup changed"), "{out}");
    run(
        &dir,
        &[
            "prove",
            "case.slimerun",
            "--source",
            "fixed.slime",
            "--expect",
            "u32:0",
        ],
        0,
    );
    let guard = run(
        &dir,
        &[
            "keep",
            "case.slimerun",
            "--source",
            "fixed.slime",
            "--expect",
            "u32:0",
            "--name",
            "empty debit",
        ],
        0,
    );
    for (src, code) in [(old, 1), (fixed.as_str(), 0)] {
        write(&dir, "check.slime", &format!("{src}\n{guard}"));
        run(&dir, &["test", "check.slime", "--no-record"], code);
    }
}

#[test]
fn earlier_loop_visit_cannot_stand_in_for_the_failing_one() {
    let dir = workspace("visit");
    let old = r#"
fn limit() -> u32 { 2u32 }
fn check(x:u32){ assert x == 0u32 }
test "loop" { for i in 0u32..limit() { check(i) } }
"#;
    write(&dir, "base.slime", old);
    write(&dir, "short.slime", &old.replace("2u32", "1u32"));
    run(
        &dir,
        &["test", "base.slime", "--save-run", "case.slimerun"],
        1,
    );
    let out = run(
        &dir,
        &[
            "prove",
            "case.slimerun",
            "--source",
            "short.slime",
            "--json",
        ],
        4,
    );
    assert!(out.contains("loop"), "{out}");
}

const MOVE_LABEL: &str = include_str!("../../../bench/v06/replay/programs/move_label.slime");
const REMOVE_LABEL: &str = "let _ = labels.remove(destination)";
const TAKE_LABEL: &str = "let value = labels.remove(1u32).unwrap()";

fn record_move_label(original: &str) -> (PathBuf, String) {
    let dir = workspace("move_label");
    write(&dir, "original.slime", original);
    let args = [
        "run", "original.slime", "--fn", "move_label",
        "--arg", "u32:1", "--save-run", "case.slimerun",
    ];
    run(&dir, &args, 1);
    let fixed = original.replace(
        &format!("{REMOVE_LABEL}\n    {TAKE_LABEL}"),
        &format!("{TAKE_LABEL}\n    {REMOVE_LABEL}"),
    );
    (dir, fixed)
}

fn prove_move_label(dir: &Path, edit: &str, exit: i32) -> String {
    write(dir, "edit.slime", edit);
    let args = ["prove", "case.slimerun", "--source", "edit.slime", "--expect", "u32:5", "--json"];
    run(dir, &args, exit)
}

#[test]
fn move_label_repair_keeps_the_completed_release_order() {
    let (dir, fixed) = record_move_label(MOVE_LABEL);
    for (fallback, result) in [("String.new()", 0), (r#"String.from("untitled")"#, 8)] {
        let wrong = MOVE_LABEL.replace(
            TAKE_LABEL,
            &format!(
                "let value = match labels.remove(1u32) {{ Some(v) => v, None => {fallback} }}"
            ),
        );
        let report = prove_move_label(&dir, &wrong, 1);
        assert!(
            report.contains(&format!("expected U32(5), returned U32({result})")),
            "{report}"
        );
    }
    let report = prove_move_label(&dir, &fixed, 0);
    assert!(report.contains("fixed_for_case"), "{report}");
    let guard = run(
        &dir,
        &[
            "keep",
            "case.slimerun",
            "--source",
            "edit.slime",
            "--expect",
            "u32:5",
            "--name",
            "move_label",
        ],
        0,
    );
    assert!(
        guard.contains(r#"releases "v1:5:t5,t4,t2,t1,t3""#),
        "{guard}"
    );

    // Keep the same input and answer, but reverse two releases in the guard.
    let reordered = guard.replace("t5,t4", "t4,t5");
    let offline = workspace("move_label_offline");
    for (test, status) in [(&guard, 0), (&reordered, 1)] {
        write(&offline, "saved.slime", &format!("{fixed}\n{test}"));
        for backend in ["vm", "jit"] {
            let result = run(
                &offline,
                &[
                    "test",
                    "saved.slime",
                    "--backend",
                    backend,
                    "--no-record",
                    "--offline",
                    "--json",
                ],
                status,
            );
            if status == 1 {
                assert!(result.contains("collection release 1 changed"), "{result}");
            }
        }
    }
}

#[test]
fn move_label_repair_must_preserve_releases_before_the_failed_unwrap() {
    let count = include_str!("../../../bench/v06/replay/automatic.slime")
        .split_once("fn debit")
        .expect("count helper")
        .0;
    let body = MOVE_LABEL.replace(
        "let mut labels:",
        "let prior = count()\n    let mut labels:",
    );
    let (dir, fixed) = record_move_label(&format!("{count}\n{body}"));
    let reordered = fixed.replace("rows.len()", "rows.swap(0usize, 1usize)\n    rows.len()");
    for (edit, exit, detail) in [
        (fixed, 0, "fixed_for_case"),
        (
            reordered,
            4,
            "collection release 1 changed from table #2 to table #3",
        ),
    ] {
        let report = prove_move_label(&dir, &edit, exit);
        assert!(report.contains(detail), "{report}");
    }
}

#[test]
fn automatic_cleanup_distinguishes_identical_totals_and_results() {
    let dir = workspace("release-order");
    let original = include_str!("../../../bench/v06/replay/automatic.slime");
    let fixed = original.replace("n - 3u32", "n - 2u32");
    let reordered = fixed.replace("rows.len()", "rows.swap(0usize, 1usize)\n    rows.len()");
    write(&dir, "original.slime", original);
    write(&dir, "fixed.slime", &fixed);
    write(&dir, "reordered.slime", &reordered);
    run(
        &dir,
        &["run", "original.slime", "--save-run", "case.slimerun"],
        1,
    );
    run(
        &dir,
        &[
            "prove",
            "case.slimerun",
            "--source",
            "fixed.slime",
            "--expect",
            "u32:0",
        ],
        0,
    );
    let detail = "collection release 1 changed from table #2 to table #3";
    let guard = run(
        &dir,
        &[
            "keep",
            "case.slimerun",
            "--source",
            "fixed.slime",
            "--expect",
            "u32:0",
            "--name",
            "order",
        ],
        0,
    );
    assert_eq!(
        guard,
        include_str!("../../../bench/v06/replay/automatic-guard.slime")
    );
    let offline = workspace("standalone-release");
    for (edit, code) in [(original, 1), (fixed.as_str(), 0), (reordered.as_str(), 1)] {
        write(&offline, "saved.slime", &format!("{edit}\n{guard}"));
        for backend in ["vm", "jit"] {
            let result = run(
                &offline,
                &[
                    "test",
                    "saved.slime",
                    "--backend",
                    backend,
                    "--no-record",
                    "--offline",
                    "--json",
                ],
                code,
            );
            if edit == reordered {
                assert!(result.contains(detail), "{result}");
            }
        }
    }
    let out = run(
        &dir,
        &[
            "prove",
            "case.slimerun",
            "--source",
            "reordered.slime",
            "--expect",
            "u32:0",
            "--json",
        ],
        4,
    );
    assert!(
        out.contains("inconclusive") && out.contains(detail),
        "{out}"
    );
    let keep = Command::new(env!("CARGO_BIN_EXE_slime"))
        .current_dir(&dir)
        .args([
            "keep",
            "case.slimerun",
            "--source",
            "reordered.slime",
            "--expect",
            "u32:0",
            "--name",
            "ordering",
            "--out",
            "guard.slime",
        ])
        .output()
        .expect("keep");
    assert!(!keep.status.success());
    assert!(String::from_utf8_lossy(&keep.stderr).contains(detail));
    assert!(!dir.join("guard.slime").exists());
}

#[test]
fn release_prefix_survives_a_trap_with_a_live_outer_owner() {
    let dir = workspace("release-prefix");
    let source = include_str!("../../../bench/v06/replay/automatic.slime").replace(
        "debit(count())",
        "let live: Vec<u32> = Vec.with_capacity(1usize)\n    debit(count() + live.len().to_u32())",
    );
    let fixed = source.replace("n - 3u32", "n - 2u32");
    let wrong = fixed.replace("rows.len()", "rows.swap(0usize, 1usize)\n    rows.len()");
    write(&dir, "old.slime", &source);
    run(
        &dir,
        &["run", "old.slime", "--save-run", "prefix.slimerun"],
        1,
    );
    for (edit, status, detail) in [
        (fixed, 0, "fixed_for_case"),
        (
            wrong,
            4,
            "collection release 1 changed from table #3 to table #4",
        ),
    ] {
        write(&dir, "edit.slime", &edit);
        let out = run(
            &dir,
            &[
                "prove",
                "prefix.slimerun",
                "--source",
                "edit.slime",
                "--expect",
                "u32:0",
                "--json",
            ],
            status,
        );
        assert!(out.contains(detail), "{out}");
    }
}

#[test]
fn assertion_proof_preserves_automatic_release_order() {
    let dir = workspace("release-assertion");
    let source = include_str!("../../../bench/v06/replay/automatic.slime")
        .split("fn debit")
        .next()
        .expect("count helper");
    let source = format!("{source}test \"count\" {{ assert count() == 3u32 }}");
    let fixed = source.replace("rows.len().to_u32()", "rows.len().to_u32() + 1u32");
    let wrong = fixed.replace("rows.len()", "rows.swap(0usize, 1usize)\n    rows.len()");
    write(&dir, "old.slime", &source);
    run(
        &dir,
        &["test", "old.slime", "--save-run", "assert.slimerun"],
        1,
    );
    for (edit, status, detail) in [
        (fixed, 0, "fixed_for_case"),
        (
            wrong,
            4,
            "collection release 1 changed from table #2 to table #3",
        ),
    ] {
        write(&dir, "edit.slime", &edit);
        let out = run(
            &dir,
            &[
                "prove",
                "assert.slimerun",
                "--source",
                "edit.slime",
                "--json",
            ],
            status,
        );
        assert!(out.contains(detail), "{out}");
    }
}

#[test]
fn alternative_task_order_changes_only_automatic_cleanup() {
    let dir = workspace("release-tasks");
    let old = include_str!("../../../bench/v06/replay/automatic-tasks.slime");
    let race = old.replace("/ divisor", "/ max(divisor, 1u64)");
    let fixed = race.replace("if ledger.load() == 0u64 { rows.swap(0usize, 1usize) }", "");
    write(&dir, "old.slime", old);
    run(
        &dir,
        &[
            "run",
            "old.slime",
            "--fn",
            "settle",
            "--arg",
            "u64:0",
            "--save-run",
            "order.slimerun",
        ],
        1,
    );
    for (edit, count, status, detail) in [
        (&fixed, "1", 0, "fixed_for_case"),
        (&race, "0", 0, "fixed_for_case"),
        (
            &race,
            "1",
            4,
            "task order 1: collection release 1 changed from table #2 to table #3",
        ),
    ] {
        write(&dir, "edit.slime", edit);
        let out = run(
            &dir,
            &[
                "prove",
                "order.slimerun",
                "--source",
                "edit.slime",
                "--expect",
                "u64:3",
                "--sims",
                count,
                "--json",
            ],
            status,
        );
        assert!(out.contains(detail), "{out}");
    }
}

#[test]
fn a_saved_release_failure_can_be_proved_without_rewriting_the_oracle() {
    let dir = workspace("recorded-release");
    let source = include_str!("../../../bench/v06/replay/automatic.slime");
    let guard = include_str!("../../../bench/v06/replay/automatic-guard.slime");
    let fixed = format!("{}\n{guard}", source.replace("n - 3u32", "n - 2u32"));
    let wrong = fixed.replace("rows.len()", "rows.swap(0usize, 1usize)\n    rows.len()");
    let edited = wrong.replace("t2,t3", "t3,t2");
    let bypass = fixed.replace("assert main() == arg0", "assert true");
    write(&dir, "wrong.slime", &wrong);
    run(
        &dir,
        &["test", "wrong.slime", "--save-run", "order.slimerun"],
        1,
    );
    for (code, edit, reason) in [
        (1, wrong, "still_broken"),
        (2, edited, "recorded release expectation changed"),
        (2, bypass, "recorded test body changed"),
        (0, fixed, "fixed_for_case"),
    ] {
        write(&dir, "edit.slime", &edit);
        let result = run(
            &dir,
            &[
                "prove",
                "order.slimerun",
                "--source",
                "edit.slime",
                "--json",
            ],
            code,
        );
        assert!(result.contains(reason), "{result}");
    }
}

#[test]
fn saved_clock_and_release_expectations_are_both_enforced_offline() {
    let dir = workspace("clock-release");
    let original = include_str!("../../../bench/v06/replay/automatic.slime").replace(
        "main() -> u32 {",
        "main() -> u32 uses { Clock } { let _now = Clock.now_ns()\n",
    );
    let fixed = original.replace("n - 3u32", "n - 2u32");
    write(&dir, "old.slime", &original);
    write(&dir, "fixed.slime", &fixed);
    run(
        &dir,
        &[
            "run",
            "old.slime",
            "--record-clock",
            "--save-run",
            "clock.slimerun",
        ],
        1,
    );
    let guard = run(
        &dir,
        &[
            "keep",
            "clock.slimerun",
            "--source",
            "fixed.slime",
            "--expect",
            "u32:0",
            "--name",
            "dual",
        ],
        0,
    );
    assert!(
        guard.contains("uses { Clock } replay \"clock-v1|"),
        "{guard}"
    );
    assert!(guard.contains(" releases \"v1:3:t2,t3,t1\""), "{guard}");
    let offline = workspace("standalone-clock-release");
    for (source, code, message) in [
        (fixed.clone(), 0, "\"passed\":true"),
        (
            fixed.replace("rows.len()", "rows.swap(0usize, 1usize)\n    rows.len()"),
            1,
            "collection release 1 changed",
        ),
        (fixed.replace("Clock.now_ns()", "0u64"), 1, "skipped"),
    ] {
        write(&offline, "case.slime", &format!("{source}\n{guard}"));
        for backend in ["vm", "jit"] {
            let out = run(
                &offline,
                &[
                    "test",
                    "case.slime",
                    "--backend",
                    backend,
                    "--no-record",
                    "--offline",
                    "--json",
                ],
                code,
            );
            assert!(out.contains(message), "{out}");
        }
    }
}

#[test]
fn trap_while_evaluating_an_assertion_requires_the_original_call_and_check() {
    let dir = workspace("argument-trap");
    let original = r#"
fn bypass() -> bool { false }
fn quantity() -> u32 { 5u32 }
fn debit(stock: u32, qty: u32) -> u32 { stock - qty }
fn check_stock() { assert bypass() || debit(2u32, quantity()) == 2u32 }
test "inventory" { check_stock() }
"#;
    let fixed = original.replace("stock - qty", "if qty > stock { stock } else { stock - qty }");
    write(&dir, "original.slime", original);
    run(&dir, &["test", "original.slime", "--save-run", "case.slimerun"], 1);
    for (source, code, reason) in [
        (original.to_owned(), 1, "2 - 5 overflowed u32"),
        (original.replace("stock - qty", "999u32"), 1, "still_broken"),
        (fixed.clone(), 0, "fixed_for_case"),
        (fixed.replace("false", "true"), 4, "did not execute"),
        (original.replace("5u32", "0u32"), 2, "call inputs changed"),
        (fixed.replace("== 2u32", "!= 999u32"), 2, "frame check_stock changed"),
    ] {
        write(&dir, "candidate.slime", &source);
        let proof = run(
            &dir,
            &["prove", "case.slimerun", "--source", "candidate.slime", "--json"],
            code,
        );
        assert!(proof.contains(reason), "{proof}");
    }
}

#[test]
fn unrelated_assertion_after_a_trapping_call_is_not_an_oracle() {
    let dir = workspace("unrelated-check");
    let original = r#"
fn debit(stock: u32, qty: u32) -> u32 { stock - qty }
test "inventory" { let _result = debit(2u32, 5u32)
    assert true }
"#;
    write(&dir, "original.slime", original);
    write(&dir, "wrong.slime", &original.replace("stock - qty", "999u32"));
    run(&dir, &["test", "original.slime", "--save-run", "case.slimerun"], 1);
    let result = run(
        &dir,
        &["prove", "case.slimerun", "--source", "wrong.slime", "--json"],
        3,
    );
    assert!(result.contains("no_longer_traps"), "{result}");
}

#[test]
fn a_failed_equality_cannot_be_fixed_by_changing_its_inputs_or_expected_value() {
    let dir = workspace("frozen-operands");
    let original = r#"
fn expected() -> u32 { 2u32 }
fn quantity() -> u32 { 1u32 }
fn debit(stock: u32, qty: u32) -> u32 { stock - qty }
test "stock" { assert debit(2u32, quantity()) == expected() }
"#;
    write(&dir, "original.slime", original);
    run(&dir, &["test", "original.slime", "--save-run", "case.slimerun"], 1);
    for (source, reason) in [
        (original.replace("{ 2u32 }", "{ 1u32 }"), "fails the original assertion"),
        (original.replace("{ 1u32 }", "{ 0u32 }"), "call inputs changed"),
    ] {
        write(&dir, "edit.slime", &source);
        let proof = run(
            &dir,
            &["prove", "case.slimerun", "--source", "edit.slime", "--json"],
            2,
        );
        assert!(proof.contains(reason), "{proof}");
    }
}

#[test]
fn every_interrupted_call_must_receive_the_recorded_arguments() {
    let dir = workspace("nested-inputs");
    let original = r#"
fn debit(stock: u32, qty: u32) -> u32 { stock - qty }
fn apply(qty: u32) -> u32 { debit(2u32, qty) }
fn charged() -> u32 { apply(5u32) }
test "inventory" { assert charged() == 2u32 }
"#;
    let fixed = original.replace("stock - qty", "if qty > stock { stock } else { stock - qty }");
    write(&dir, "original.slime", original);
    run(&dir, &["test", "original.slime", "--save-run", "case.slimerun"], 1);
    for (source, status, reason) in [
        (original.replace("5u32", "0u32"), 2, "call inputs changed for apply"),
        (original.replace("2u32, qty", "2u32, 0u32"), 2, "call inputs changed for debit"),
        (fixed.replace("apply(5u32)", "apply(3u32 + 2u32)"), 0, "fixed_for_case"),
        (fixed.replace("apply(5u32)", "2u32"), 4, "cannot identify"),
    ] {
        write(&dir, "edit.slime", &source);
        let proof = run(
            &dir,
            &["prove", "case.slimerun", "--source", "edit.slime", "--json"],
            status,
        );
        assert!(proof.contains(reason), "{proof}");
    }
}
