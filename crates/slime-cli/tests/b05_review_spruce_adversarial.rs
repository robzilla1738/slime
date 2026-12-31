//! Blind adversarial review tests for PR #532 (`llvm_ir_needs_libm`, `size_attribution.py`, `b05-size-diff.yml`).

use std::path::{Path, PathBuf};
use std::process::Command;

use slime_llvm::llvm_ir_needs_libm;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("workspace root")
        .to_path_buf()
}

#[test]
fn llvm_ir_needs_libm_handles_pure_int_math_calls_and_spoofs() {
    let pure_int = r#"
; call double @sin(double 1.0)
; frem float %a, %b
@msg = private constant [24 x i8] c"sin cos sqrt frem <math>\00"
declare double @sin(double)
define i32 @main() {
entry:
  %a = add i32 40, 2
  %b = srem i32 %a, 5
  %c = call double @local_sin(double 1.0)
  ret i32 %b
}
define double @local_sin(double %x) {
  ret double %x
}
define double @cos(double %x) {
  %y = call double @cos(double %x)
  ret double %y
}
"#;
    assert!(
        !llvm_ir_needs_libm(pure_int, &[], None),
        "pure integer IR with comments/strings/declare-only/self-defined @cos must not need libm"
    );
    assert!(
        !llvm_ir_needs_libm(pure_int, &[], Some("#include <stdio.h>\nint main(void){return 0;}\n")),
        "C harness without <math.h> must not trigger libm"
    );

    // Every standard math call or LLVM math intrinsic or frem must trigger libm.
    for (label, ir) in [
        ("call_sin", "define double @f(double %x) { %r = call double @sin(double %x) ret double %r }"),
        ("call_cos", "define double @f(double %x) { %r = call double @cos(double %x) ret double %r }"),
        ("call_sqrt", "define double @f(double %x) { %r = call double @sqrt(double %x) ret double %r }"),
        ("call_pow", "define double @f(double %x, double %y) { %r = call double @pow(double %x, double %y) ret double %r }"),
        ("call_fmod", "define double @f(double %x, double %y) { %r = call double @fmod(double %x, double %y) ret double %r }"),
        ("call_log", "define double @f(double %x) { %r = call double @log(double %x) ret double %r }"),
        ("call_exp", "define double @f(double %x) { %r = call double @exp(double %x) ret double %r }"),
        ("intr_sin", "define double @f(double %x) { %r = call double @llvm.sin.f64(double %x) ret double %r }"),
        ("intr_cos", "define float @f(float %x) { %r = call float @llvm.cos.f32(float %x) ret float %r }"),
        ("intr_sqrt", "define double @f(double %x) { %r = call double @llvm.sqrt.f64(double %x) ret double %r }"),
        ("intr_pow", "define double @f(double %x, double %y) { %r = call double @llvm.pow.f64(double %x, double %y) ret double %r }"),
        ("intr_log", "define double @f(double %x) { %r = call double @llvm.log.f64(double %x) ret double %r }"),
        ("intr_exp", "define double @f(double %x) { %r = call double @llvm.exp.f64(double %x) ret double %r }"),
        ("frem", "define float @f(float %a, float %b) { %r = frem float %a, %b ret float %r }"),
        ("cr_math", "define double @f(double %x) { %r = call double @__slime_cr_sin(double %x) ret double %r }"),
    ] {
        assert!(llvm_ir_needs_libm(ir, &[], None), "{label} must require libm");
    }

    // Label named `frem:` without an `frem` instruction must not falsely trigger libm.
    let frem_label = "define i32 @f() {\nfrem:\n  ret i32 0\n}\n";
    assert!(!llvm_ir_needs_libm(frem_label, &[], None), "label `frem:` is not an frem instruction");

    // Non-empty cr_objs or <math.h> in C host wrapper must trigger libm.
    let dummy_obj = [PathBuf::from("cr_sin.o")];
    assert!(llvm_ir_needs_libm(pure_int, &dummy_obj, None), "cr_objs must require libm");
    assert!(
        llvm_ir_needs_libm(pure_int, &[], Some("#include <math.h>\nint main(void){return 0;}\n")),
        "C harness with <math.h> must require libm"
    );
}

