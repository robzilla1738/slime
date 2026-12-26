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
    let bin_off = out_off.join("app");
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
    let bin_on = out_on.join("app");
    assert!(bin_on.is_file(), "missing {}", bin_on.display());

    // Default --release must contain zero recorder/checkpoint symbols.
    let nm_off = Command::new("nm").arg(&bin_off).output().expect("nm off");
    assert!(nm_off.status.success());
    let syms_off = String::from_utf8_lossy(&nm_off.stdout);
    for forbidden in ["slime_record_", "slime_slimerun_", "slime_ckpt_"] {
        assert!(
            !syms_off.contains(forbidden),
            "default --release unexpectedly linked `{forbidden}`:\n{syms_off}"
        );
    }

    // Opt-in --release --record must link C11 recorder and checkpoint symbols.
    let nm_on = Command::new("nm").arg(&bin_on).output().expect("nm on");
    assert!(nm_on.status.success());
    let syms_on = String::from_utf8_lossy(&nm_on.stdout);
    for expected in ["slime_record_cap", "slime_ckpt_snapshot"] {
        assert!(
            syms_on.contains(expected),
            "--release --record missing `{expected}`:\n{syms_on}"
        );
    }

    // Both binaries still execute cleanly with identical exit status.
    assert!(Command::new(&bin_off).status().expect("run off").success());
    assert!(Command::new(&bin_on).status().expect("run on").success());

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
    assert!(body.contains("Console"), "expected Console cap event: {body}");
    assert!(body.contains("hello-trace"), "expected captured stdout: {body}");
    assert!(
        !body.contains("TRAP("),
        "successful --save-run must not emit a fake TRAP: {body}"
    );
}
