#!/usr/bin/env python3
"""Independent adversarial checks for the E08 fastest-backend experiment.

Covers cases outside the author's protocol checks: sizes not in the protocol
size split, mutant detection across every backend, and score.py's refusal of
tampered raw tables. Adds no files to the experiment's committed evidence.
Run from anywhere: python3 experiments/v010/e08/test_adversarial.py
"""
import csv
import gzip
import platform
import subprocess
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
RESULTS = ROOT / "docs/v0.1.0/evidence/orders/E08/results"


def run(cmd, expect_ok=True):
    proc = subprocess.run(cmd, capture_output=True, text=True)
    out = proc.stdout + proc.stderr
    if expect_ok and proc.returncode != 0:
        raise AssertionError(f"command failed ({proc.returncode}): {' '.join(map(str, cmd))}\n{out}")
    return proc, out


def main():
    if sys.platform != "darwin" or platform.machine() != "arm64":
        print("SKIP: E08 Metal harness runs on macOS ARM64 only")
        return 0

    with tempfile.TemporaryDirectory() as tmp:
        t = Path(tmp)
        build = t / "build"
        run([str(HERE / "build.sh"), str(build)])

        bench = build / "e08_bench"
        mutant = build / "e08_bench_mutant"
        metal = build / "kernels.metal"

        # Unseen sizes outside the protocol's 10 sizes: odd tails, odd chunk
        # splits and stencil/gather boundaries.
        _, out = run([str(bench), "--verify", "--sizes", "4,7,32,100,1000,65537",
                      "--backends", "scalar,simd,cores,gpu", "--metal", str(metal)])
        assert "verify cells_checked=720 mismatches=0 kernels=30 sizes=6" in out, out

        # The mutant lives in the SIMD object, which cores also calls; every
        # backend must catch kernel 0 while kernel 1 stays clean.
        proc, out = run([str(mutant), "--verify", "--kernels", "0", "--sizes", "64",
                         "--backends", "scalar,simd,cores,gpu", "--metal", str(metal)],
                        expect_ok=False)
        assert proc.returncode == 1, out
        assert "MISMATCH backend=simd kernel=0(add) size=64 index=0" in out, out
        assert "MISMATCH backend=cores kernel=0(add) size=64 index=0" in out, out
        assert "mismatches=2 kernels=1 sizes=1" in out, out

        _, out = run([str(mutant), "--verify", "--kernels", "1", "--sizes", "64",
                      "--backends", "scalar,simd,cores,gpu", "--metal", str(metal)])
        assert "mismatches=0 kernels=1 sizes=1" in out, out

        # score.py must reject tampered raw tables.
        raw_path = t / "bench_raw.csv"
        with gzip.open(RESULTS / "bench_raw.csv.gz", "rb") as src:
            raw_path.write_bytes(src.read())
        with open(raw_path, newline="") as f:
            reader = csv.DictReader(f)
            fields = reader.fieldnames
            rows = list(reader)

        def score(rows, tag):
            path = t / f"raw_{tag}.csv"
            with open(path, "w", newline="") as f:
                w = csv.DictWriter(f, fieldnames=fields)
                w.writeheader()
                w.writerows(rows)
            return run([sys.executable, str(HERE / "score.py"), "--raw", str(path),
                        "--setup", str(RESULTS / "setup.json"),
                        "--meta", str(build / "kernel_meta.json"),
                        "--protocol", str(HERE / "protocol.json"),
                        "--outdir", str(t / f"out_{tag}")], expect_ok=False)

        proc, out = score(rows[:-1], "drop")
        assert proc.returncode != 0 and "30 trials" in out, out

        tampered = [dict(r) for r in rows]
        tampered[100]["verified"] = "0"
        proc, out = score(tampered, "unverified")
        assert proc.returncode != 0 and "unverified" in out, out

        tampered = [dict(r) for r in rows]
        tampered[5]["build_id"] = "other"
        proc, out = score(tampered, "build")
        assert proc.returncode != 0 and "multiple build ids" in out, out

    print("E08 adversarial checks passed")
    return 0


if __name__ == "__main__":
    sys.exit(main())
