"""Validate and summarize alternating pairs from both memory drivers."""
import json
import math
from pathlib import Path
from statistics import median

HERE = Path(__file__).resolve().parent


def read(path):
    return json.loads(path.read_text())


def summarize(host, case, expected_id):
    previous = read(HERE.parent / "signature" / f"{host}-sizes.json")["compiler"]
    current = read(HERE / f"{host}-sizes.json")["compiler"]
    if previous == current:
        raise ValueError("identical compiler hashes")
    path = HERE / f"{host}-{case}.jsonl"
    rows = [json.loads(line) for line in path.read_text().splitlines()]
    pairs = 20 if case in ("shop", "studio") else 6
    if len(rows) != pairs * 2:
        raise ValueError(f"{path}: incomplete trial count")
    seen_id = rows[0]["id"]
    if expected_id is not None and expected_id != seen_id:
        raise ValueError(f"{path}: different source revision")
    before, after = [], []
    for j in range(pairs):
        a, b = rows[2*j:2*j+2]
        if j % 2:
            a, b = b, a
        for row, sha in [(a, previous), (b, current)]:
            if (row["pair"], row["id"], row["compiler"]) != (j, seen_id, sha):
                raise ValueError(f"{path}: wrong revision or compiler order at pair {j}")
        before.append(a)
        after.append(b)
    metrics = ("rssKiB", "startup") if case == "watch" else ("peakKiB", "elapsedMs")
    for metric in metrics:
        a = [row[metric] for row in before]
        b = [row[metric] for row in after]
        if not all(math.isfinite(x) and x > 0 for x in a + b):
            raise ValueError(f"{path}: invalid {metric}")
        delta = 100 * (median(b) / median(a) - 1)
        lower = sum(y < x for x, y in zip(a, b))
        print(f"{host:5} {case:7} {metric:10} {median(a):9.1f} {median(b):9.1f} "
              f"{delta:+6.1f}%  lower in {lower}/{pairs}")
    return seen_id


if __name__ == "__main__":
    pinned = read(HERE.parent / "pins.json")["full"]["revisions"]["baseline"]
    for case in ["f100", "watch", "shop", "studio"]:
        source = pinned if case in ("f100", "watch") else None
        for host in ["mac", "linux"]:
            source = summarize(host, case, source)
    summarize("linux", "quiet", pinned)
