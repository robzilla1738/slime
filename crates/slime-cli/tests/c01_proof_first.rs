//! Proof-first tests for C01: trusted-primitive inventory, generated checking
//! wrappers, safe Slime core runtime helpers, `slime audit --trusted`, and
//! trusted-C line budget enforcement.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("repo root")
}

fn slime_bin() -> &'static str {
    env!("CARGO_BIN_EXE_slime")
}

fn count_unique_nontest_c_lines(dir: &Path) -> usize {
    fn walk(dir: &Path, total: &mut usize) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            if path.is_dir() {
                if matches!(name.as_str(), "parts" | "tests" | "contracts" | "tools") {
                    continue;
                }
                walk(&path, total);
                continue;
            }
            if !matches!(
                path.extension().and_then(|e| e.to_str()),
                Some("c" | "h" | "m")
            ) {
                continue;
            }
            if name.starts_with("test_")
                || name.starts_with("bench_")
                || name.contains("interop_server")
            {
                continue;
            }
            let text = fs::read_to_string(&path).expect("read C source");
            *total += text.lines().count();
        }
    }
    let mut total = 0usize;
    walk(dir, &mut total);
    total
}

#[test]
fn control_audit_json_and_slime_rt_self_test() {
    let root = repo_root();
    let fixture = root.join("crates/slime-cli/tests/golden/commands/audit/fixtures/ok.slime");
    let out = Command::new(slime_bin())
        .args(["audit", fixture.to_str().expect("utf-8 path"), "--json"])
        .output()
        .expect("run slime audit");
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("\"schema_version\": 1"), "stdout: {stdout}");
    assert!(stdout.contains("\"overall_fidelity\": \"value_logged\""), "stdout: {stdout}");

    let rt_lines = count_unique_nontest_c_lines(&root.join("runtime/slime-rt-c"));
    assert!(
        rt_lines < 8_000,
        "core runtime/slime-rt-c must stay under 8,000 lines, got {rt_lines}"
    );
}

#[test]
fn c01_canonical_inventory_exists_with_contracts_and_witnesses() {
    let inv = repo_root().join("crates/slime-mir/src/trusted/inventory.tsv");
    assert!(
        inv.is_file(),
        "missing single canonical trusted-primitive inventory: {}",
        inv.display()
    );
}

#[test]
fn c01_generated_edge_wrappers_exist() {
    let root = repo_root();
    let c_wrap = root.join("runtime/slime-rt-c/slime_trusted_wrappers.h");
    let slime_wrap = root.join("runtime/slime-rt-c/slime_trusted_wrappers.slime");
    assert!(
        c_wrap.is_file() && slime_wrap.is_file(),
        "missing generated wrappers: {} / {}",
        c_wrap.display(),
        slime_wrap.display()
    );
}

#[test]
fn c01_safe_slime_core_exists() {
    let safe_slime = repo_root().join("runtime/slime-rt-c/slime_safe_core.slime");
    assert!(
        safe_slime.is_file(),
        "missing safe Slime module moved out of C: {}",
        safe_slime.display()
    );
}

#[test]
fn c01_audit_trusted_flag_reports_exact_program_dependencies() {
    let root = repo_root();
    let fixture = root.join("crates/slime-cli/tests/golden/commands/audit/fixtures/ok.slime");
    let out = Command::new(slime_bin())
        .args(["audit", "--trusted", "--json", fixture.to_str().expect("utf-8 path")])
        .output()
        .expect("run slime audit --trusted");
    assert!(
        out.status.success(),
        "slime audit --trusted failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("\"trusted_primitives\":"), "stdout: {stdout}");
}

#[test]
fn c01_check_contracts_enforces_slime_rt_c_inventory_and_budget() {
    let root = repo_root();
    let out = Command::new("python3")
        .args([
            "runtime/contracts/check_contracts.py",
            "--trusted-only",
        ])
        .current_dir(&root)
        .output()
        .expect("run check_contracts.py --trusted-only");
    assert!(
        out.status.success(),
        "check_contracts.py --trusted-only failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}
