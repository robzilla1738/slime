"""Run both revisions on the same host in ten alternating pairs."""

from pathlib import Path
import json
import os
import statistics
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[5]
sys.path.insert(0, str(ROOT / "tools"))
import ci_perf_guard as guard

SCALE = "ownership_check_scales_near_linearly_4x_size_within_5x_time"


def trial(repo: Path) -> dict:
    scaling = subprocess.run(
        ["cargo", "test", "--offline", "--release", "--locked", "-p", "slime-mir",
         "--test", "passes", SCALE, "--", "--exact", "--test-threads=1"],
        cwd=repo, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True,
    )
    print(scaling.stdout, flush=True)
    if "running 1 test" not in scaling.stdout:
        raise RuntimeError("scaling check did not run")
    cli = repo / "target/release/slime"
    previous = Path.cwd()
    os.chdir(repo)
    try:
        result = guard.collect_metrics(cli, repo)
    finally:
        os.chdir(previous)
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
    if failures:
        raise SystemExit("\n".join(failures))


if __name__ == "__main__":
    main()
