//! Baseline failing proofs and passing controls for T06 CLI/MCP unification.

use std::fs;
use std::process::Command;

fn slime_bin() -> &'static str {
    env!("CARGO_BIN_EXE_slime")
}

#[test]
fn passing_control_check_and_query_stats_work() {
    let dir = std::env::temp_dir().join(format!("slime_t06_cli_ctrl_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir");
    let file = dir.join("ok.slime");
    fs::write(&file, "pub fn main() -> i32 { 0 }\n").expect("write");
    let f = file.to_str().expect("utf8");

    let check = Command::new(slime_bin())
        .args(["check", f, "--json"])
        .output()
        .expect("run check");
    assert!(check.status.success());
    assert_eq!(String::from_utf8_lossy(&check.stdout).trim(), "[]");

    let stats = Command::new(slime_bin())
        .args(["query", f, "stats", "--json"])
        .output()
        .expect("run query stats");
    assert!(stats.status.success());
    assert!(String::from_utf8_lossy(&stats.stdout).contains("\"updates\":1"));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn fix_rejects_stale_expect_sha256_without_writing() {
    let dir = std::env::temp_dir().join(format!("slime_t06_stale_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir");
    let file = dir.join("broken.slime");
    let orig = "enum M { A, B }\nfn f() -> M { M::A }\n";
    fs::write(&file, orig).expect("write");
    let f = file.to_str().expect("utf8");

    let out = Command::new(slime_bin())
        .args(["fix", f, "--expect-sha256", "0000000000000000000000000000000000000000000000000000000000000000", "--json"])
        .output()
        .expect("run slime fix --expect-sha256");
    let after = fs::read_to_string(&file).expect("read");
    let _ = fs::remove_dir_all(&dir);
    assert!(!out.status.success(), "expected stale sha256 failure");
    assert_eq!(after, orig, "stale fix must not write");
    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        combined.contains("stale"),
        "expected stale-text rejection (not unknown option), got:\n{combined}"
    );
}

#[test]
fn query_cli_supports_unified_t06_queries() {
    let dir = std::env::temp_dir().join(format!("slime_t06_queries_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir");
    let file = dir.join("q.slime");
    let src = "fn leaf() uses { Clock } { let _ = Clock.now() }\npub fn entry() uses { Clock } { leaf() }\ntest \"smoke\" { entry() }\n";
    fs::write(&file, src).expect("write");
    let f = file.to_str().expect("utf8");
    let off = src.find("leaf()").expect("call").to_string();

    for kind in [
        "diagnostics-grouped",
        "type-at-point",
        "expansion-origins",
        "legal-next-calls",
        "owner-chain",
        "capability-paths",
        "affected-tests",
        "snapshot",
    ] {
        let out = Command::new(slime_bin())
            .args(["query", f, kind, "--offset", &off, "--json"])
            .output()
            .expect("run query");
        assert!(
            out.status.success(),
            "slime query {kind} failed: {}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }

    let _ = fs::remove_dir_all(&dir);
}
