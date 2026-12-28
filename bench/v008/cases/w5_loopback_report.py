"""Compare fresh burst connects to an independent local listener on the same host."""
import argparse
from collections import defaultdict
import json
import math
from pathlib import Path

from w5_tuples import analyze, latency


def compare(trace, samples):
    evidence = analyze(trace)
    origin = trace["timeOriginMs"]
    assert abs(origin + trace["endMs"] - trace["wallEndMs"]) < 5, "host clock shifted"
    port, = {row["port"] for row in samples}
    assert port != trace["endpoint"] and 0 < port <= 65535
    last_end = 0
    for row in samples:
        assert row["startMs"] >= last_end and 0 <= row["connectMs"] <= 5000
        last_end = row["startMs"] + row["connectMs"]
    assert samples[0]["startMs"] < origin and last_end >= trace["wallEndMs"]
    groups = defaultdict(list)
    failures = {r["id"] for r in trace["failures"] if r["key"] == "burst/ECONNRESET/fresh"}
    by_cycle = defaultdict(list)
    for row in trace["connections"]:
        if row["phase"] == "burst":
            by_cycle[row["cycle"]].append(row)
    for cycle, rows in sorted(by_cycle.items()):
        assert len(rows) == 80
        start = origin + min(row["startedMs"] for row in rows)
        end = origin + max(row["connectedMs"] for row in rows)
        assert math.isfinite(end) and start <= end
        # Use one nearby sample regardless of wave length. A long wave has
        # more chances for a large maximum, so comparing maxima is biased.
        nearest = min(samples, key=lambda s: abs(s["startMs"] - start))
        matched = abs(nearest["startMs"] - start) <= 40
        overlapping = [s for s in samples if s["startMs"] < end and s["startMs"] + s["connectMs"] > start]
        reset = sum(row["id"] in failures for row in rows)
        group = "reset" if reset else "slow_clean" if end - start >= 100 else "fast_clean"
        groups[group].append(dict(cycle=cycle, resets=reset, waveMs=end-start,
                                  nearbyMs=nearest["connectMs"] if matched else None,
                                  overlapping=len(overlapping),
                                  overlappingSlow=sum(s["connectMs"] >= 10 for s in overlapping)))
    assert sum(map(len, groups.values())) == len(trace["bursts"])
    summary = {}
    for key, rows in groups.items():
        summary[key] = dict(waves=len(rows), resets=sum(r["resets"] for r in rows),
                            waveMs=latency([r["waveMs"] for r in rows]),
                            nearbyMs=latency([r["nearbyMs"] for r in rows if r["nearbyMs"] is not None]),
                            withOverlap=sum(bool(r["overlapping"]) for r in rows),
                            withSlowOverlap=sum(bool(r["overlappingSlow"]) for r in rows))
    start = origin + min(row["startedMs"] for row in trace["connections"] if row["phase"] == "burst")
    end = origin + max(row["connectedMs"] for row in trace["connections"] if row["phase"] == "burst")
    windows = {
        "beforeNode": latency([s["connectMs"] for s in samples if s["startMs"] + s["connectMs"] < origin]),
        "duringBurstsAndBetween": latency([s["connectMs"] for s in samples if start <= s["startMs"] <= end]),
    }
    return dict(samples=len(samples), resets=evidence["fresh_resets"], probeMs=windows,
                summary=summary, waves=groups)


if __name__ == "__main__":
    if not __debug__:
        raise RuntimeError("Enable Python assertions")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("folder", type=Path)
    folder = parser.parse_args().folder
    trace = json.loads((folder / "native/trace.json").read_bytes())
    samples = [json.loads(line) for line in (folder / "probe.jsonl").read_text().splitlines()]
    print(json.dumps(compare(trace, samples), indent=2))
