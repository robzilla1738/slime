//! B05 follow-up checks:
//! - Conditional `-lm` gating helper (`slime_llvm::llvm_ir_needs_libm`) and removal of
//!   unconditional `-lm` in `cartridge.rs` and `commands/build/mod.rs` CLI-host path
//! - Uniform `shipped_sidecar_bytes` / `shipped_total_bytes` fields in `tools/size_attribution.py`
//! - Dedicated `.github/workflows/b05-size-diff.yml` (LF endings, read-only permissions, no override)

use std::fs;
use std::path::Path;
use std::process::Command;

fn repo_root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates dir")
        .parent()
        .expect("repo root")
}

#[test]
fn b05_no_unconditional_lm_in_clap_or_cli_host_and_workflow_present() {
    let root = repo_root();

    let cartridge = fs::read_to_string(root.join("crates/slime-cli/src/cartridge.rs"))
        .expect("read cartridge.rs");
    assert!(
        !cartridge.contains(r#".args(["-lm", "-o"])"#),
        "cartridge.rs must gate -lm via llvm_ir_needs_libm instead of unconditional .args([\"-lm\", \"-o\"])"
    );
    assert!(
        cartridge.contains("llvm_ir_needs_libm"),
        "cartridge.rs must call slime_llvm::llvm_ir_needs_libm"
    );

    let build_mod = fs::read_to_string(root.join("crates/slime-cli/src/commands/build/mod.rs"))
        .expect("read commands/build/mod.rs");
    assert!(
        !build_mod.contains("} else {\n                    cmd.arg(\"-lm\");\n                }"),
        "build/mod.rs CLI host link must gate -lm via llvm_ir_needs_libm"
    );
    assert!(
        build_mod.contains("llvm_ir_needs_libm"),
        "build/mod.rs must call slime_llvm::llvm_ir_needs_libm"
    );

    let sweep_py = fs::read_to_string(root.join("tools/size_attribution.py"))
        .expect("read tools/size_attribution.py");
    let hello_sec = sweep_py
        .split("results[\"hello\"][target] = {")
        .nth(1)
        .and_then(|s| s.split('}').next())
        .expect("hello sweep dict");
    assert!(
        hello_sec.contains("\"shipped_total_bytes\"")
            && hello_sec.contains("\"shipped_sidecar_bytes\""),
        "sweep hello entry must report shipped_sidecar_bytes and shipped_total_bytes"
    );
    let sample_sec = sweep_py
        .split("row[target] = {")
        .nth(1)
        .and_then(|s| s.split('}').next())
        .expect("sample sweep dict");
    assert!(
        sample_sec.contains("\"shipped_total_bytes\"")
            && sample_sec.contains("\"shipped_sidecar_bytes\""),
        "sweep sample entry must report shipped_sidecar_bytes and shipped_total_bytes"
    );

    let wf_path = root.join(".github/workflows/b05-size-diff.yml");
    let wf = fs::read_to_string(&wf_path)
        .unwrap_or_else(|e| panic!("missing {}: {e}", wf_path.display()));
    assert!(!wf.contains('\r'), "b05-size-diff.yml must use LF line endings");
    assert!(wf.contains("pull_request:"), "workflow must run on pull_request");
    assert!(!wf.contains("pull_request_target"), "workflow must not use pull_request_target");
    assert!(!wf.contains("SLIME_PERF_OVERRIDE"), "workflow must not reference SLIME_PERF_OVERRIDE");
    assert!(wf.contains("contents: read"), "workflow must keep read-only contents permission");
    assert!(wf.contains("timeout-minutes:"), "workflow must set timeout-minutes");
    assert!(wf.contains("--diff-causes") || wf.contains("size_attribution.py"), "workflow must compute PR cause diffs");

    let py_check = Command::new("python3")
        .args(["-B", "-m", "py_compile", "tools/size_attribution.py"])
        .current_dir(root)
        .output()
        .expect("run python3 py_compile");
    assert!(
        py_check.status.success(),
        "size_attribution.py syntax check failed: {}",
        String::from_utf8_lossy(&py_check.stderr)
    );
}
