#!/usr/bin/env python3
"""Compare the five L03 raised-bar benchmarks in Slime native vs Rust."""

import os
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent
BENCHES = ["balanced_tree", "doc_undo", "lru_cache", "scene_graph", "compiler_ir"]


def run_timed(cmd: list[str], runs: int) -> tuple[str, float]:
    out = ""
    times = []
    for _ in range(runs):
        t0 = time.perf_counter()
        res = subprocess.run(cmd, check=True, capture_output=True, text=True)
        times.append((time.perf_counter() - t0) * 1000.0)
        out = res.stdout
    return out, statistics.median(times)


def main() -> int:
    slime = Path(sys.argv[1]) if len(sys.argv) > 1 else ROOT.parents[1] / "target" / "release" / "slime"
    runs = int(sys.argv[2]) if len(sys.argv) > 2 else 15
    with tempfile.TemporaryDirectory(prefix="slime_l03_bench_") as tmp:
        tmp_path = Path(tmp)
        print(f"{'bench':<16} {'slime_ms':>10} {'rust_ms':>10} {'ratio':>8} {'parity':>8}")
        for name in BENCHES:
            s_out_dir = tmp_path / f"{name}_slime"
            subprocess.run(
                [str(slime), "build", "--release", "--opt", "speed", "--target", "native",
                 str(ROOT / f"{name}.slime"), "--out", str(s_out_dir)],
                check=True,
                capture_output=True,
            )
            s_bin = s_out_dir / name
            r_bin = tmp_path / f"{name}_rust"
            subprocess.run(
                ["rustc", "-C", "opt-level=3", "-C", "overflow-checks=yes",
                 str(ROOT / f"{name}.rs"), "-o", str(r_bin)],
                check=True,
            )
            # Warmup
            subprocess.run([str(s_bin)], check=True, capture_output=True)
            subprocess.run([str(r_bin)], check=True, capture_output=True)
            s_txt, s_ms = run_timed([str(s_bin)], runs)
            r_txt, r_ms = run_timed([str(r_bin)], runs)
            ok = "OK" if s_txt == r_txt else "MISMATCH"
            ratio = s_ms / r_ms if r_ms > 0 else float("inf")
            print(f"{name:<16} {s_ms:>10.3f} {r_ms:>10.3f} {ratio:>7.3f}x {ok:>8}")
            if ok != "OK":
                print(f"  slime: {s_txt!r}\n  rust:  {r_txt!r}")
                return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
