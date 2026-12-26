"""Time real fresh processes, including decoding and checking the verdict."""
import hashlib
import json
import math
from pathlib import Path
import random
import statistics
import subprocess
import sys
import tempfile
import time

from run import HERE, stage_shop, change


def sample(cli, directory, iteration):
    base = directory / "original"
    candidate = directory / "changed"
    stage_shop(base)
    stage_shop(candidate)
    change(candidate / "src/lib.slime", "self.receipts.get(req_id)", "self.receipts.get(0u64)")
    start = time.perf_counter_ns()
    result = subprocess.run([cli, "diff", base, candidate, "--case", HERE / "shop.case", "--json"],
                            capture_output=True, text=True)
    if result.returncode != 1:
        raise RuntimeError(result.stderr or result.stdout)
    doc = json.loads(result.stdout)
    first = doc["first_review"]
    assert doc["schema_version"] == 1 and doc["verdict"] == "needs_review"
    assert doc["steps_compared"] == 3 and doc["differences"] == 2
    assert first["step"] == "retry_A" and first["projection"] == "state.shop.ledger_cents"
    assert (first["before"], first["after"]) == ("u64:7500", "u64:12000")
    assert not doc["missing"] and all(i["compared"] for i in doc["inputs"])
    elapsed = time.perf_counter_ns() - start
    return {"iteration": iteration, "ns": elapsed,
            **{k: v for k, v in doc.items() if k.endswith("_blake3")}}


def summarize(points):
    rng = random.Random(606)
    def p95(xs):
        return sorted(xs)[math.ceil(len(xs)*.95)-1]
    intervals = sorted(p95(rng.choices(points, k=len(points))) for _ in range(5000))
    return {"samples": len(points), "median_ms": statistics.median(points),
            "p95_ms": p95(points), "max_ms": max(points),
            "bootstrap_p95_ms": [intervals[124], intervals[4874]]}


if __name__ == "__main__":
    if not __debug__:
        raise RuntimeError("validation requires Python assertions")
    binary = Path(sys.argv[1]).resolve()
    digest = hashlib.sha256(binary.read_bytes()).hexdigest()
    print(json.dumps({"compiler_sha256": digest, "python": sys.version.split()[0]}))
    times = []
    for n in range(101):
        root = Path(tempfile.mkdtemp(prefix="slime-diff-", dir=binary.parent))
        row = sample(binary, root, n)
        print(json.dumps(row))
        if n:
            times.append(row["ns"] / 1e6)
    assert hashlib.sha256(binary.read_bytes()).hexdigest() == digest
    print(json.dumps(summarize(times)))
