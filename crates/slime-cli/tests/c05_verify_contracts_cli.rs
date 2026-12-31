//! End-to-end tests for `slime verify-contracts` CLI integration (C05).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn temp_dir(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "slime_c05_cli_{label}_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir");
    dir
}

#[test]
fn verify_contracts_check_proves_bounds_and_emits_runnable_counterexamples() {
    let bin = env!("CARGO_BIN_EXE_slime");
    let dir = temp_dir("check");

    // 1. Proved contract exits 0 with solver verdict.
    let good = dir.join("good.slime");
    fs::write(
        &good,
        "fn mid(lo: u64, hi: u64) -> u64\n    requires lo <= hi\n    ensures |out| out >= lo && out <= hi\n{\n    lo + (hi - lo) / 2u64\n}\n",
    )
    .expect("write good");
    let out_good = Command::new(bin)
        .args(["verify-contracts", "check", good.to_str().expect("utf8"), "--json"])
        .output()
        .expect("run good");
    assert_eq!(out_good.status.code(), Some(0), "stderr={}", String::from_utf8_lossy(&out_good.stderr));
    let good_json = String::from_utf8(out_good.stdout).expect("utf8");
    assert!(good_json.contains("\"verdict\":\"proved\""), "{good_json}");
    assert!(good_json.contains("\"step_reached\":\"solver\""), "{good_json}");

    // 2. `--no-solver` stops at bounded_exhaustive and exits 2 unless `--allow-bounded`.
    let out_bounded = Command::new(bin)
        .args(["verify-contracts", "check", good.to_str().expect("utf8"), "--no-solver", "--json"])
        .output()
        .expect("run bounded");
    assert_eq!(out_bounded.status.code(), Some(2));
    let b_json = String::from_utf8(out_bounded.stdout).expect("utf8");
    assert!(b_json.contains("\"verdict\":\"bounded_pass\""), "{b_json}");

    let out_allow = Command::new(bin)
        .args([
            "verify-contracts",
            "check",
            good.to_str().expect("utf8"),
            "--no-solver",
            "--allow-bounded",
            "--json",
        ])
        .output()
        .expect("run allow-bounded");
    assert_eq!(out_allow.status.code(), Some(0));

    // 3. Buggy slice contract with `old(s)[i]` emits a test that genuinely executes and fails in `slime test`.
    let bad_src = "\
fn bump_bug(mut s: [u64])
    requires s.len() >= 1usize && s[0usize] < 10u64
    ensures forall(i, 0usize, s.len(), s[i] == old(s)[i])
{
    s[0usize] = s[0usize] + 1u64
}
";
    let bad = dir.join("bad.slime");
    let emitted = dir.join("bad_test.slime");
    fs::write(&bad, bad_src).expect("write bad");
    let out_bad = Command::new(bin)
        .args([
            "verify-contracts",
            "check",
            bad.to_str().expect("utf8"),
            "--emit-test",
            emitted.to_str().expect("utf8"),
            "--json",
        ])
        .output()
        .expect("run bad");
    assert_eq!(out_bad.status.code(), Some(1), "stderr={}", String::from_utf8_lossy(&out_bad.stderr));
    let test_snippet = fs::read_to_string(&emitted).expect("read emitted");
    assert!(!test_snippet.contains("assert(false"), "{test_snippet}");
    assert!(test_snippet.contains("let __old_1 = ["), "{test_snippet}");

    let combined = dir.join("replay.slime");
    fs::write(&combined, format!("{bad_src}\n{test_snippet}")).expect("write replay");
    let replay = Command::new(bin)
        .args(["test", combined.to_str().expect("utf8"), "--backend", "vm", "--no-record", "--offline", "--json"])
        .output()
        .expect("run slime test");
    assert_eq!(replay.status.code(), Some(1), "stdout={} stderr={}", String::from_utf8_lossy(&replay.stdout), String::from_utf8_lossy(&replay.stderr));
    let replay_json = String::from_utf8(replay.stdout).expect("utf8");
    assert!(replay_json.contains("\"executed\":1"), "{replay_json}");
    assert!(replay_json.contains("\"failed\":1"), "{replay_json}");
    assert!(replay_json.contains("AssertFailed"), "{replay_json}");

    // 4. Usage error exits 2; missing file exits 1.
    let bad_sub = Command::new(bin).args(["verify-contracts", "bogus"]).output().expect("run bogus");
    assert_eq!(bad_sub.status.code(), Some(2));
    let missing = Command::new(bin)
        .args(["verify-contracts", "check", dir.join("missing.slime").to_str().expect("utf8")])
        .output()
        .expect("run missing");
    assert_eq!(missing.status.code(), Some(1));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn verify_contracts_targets_runs_all_20_and_preserves_slime_verify_control() {
    let bin = env!("CARGO_BIN_EXE_slime");
    let root = repo_root();

    // Control: existing L13 `slime verify` still works unchanged.
    let ok_fixture = root.join("crates/slime-cli/tests/golden/commands/verify/fixtures/ok.slime");
    let l13 = Command::new(bin)
        .args(["verify", ok_fixture.to_str().expect("utf8"), "--json"])
        .output()
        .expect("run slime verify");
    assert_eq!(l13.status.code(), Some(0));
    let l13_json = String::from_utf8(l13.stdout).expect("utf8");
    assert!(l13_json.contains("\"total_obligations\": 0"), "{l13_json}");

    // All 20 built-in C05 targets finish within 10s via `slime verify-contracts targets`.
    let targets = Command::new(bin)
        .args(["verify-contracts", "targets", "--repo", root.to_str().expect("utf8"), "--json"])
        .output()
        .expect("run targets");
    assert_eq!(
        targets.status.code(),
        Some(0),
        "stdout={}\nstderr={}",
        String::from_utf8_lossy(&targets.stdout),
        String::from_utf8_lossy(&targets.stderr)
    );
    let body = String::from_utf8(targets.stdout).expect("utf8");
    assert!(body.contains("\"id\":\"map.erase_index\""), "{body}");
    assert!(body.contains("\"id\":\"control_fail.ring_head_plus_count_overflow\""), "{body}");
    assert!(body.contains("\"replay_confirmed\":false"), "{body}");
}
