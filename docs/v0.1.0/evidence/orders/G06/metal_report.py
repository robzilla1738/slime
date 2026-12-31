"""Collect G06 evidence from a clean Slime checkout on a physical Metal Mac."""
import hashlib
import json
import platform
import re
import subprocess
import sys
from pathlib import Path

RUNTIME = Path("target/slime-rt-gpu/slime_gpu_metal")
SHADERS = Path("target/g06-fixtures")
SUITE = Path("crates/slime-gpu/tests/g06_metal_execution.rs")
REQUIRED = {
    "g06_metal_binding_limit_error_and_rapid_sync_recover",
    "g06_metal_fast_scan_and_radix_sort_exact",
    "g06_metal_faults_device_loss_recovery_oom_and_invalid_shader",
    "g06_metal_indirect_multiqueue_async_texture_and_render_quad",
    "g06_metal_probe_and_core_kernels_lane_exact",
}


def run(*args, stdin=None):
    proc = subprocess.run(args, input=stdin, text=True, stdout=subprocess.PIPE)
    if proc.returncode:
        print(proc.stdout, file=sys.stderr)
        proc.check_returncode()
    return proc.stdout.strip()


def revision():
    if run("git", "status", "--porcelain", "--untracked-files=normal"):
        raise ValueError("use a clean checkout for commit-specific evidence")
    return run("git", "rev-parse", "HEAD")


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def check_device(info):
    name = info["device_name"].lower()
    if (info["backend"] != "metal" or not name or "virtual" in name
            or info["device_class"] not in {"INTEGRATED_GPU", "DISCRETE_GPU"}):
        raise ValueError("expected a physical Metal GPU")
    if not {"matrix_units", "subgroups"}.issubset(info["features"]):
        raise ValueError("device lacks subgroup or matrix operations")


def check_kernel(root, row):
    name = row["module"]
    if not re.fullmatch(r"[A-Za-z0-9_]+", name):
        raise ValueError("bad shader name")
    for suffix, key in ((".msl", "msl_sha256"), (".manifest.json", "layout_sha256")):
        if sha(root / (name + suffix)) != row[key]:
            raise ValueError(f"stale {name}{suffix}")


def check_tests(log):
    passed = set(re.findall(r"^test (\w+) \.\.\. ok$", log, re.MULTILINE))
    if missing := REQUIRED - passed:
        raise ValueError(f"missing successful cases: {sorted(missing)}")
    summaries = [line for line in log.splitlines() if line.startswith("test result:")]
    expected = (f"test result: ok. {len(passed)} passed; 0 failed; 0 ignored; "
                "0 measured; 0 filtered out;")
    if len(summaries) != 1 or not summaries[0].startswith(expected):
        raise ValueError("incomplete Metal suite")
    return sorted(passed)


def inputs():
    rows = json.loads((SHADERS / "reflection.json").read_text())
    for row in rows:
        check_kernel(SHADERS, row)
    modules = {row["module"] for row in rows}
    used = set(re.findall(r'read_msl\(&fx, "(\w+)"\)', SUITE.read_text()))
    if not used or not used <= modules or len(rows) != len(modules):
        raise ValueError("missing or duplicate kernel reflection")
    return {
        "runtime_sha256": sha(RUNTIME),
        "test_source_sha256": sha(SUITE),
        "kernels": [{k: r[k] for k in ("module", "msl_sha256", "layout_sha256")} for r in rows],
    }


def main():
    if sys.platform != "darwin":
        raise SystemExit("run on a physical Mac")
    commit = revision()
    # The test harness reuses existing outputs. Refresh both before each run.
    run("bash", "runtime/slime-rt-gpu/build.sh")
    run("cargo", "run", "--locked", "--offline", "-p", "slime-gpu",
        "--example", "emit_g06_suite", "--", SHADERS)
    before = inputs()
    probe = run(RUNTIME, stdin="PROBE\nQUIT\n").splitlines()[0]
    if not probe.startswith("OK "):
        raise ValueError(f"Metal probe failed: {probe}")
    device = json.loads(probe[3:])
    check_device(device)
    log = run("cargo", "test", "--locked", "--offline", "-p", "slime-gpu",
              "--test", "g06_metal_execution", "--", "--test-threads=1", "--color=never")
    cases = check_tests(log)
    if before != inputs() or commit != revision():
        raise ValueError("source or generated inputs changed during the run")
    print(json.dumps({"commit": commit, "arch": platform.machine(), "macos": platform.mac_ver()[0],
                      "device": device, "passed": cases, **before}, sort_keys=True, indent=2))


if __name__ == "__main__":
    main()