#[test]
fn size_attribution_sweep_and_reconciliation_contracts() {
    let root = repo_root();
    let py = r#"
import ast, importlib.util, pathlib, sys
root = pathlib.Path(sys.argv[1])
path = root / "tools" / "size_attribution.py"
src = path.read_text(encoding="utf-8")
tree = ast.parse(src, filename=str(path))
fn = next(n for n in tree.body if isinstance(n, ast.FunctionDef) and n.name == "cmd_sweep")
fn_src = ast.get_source_segment(src, fn) or ""
for section in ('results["hello"][target]', 'row[target]', 'row["web"]', '"ok": True,\n                    "raw_bytes": attr["primary_raw_bytes"],\n                    "gzip_bytes": attr["compression"]["gzip_bytes"],\n                    "shipped_sidecar_bytes"'):
    idx = fn_src.find(section)
    assert idx != -1, f"missing section {section} in cmd_sweep"
    window = fn_src[idx:idx + 500]
    for field in ("shipped_sidecar_bytes", "shipped_total_bytes", "unassigned_bytes"):
        assert field in window, f"missing {field} in {section}"

spec = importlib.util.spec_from_file_location("size_attribution", path)
mod = importlib.util.module_from_spec(spec)
spec.loader.exec_module(mod)

# Valid reconciliation must pass; mismatched shipped_total_bytes must raise ValueError.
classes = {k: 0 for k in mod.BYTE_CLASSES}
classes[mod.BYTE_CLASSES[0]] = 1000
classes[mod.BYTE_CLASSES[1]] = 250
good = {
    "primary_raw_bytes": 1000,
    "shipped_sidecar_bytes": 250,
    "shipped_total_bytes": 1250,
    "class_totals": classes,
}
mod.verify_reconciliation(good)
bad = dict(good, shipped_total_bytes=1249)
try:
    mod.verify_reconciliation(bad)
except ValueError:
    pass
else:
    raise AssertionError("verify_reconciliation must reject primary + sidecar != shipped_total_bytes")
"#;
    let out = Command::new("python3")
        .args(["-B", "-c", py])
        .arg(&root)
        .output()
        .expect("run python3");
    assert!(
        out.status.success(),
        "size_attribution check failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn b05_size_diff_workflow_is_safe_lf_and_valid_yaml() {
    let root = repo_root();
    let wf = root.join(".github/workflows/b05-size-diff.yml");
    let raw = std::fs::read(&wf).expect("read b05-size-diff.yml");
    assert!(!raw.contains(&b'\r'), "workflow must use strict LF line endings");
    let text = std::str::from_utf8(&raw).expect("valid utf-8");
    assert!(!text.contains("pull_request_target"), "must never use pull_request_target");
    assert!(!text.contains("SLIME_PERF_OVERRIDE"), "must never use SLIME_PERF_OVERRIDE");
    assert!(!text.contains("secrets."), "read-only size diff workflow must not reference secrets");

    let py = r#"
import pathlib, sys, yaml
root = pathlib.Path(sys.argv[1])
wf = root / ".github" / "workflows" / "b05-size-diff.yml"
doc = yaml.safe_load(wf.read_text(encoding="utf-8"))
assert doc.get("permissions") == {"contents": "read"}, f"unexpected permissions: {doc.get('permissions')}"
on = doc.get("on") or doc.get(True)
assert isinstance(on, dict) and "pull_request" in on and "pull_request_target" not in on, f"bad triggers: {on}"
job = doc["jobs"]["size-diff"]
assert 1 <= int(job["timeout-minutes"]) <= 60, f"bad timeout: {job.get('timeout-minutes')}"
assert "draft" in str(job.get("if", "")), "should skip draft PRs"
for step in job["steps"]:
    uses = str(step.get("uses", ""))
    if uses.startswith("actions/checkout"):
        assert step.get("with", {}).get("persist-credentials") is False, f"checkout must disable persist-credentials: {step}"
for rel in (
    "bench/v007/linux_x86_64/Dockerfile",
    "apps/dispatch/server/dispatch.slime",
    "apps/slime_shop/server/main.slime",
    "tools/size_attribution.py",
):
    assert (root / rel).is_file(), f"workflow references missing path {rel}"
"#;
    let out = Command::new("python3")
        .args(["-B", "-c", py])
        .arg(&root)
        .output()
        .expect("run yaml check");
    assert!(
        out.status.success(),
        "workflow check failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}
