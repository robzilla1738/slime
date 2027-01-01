//! Check that the optional test clock does not grant unrelated capabilities.
use std::process::{Command, Output};

fn run(source: &str, backend: &str, flags: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_slime"))
        .args([
            "test",
            source,
            "--offline",
            "--no-record",
            "--backend",
            backend,
        ])
        .args(flags)
        .output()
        .expect("invoke slime test")
}

fn denied(run: Output) {
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert!(
        !run.status.success() && text.contains("MissingCapability"),
        "{text}"
    );
}

const CLOCK: &str = "tests/clock_grant/clock.slime";

#[test]
fn clock_remains_denied_by_default() {
    for engine in ["vm", "jit"] {
        denied(run(CLOCK, engine, &[]));
    }
}

#[test]
fn explicit_grant_is_per_test_and_clock_only() {
    for (engine, flags) in [
        ("vm", &["--allow-clock"][..]),
        ("jit", &["--allow-clock", "--jobs", "2"][..]),
    ] {
        let result = run(CLOCK, engine, flags);
        assert!(result.status.success(), "{result:?}");
        assert!(String::from_utf8_lossy(&result.stdout).contains("2 passed"));
        denied(run("tests/clock_grant/other.slime", engine, flags));
        denied(run(CLOCK, engine, &[]));
    }
}
