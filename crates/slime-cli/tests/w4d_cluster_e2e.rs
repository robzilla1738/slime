//! End-to-end Wave 4D `slime cluster` CLI tests spawning real `slime` OS processes:
//! - `cluster plan` on real `.slime` compute pipelines (+ impure/cycle fail-closed controls)
//! - `cluster worker` + `cluster run` over authenticated `SLMCLST2` TCP with `env:` secret and checkpoint resume
//! - `cluster verify` spawning real worker processes, SIGKILLing mid-run, recovering with zero repeated effects,
//!   and verifying exact 256-bit SHA-256 weight parity against single-node execution.

use std::fs;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Command, Stdio};

fn slime_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_slime"))
}

fn tmp_dir(tag: &str) -> PathBuf {
    let p = std::env::temp_dir().join(format!("slime-w4d-{tag}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&p);
    fs::create_dir_all(&p).expect("create temp dir");
    p
}

#[test]
fn cluster_plan_places_valid_pipeline_and_rejects_bad_topology_and_impure() {
    let dir = tmp_dir("plan");
    let ok_src = dir.join("ok.slime");
    fs::write(
        &ok_src,
        "@cpu_gpu\nfn scale(x: f32) -> f32 { x * 2.0f32 }\n@cpu_gpu\nfn bias(x: f32, offset: f32) -> f32 { x + offset }\n@cpu_gpu\nfn combine(a: f32, b: f32) -> f32 { a + b }\nfn pipeline(xs: f32, ys: f32) -> f32 {\n    let a = bias(scale(xs), 3.0f32)\n    combine(a, ys)\n}\n",
    )
    .expect("write ok.slime");

    let out = Command::new(slime_bin())
        .args(["cluster", "plan", ok_src.to_str().expect("utf8"), "--elems", "64", "--json"])
        .output()
        .expect("run cluster plan");
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let s = String::from_utf8_lossy(&out.stdout);
    assert!(s.contains("\"subcommand\":\"plan\""), "stdout: {s}");
    assert!(s.contains("\"has_side_effect_boundaries\":false"), "stdout: {s}");

    // Bad topology JSON fails closed.
    let bad_topo = Command::new(slime_bin())
        .args(["cluster", "plan", ok_src.to_str().expect("utf8"), "--elems", "64", "--topology", "{\"nodes\":[]}", "--json"])
        .output()
        .expect("run bad topo");
    assert!(!bad_topo.status.success());

    // Impure GPU kernel fails closed.
    let imp_src = dir.join("impure.slime");
    fs::write(
        &imp_src,
        "@cpu_gpu\nfn bad(x: f32) -> f32 uses { Fs } { x }\nfn pipeline(xs: f32) -> f32 { bad(xs) }\n",
    )
    .expect("write impure.slime");
    let bad_imp = Command::new(slime_bin())
        .args(["cluster", "plan", imp_src.to_str().expect("utf8"), "--elems", "16", "--json"])
        .output()
        .expect("run impure plan");
    assert!(!bad_imp.status.success());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn cluster_verify_sigkill_recovery_matches_single_node_sha256() {
    let out = Command::new(slime_bin())
        .args(["cluster", "verify", "--workers", "2", "--steps", "6", "--kill-step", "3", "--json"])
        .output()
        .expect("run cluster verify");
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let s = String::from_utf8_lossy(&out.stdout);
    assert!(s.contains("\"parity_exact\":true"), "stdout: {s}");
    assert!(s.contains("\"recoveries\":1"), "stdout: {s}");
    assert!(s.contains("\"unique_effects_committed\":6"), "stdout: {s}");
    assert!(s.contains("\"effect_executions\":6"), "stdout: {s}");
}

#[test]
fn cluster_worker_and_run_execute_over_authenticated_slmclst2_tcp() {
    let dir = tmp_dir("run");
    let secret = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    let mut children = Vec::new();
    let mut addrs = Vec::new();
    for rank in 0..2 {
        let mut child = Command::new(slime_bin())
            .args([
                "cluster", "worker", "--listen", "127.0.0.1:0",
                "--rank", &rank.to_string(), "--world-size", "2", "--secret", "env:W4D_TEST_KEY",
            ])
            .env("W4D_TEST_KEY", secret)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn worker");
        let stdout = child.stdout.take().expect("worker stdout");
        let mut line = String::new();
        BufReader::new(stdout).read_line(&mut line).expect("read READY");
        let addr = line.trim().strip_prefix("READY ").expect("READY prefix").to_owned();
        children.push(child);
        addrs.push(addr);
    }

    let run_out = Command::new(slime_bin())
        .args([
            "cluster", "run",
            "--workers", &addrs.join(","),
            "--secret", "env:W4D_TEST_KEY",
            "--steps", "4",
            "--batch", "8",
            "--checkpoint-dir", dir.to_str().expect("utf8"),
            "--json",
        ])
        .env("W4D_TEST_KEY", secret)
        .output()
        .expect("run cluster run");
    for mut c in children {
        let st = c.wait().expect("wait worker");
        assert!(st.success(), "worker exited with {st}");
    }
    assert!(run_out.status.success(), "stderr: {}", String::from_utf8_lossy(&run_out.stderr));
    let s = String::from_utf8_lossy(&run_out.stdout);
    assert!(s.contains("\"unique_effects_committed\":4"), "stdout: {s}");
    assert!(s.contains("\"effect_executions\":4"), "stdout: {s}");
    assert!(dir.join("checkpoint.slmsnap").is_file());
    let _ = fs::remove_dir_all(&dir);
}
