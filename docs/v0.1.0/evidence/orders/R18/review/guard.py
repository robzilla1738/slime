"""Independent proof that the inherited 15% byte threshold is enforced."""
from copy import deepcopy
import json
import os
import pathlib
import subprocess
import sys
import tempfile

sys.path.insert(0, str(pathlib.Path.cwd() / "tools"))
from ci_perf_guard import cache_ledger, compare_against_baseline


def run():
    with tempfile.TemporaryDirectory(prefix="r18-no-baseline-") as work:
        args = [sys.executable, "-B", "tools/ci_perf_guard.py", "--slime", sys.executable,
                "--out", pathlib.Path(work) / "metrics.json"]
        result = subprocess.run(args, capture_output=True, env=dict(os.environ, CI="1"), timeout=15)
        assert result.returncode == 2 and b"baseline is required" in result.stderr, result
    reference = json.loads(pathlib.Path("tools/ci_perf_baseline.json").read_text())
    cap, remainder = divmod(115 * reference["targets"]["shop"]["cache_bytes"], 100)
    assert not remainder and cap == 113022
    failed = []

    def expect(name, variant, baseline, should_reject):
        if bool(compare_against_baseline(variant, baseline, 15.0, 25.0)) != should_reject:
            failed.append(name)

    expect("matched", reference, reference, False)
    for delta in (-1, 0, 1):
        variant = deepcopy(reference)
        variant["targets"]["shop"]["cache_bytes"] = cap + delta
        expect(f"boundary {delta}", variant, reference, delta > 0)
    with tempfile.TemporaryDirectory(prefix="r18-no-units-") as work:
        cache = pathlib.Path(work)
        (cache / "summary.txt").write_text("the cache exists but has no units")
        try:
            cache_ledger(cache)
        except ValueError:
            pass
        else:
            failed.append("metadata alone passed")
    for key in ("check_ms", "release_build_ms", "cache_bytes", "binary_bytes"):
        for value in (None, 0, -1, float("nan"), float("inf")):
            variant = deepcopy(reference)
            if value is None:
                variant["targets"]["shop"].pop(key)
            else:
                variant["targets"]["shop"][key] = value
            expect(f"current {key}={value}", variant, reference, True)
            expect(f"baseline {key}={value}", reference, variant, True)
    omitted = deepcopy(reference)
    omitted["targets"].pop("shop")
    expect("missing Shop baseline", reference, omitted, True)
    expect("missing Shop measurement", omitted, reference, True)
    assert not failed, failed
    print("PASS exact Shop cache cap and malformed or missing measurements")


if __name__ == "__main__":
    run()
