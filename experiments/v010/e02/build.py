#!/usr/bin/env python3
"""Build the unmodified and E02-instrumented native order-service binaries.

Usage:
  SLIME=/path/to/slime python3 experiments/v010/e02/build.py [--out DIR]

Only scratch compiler-staged runtime copies are patched. Tracked runtime and
application files are never modified.
"""
import argparse
import hashlib
import json
import os
import shutil
import subprocess
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
SOURCE = ROOT / "apps/order_service/slime_native/src/main.slime"
INSTRUMENT = HERE / "instrument/e02_instrument.c"
PATCH_SCRIPT = HERE / "instrument/patch_runtime.py"
WRAPPER = HERE / "instrument/clang_wrapper.py"


def sha256(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as fp:
        for chunk in iter(lambda: fp.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def run_checked(cmd, env=None) -> None:
    result = subprocess.run(cmd, cwd=ROOT, env=env, text=True, capture_output=True)
    if result.returncode != 0:
        sys.stderr.write("command failed: " + " ".join(str(c) for c in cmd) + "\n")
        sys.stderr.write(result.stdout)
        sys.stderr.write(result.stderr)
        raise SystemExit(result.returncode)


def build(slime: Path, out: Path, baseline: bool) -> Path:
    target = out / ("baseline" if baseline else "instrumented")
    if target.exists():
        shutil.rmtree(target)
    target.mkdir(parents=True)
    env = os.environ.copy()
    if not baseline:
        bindir = out / "bin"
        bindir.mkdir(parents=True, exist_ok=True)
        wrapper = bindir / "clang"
        shutil.copyfile(WRAPPER, wrapper)
        wrapper.chmod(0o755)
        env["PATH"] = str(bindir) + os.pathsep + env.get("PATH", "")
        env["E02_REAL_CLANG"] = shutil.which("clang") or "/usr/bin/clang"
        env["E02_INSTRUMENT"] = str(INSTRUMENT)
        env["E02_PATCH_SCRIPT"] = str(PATCH_SCRIPT)
        env["E02_PATCHED_RUNTIME"] = str(out / "slime_tasks_instrumented.c")
        if Path(env["E02_PATCHED_RUNTIME"]).exists():
            Path(env["E02_PATCHED_RUNTIME"]).unlink()
    run_checked(
        [
            str(slime),
            "build",
            str(SOURCE),
            "--backend",
            "native",
            "--release",
            "-o",
            str(target),
        ],
        env=env,
    )
    binary = target / "main"
    if not binary.is_file():
        raise SystemExit(f"missing built binary {binary}")
    return binary


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--out", default=str(ROOT / "target/e02"))
    parser.add_argument("--skip-baseline", action="store_true")
    args = parser.parse_args()
    slime = Path(os.environ.get("SLIME", str(ROOT / "target/release/slime"))).resolve()
    if not slime.is_file():
        raise SystemExit(f"slime compiler not found: {slime}")
    out = Path(args.out).resolve()
    out.mkdir(parents=True, exist_ok=True)
    commit = subprocess.run(
        ["git", "rev-parse", "HEAD"], cwd=ROOT, text=True, capture_output=True, check=True
    ).stdout.strip()
    baseline = None if args.skip_baseline else build(slime, out, True)
    instrumented = build(slime, out, False)
    record = {
        "commit": commit,
        "slime": str(slime),
        "slime_sha256": sha256(slime),
        "source": str(SOURCE.relative_to(ROOT)),
        "source_sha256": sha256(SOURCE),
        "instrument_sha256": sha256(INSTRUMENT),
        "instrumented_binary_sha256": sha256(instrumented),
        "instrumented_binary_bytes": instrumented.stat().st_size,
    }
    patched = out / "slime_tasks_instrumented.c"
    if patched.is_file():
        record["patched_runtime_sha256"] = sha256(patched)
    if baseline is not None:
        record["baseline_binary_sha256"] = sha256(baseline)
        record["baseline_binary_bytes"] = baseline.stat().st_size
    (out / "build.json").write_text(json.dumps(record, indent=2, sort_keys=True) + "\n")
    print(json.dumps(record, indent=2, sort_keys=True))
    return 0


if __name__ == "__main__":
    sys.exit(main())
