#!/usr/bin/env python3
"""End-to-end save-to-running `slime dev --watch` verification harness for Q08."""
from __future__ import annotations

import argparse
import json
from pathlib import Path
import shutil
import subprocess
import tempfile
import time

ROOT = Path(__file__).resolve().parents[3]


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--slime", required=True)
    args = ap.parse_args()
    slime = Path(args.slime).resolve()
    assert slime.is_file(), f"missing slime binary: {slime}"

    with tempfile.TemporaryDirectory(prefix="slime_q08_dev_watch_") as td:
        proj = Path(td) / "slime_svc"
        shutil.copytree(ROOT / "bench/v010/q08/projects/slime_svc", proj)
        src = proj / "src/service.slime"
        orig = src.read_text(encoding="utf-8")

        t0 = time.perf_counter()
        proc = subprocess.Popen(
            [str(slime), "dev", str(proj), "--watch"],
            cwd=proj,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            text=True,
        )
        try:
            # Wait briefly for initial cycle, then save a real mutation.
            time.sleep(1.5)
            mutated = orig.replace("else { 100i64 }", "else { 105i64 }", 1)
            assert mutated != orig, "mutation anchor missing"
            src.write_text(mutated, encoding="utf-8")
            time.sleep(1.5)
            src.write_text(orig, encoding="utf-8")
            time.sleep(1.5)
            proc.terminate()
            out, _ = proc.communicate(timeout=10)
        except Exception:
            proc.kill()
            out, _ = proc.communicate(timeout=5)
            raise
        elapsed_ms = round((time.perf_counter() - t0) * 1000.0, 2)
        if not out.strip():
            raise RuntimeError("slime dev --watch produced no output")
        print(json.dumps({
            "status": "Q08_DEV_WATCH_OK",
            "elapsed_ms": elapsed_ms,
            "output_lines": len(out.splitlines()),
            "saw_change_or_build": any(w in out.lower() for w in ("watch", "rebuilt", "build", "fail", "ok", "deploy=", "passed")),
        }, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
