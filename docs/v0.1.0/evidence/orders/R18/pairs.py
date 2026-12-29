"""Run both revisions on the same host in ten alternating pairs."""

from pathlib import Path
import copy
from decimal import Decimal
import json
import os
import re
import statistics
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[5]
sys.path.insert(0, str(ROOT / "tools"))
import ci_perf_guard as guard

SCALE = "ownership_check_scales_near_linearly_4x_size_within_5x_time"


def median_ms(values) -> float:
    # Trial timings are rounded to hundredths of a millisecond. Preserve
    # their exact decimal midpoint at an inclusive percentage boundary.
    return float(statistics.median(Decimal(str(value)) for value in values))


def paired_reference(frozen: dict, audit: list[dict]) -> dict:
    reference = copy.deepcopy(frozen)
    for name in guard.TARGETS:
        for key in ("check_ms", "release_build_ms"):
            reference["targets"][name][key] = median_ms(
                sample["targets"][name][key] for sample in audit
            )
    return reference


def trial(repo: Path) -> dict:
    scaling = subprocess.run(
        ["cargo", "test", "--offline", "--release", "--locked", "-p", "slime-mir",
         "--test", "passes", SCALE, "--", "--exact", "--nocapture", "--test-threads=1"],
        cwd=repo, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True,
    )
    print(scaling.stdout, flush=True)
    if "running 1 test" not in scaling.stdout:
        raise RuntimeError("scaling check did not run")
    timing = re.search(r"ownership scaling small_ns=(\d+) large_ns=(\d+) ratio=([\d.]+)", scaling.stdout)
    if repo == ROOT and not timing:
        raise RuntimeError("candidate did not report the measured scaling ratio")
    cli = repo / "target/release/slime"
    previous = Path.cwd()
    os.chdir(repo)
    try:
        result = guard.collect_metrics(cli, repo)
    finally:
        os.chdir(previous)
    if timing:
        result["small_ns"] = int(timing[1])
        result["large_ns"] = int(timing[2])
        result["ratio"] = float(timing[3])
    result["scaling_ok"] = scaling.returncode == 0
    return result


def main() -> None:
    baseline = json.loads((ROOT / "tools/ci_perf_baseline.json").read_bytes())
    rows = {"audit": [], "candidate": []}
    repos = {"audit": Path(sys.argv[1]).resolve(), "candidate": ROOT}
    for pair in range(10):
        for label in list(rows)[::1 if pair % 2 == 0 else -1]:
            result = trial(repos[label])
            rows[label].append(result)
            print(pair, label, json.dumps(result, sort_keys=True), flush=True)
    failures = []
    for label, samples in rows.items():
        print(label, "scale passes", sum(row["scaling_ok"] for row in samples))
        ratios = [row["ratio"] for row in samples if "ratio" in row]
        if ratios:
            print(label, "ratio", min(ratios), statistics.median(ratios), max(ratios))
        for name in guard.TARGETS:
            for key in guard.METRICS:
                values = [row["targets"][name][key] for row in samples]
                print(label, name, key, min(values), statistics.median(values), max(values))
        for pair, row in enumerate(samples):
            errors = guard.compare_against_baseline(row, baseline, 15, 25)
            print(label, pair, errors)
            if label == "candidate":
                failures.extend(errors)
                if not row["scaling_ok"]:
                    failures.append(f"ownership ratio exceeded 5 in pair {pair}")
    # Keep each legacy CI check above. Additionally qualify the median cold
    # timings and the largest binaries and caches across the complete trial.
    samples = rows["candidate"]
    summary = {
        "compiler_bytes": max(sample["compiler_bytes"] for sample in samples),
        "targets": {
            name: {
                key: (median_ms if key.endswith("_ms") else max)(
                    sample["targets"][name][key] for sample in samples
                )
                for key in guard.METRICS
            }
            for name in guard.TARGETS
        },
    }
    # Keep the frozen verdict for every metric. The same-host audited compiler
    # supplies a second timing reference so host and toolchain effects remain
    # visible without excusing a miss against the frozen result.
    host_baseline = paired_reference(baseline, rows["audit"])
    frozen_errors = guard.compare_release(summary, baseline)
    paired_errors = guard.compare_release(summary, host_baseline)
    print("frozen size reference", json.dumps(baseline, sort_keys=True), flush=True)
    print("paired timing reference", json.dumps(host_baseline, sort_keys=True), flush=True)
    print("release limits", json.dumps(summary, sort_keys=True), flush=True)
    print("frozen reference verdict", frozen_errors, flush=True)
    print("paired reference verdict", paired_errors, flush=True)
    failures.extend(f"frozen reference: {error}" for error in frozen_errors)
    failures.extend(f"paired reference: {error}" for error in paired_errors)
    if failures:
        raise SystemExit("\n".join(failures))


if __name__ == "__main__":
    main()
