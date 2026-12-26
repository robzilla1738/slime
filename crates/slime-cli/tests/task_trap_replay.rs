//! A source tasks scope joins, releases captures and propagates a recordable panic.
use std::fs;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

#[test]
fn captured_child_division_trap_is_recordable_and_replayable() {
    let path = std::env::temp_dir().join(format!(
        "task_trap_{}_{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos()
    ));
    fs::create_dir(&path).expect("fixture");
    let original = r#"
pub fn rate(divisor: u32) -> u32 {
    tasks {
        spawn { let sample = 10u32 / divisor }
    }
    0u32
}
"#;
    let fixed = original.replace(
        "10u32 / divisor",
        "if divisor == 0u32 { 0u32 } else { 10u32 / divisor }",
    );
    fs::write(path.join("solo.slime"), original).expect("original");
    fs::write(path.join("fixed.slime"), &fixed).expect("fixed");
    let run = |args: &[&str], code| {
        let result = Command::new(env!("CARGO_BIN_EXE_slime"))
            .current_dir(&path)
            .args(args)
            .output()
            .expect("slime");
        assert_eq!(result.status.code(), Some(code), "{args:?}: {result:?}");
        (
            String::from_utf8(result.stdout).expect("stdout"),
            String::from_utf8(result.stderr).expect("stderr"),
        )
    };
    for backend in ["vm", "jit"] {
        let mut args = vec![
            "run",
            "solo.slime",
            "--fn",
            "rate",
            "--backend",
            backend,
            "--arg",
            "u32:0",
        ];
        if backend == "vm" {
            args.extend(["--save-run", "case.slimerun"]);
        } else {
            args.push("--no-record");
        }
        let (_, err) = run(&args, 1);
        assert!(err.contains("trap Panic (5)") && err.contains("DivideByZero (2)"), "{err}");
        run(
            &[
                "run",
                "solo.slime",
                "--fn",
                "rate",
                "--backend",
                backend,
                "--arg",
                "u32:2",
                "--no-record",
            ],
            0,
        );
    }
    let (archive, _) = run(&["open", "case.slimerun", "--json"], 0);
    assert!(
        archive.contains("TRAP(panic)") && archive.contains("DivideByZero (2)") && archive.contains("solo.slime:3:5"),
        "{archive}"
    );
    run(
        &[
            "prove",
            "case.slimerun",
            "--source",
            "solo.slime",
            "--expect",
            "u32:0",
        ],
        1,
    );
    run(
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
    // A patch that removes the task returns the expected number, but
    // silently skips the one allocation and release for the captured input.
    fs::write(
        path.join("skipped.slime"),
        "pub fn rate(divisor: u32) -> u32 { 0u32 }",
    )
    .expect("bypass");
    let (report, _) = run(
        &[
            "prove",
            "case.slimerun",
            "--source",
            "skipped.slime",
            "--expect",
            "u32:0",
            "--json",
        ],
        4,
    );
    assert!(
        report.contains("completed cleanup changed")
            && report.contains("allocations: 1, frees: 1, drops: 1"),
        "{report}"
    );
    let (test, _) = run(
        &[
            "keep",
            "case.slimerun",
            "--source",
            "fixed.slime",
            "--expect",
            "u32:0",
            "--name",
            "child division",
        ],
        0,
    );
    for (body, exit) in [(original, 1), (fixed.as_str(), 0)] {
        fs::write(path.join("check.slime"), format!("{body}\n{test}")).expect("guard");
        run(&["test", "check.slime", "--no-record"], exit);
    }
}
