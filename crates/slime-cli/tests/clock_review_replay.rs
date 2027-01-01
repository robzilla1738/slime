//! Replay and grant interactions from a clean consumer process.
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

fn run(dir: &Path, engine: &str, options: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_slime"))
        .current_dir(dir)
        .args([
            "test",
            "clock.slime",
            "--offline",
            "--no-record",
            "--backend",
            engine,
        ])
        .args(if engine == "jit" {
            &["--jobs", "2"][..]
        } else {
            &[]
        })
        .args(options)
        .output()
        .expect("run clock consumer")
}

fn log(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

#[test]
fn explicit_grant_keeps_replay_values_and_does_not_leak_across_reuse() {
    for engine in ["vm", "jit"] {
        let dir = std::env::temp_dir().join(format!(
            "slime-clock-review-{}-{engine}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("create isolated clock test directory");
        fs::write(
            dir.join("clock.slime"),
            r#"
test "fixture" uses { Clock } replay "clock-v1|0,delta_secs,,f32:0x3e800000" {
    assert Clock.delta_secs() == 0.25f32
}
test "actual" uses { Clock } {
    let first = Clock.now_ns()
    assert Clock.now_ns() >= first
}
"#,
        )
        .expect("write clock replay fixture");
        let live = run(&dir, engine, &["--allow-clock", "--reuse"]);
        let report = log(&live);
        assert!(
            live.status.success() && report.contains("2 passed"),
            "{engine} {report}"
        );
        let denied = run(&dir, engine, &["--reuse"]);
        let report = log(&denied);
        assert!(
            !denied.status.success()
                && report.contains("MissingCapability")
                && report.contains("1 failed"),
            "{engine} {report}"
        );
        let fixture = run(&dir, engine, &["--filter", "fixture"]);
        let report = log(&fixture);
        assert!(
            fixture.status.success() && report.contains("1 passed"),
            "{engine} {report}"
        );
    }
}
