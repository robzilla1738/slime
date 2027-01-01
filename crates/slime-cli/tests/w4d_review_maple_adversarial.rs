#![allow(clippy::unwrap_used, clippy::expect_used)]
//! Blind adversarial review tests for Wave 4D PR #594 (`slime cluster`, helium-maple).
//! Written prior to reading `crates/slime-cli/tests/w4d_cluster_e2e.rs`.

use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

fn slime_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_slime"))
}

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("repo root")
}

#[test]
fn w4d_adv_cli_rejects_bad_secrets_ranks_workers_topology_and_never_echoes_secret() {
    let bin = slime_bin();
    let short_secret = "abcd1234";
    let bad_hex = "z".repeat(64);
    let odd_hex = "a".repeat(63);
    let valid_secret = "a1".repeat(32);

    // Bad secrets must fail closed and never echo the secret value.
    for sec in [short_secret, bad_hex.as_str(), odd_hex.as_str(), "", "env:SLIME_NONEXISTENT_CLUSTER_KEY_XYZ"] {
        let out = Command::new(&bin)
            .args(["cluster", "worker", "--listen", "127.0.0.1:0", "--rank", "0", "--world-size", "1", "--secret", sec])
            .output()
            .expect("spawn worker bad secret");
        assert!(!out.status.success(), "expected failure for secret={sec:?}");
        let combined = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        if sec.len() >= 8 && !sec.starts_with("env:") {
            assert!(!combined.contains(sec), "secret leaked in output: {combined}");
        }
    }

    // Invalid rank >= world-size and world-size 0 must fail closed.
    for args in [
        vec!["cluster", "worker", "--listen", "127.0.0.1:0", "--rank", "2", "--world-size", "2", "--secret", valid_secret.as_str()],
        vec!["cluster", "worker", "--listen", "127.0.0.1:0", "--rank", "0", "--world-size", "0", "--secret", valid_secret.as_str()],
        vec!["cluster", "verify", "--workers", "0", "--steps", "4"],
        vec!["cluster", "verify", "--workers", "2", "--steps", "4", "--kill-step", "99"],
        vec!["cluster", "run", "--workers", "127.0.0.1:1,,127.0.0.1:2", "--secret", valid_secret.as_str()],
    ] {
        let out = Command::new(&bin).args(&args).output().expect("spawn cli");
        assert!(!out.status.success(), "expected non-zero exit for args={args:?}, stdout={}, stderr={}",
            String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    }

    // Malformed topology JSON and missing fixture must fail closed.
    let fixture = repo_root().join("crates/slime-cli/tests/golden/commands/cluster/fixtures/plan.slime");
    for bad_topo in ["{}", "{\"nodes\":[]}", "{\"nodes\":[{\"id\":0}]}", "{\"extra\":1}"] {
        let out = Command::new(&bin)
            .args(["cluster", "plan", "--topology", bad_topo, fixture.to_str().unwrap()])
            .output()
            .expect("spawn plan bad topo");
        assert!(!out.status.success(), "expected failure for topo={bad_topo}");
    }
}

#[test]
fn w4d_adv_wrong_secret_fails_auth_fast_without_hanging() {
    let bin = slime_bin();
    let worker_key = "11".repeat(32);
    let coord_key = "22".repeat(32);

    let mut worker = Command::new(&bin)
        .args(["cluster", "worker", "--listen", "127.0.0.1:0", "--rank", "0", "--world-size", "1", "--secret", "env:SLIME_W4D_ADV_WK"])
        .env("SLIME_W4D_ADV_WK", &worker_key)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn worker");

    let stdout = worker.stdout.take().unwrap();
    let mut line = String::new();
    BufReader::new(stdout).read_line(&mut line).unwrap();
    let addr = line.trim().strip_prefix("READY ").expect("READY line").to_owned();

    let t0 = Instant::now();
    let run_out = Command::new(&bin)
        .args(["cluster", "run", "--workers", &addr, "--secret", "env:SLIME_W4D_ADV_CK", "--steps", "2"])
        .env("SLIME_W4D_ADV_CK", &coord_key)
        .output()
        .expect("spawn run wrong secret");
    assert!(!run_out.status.success(), "wrong secret must fail");
    assert!(t0.elapsed() < Duration::from_secs(10), "auth failure hung: {:?}", t0.elapsed());
    let run_combined = format!("{}{}", String::from_utf8_lossy(&run_out.stdout), String::from_utf8_lossy(&run_out.stderr));
    assert!(!run_combined.contains(&coord_key));
    assert!(!run_combined.contains(&worker_key));

    let status = worker.wait().expect("worker should exit on failed auth");
    assert!(!status.success(), "worker must exit non-zero on rejected auth handshake");
}
