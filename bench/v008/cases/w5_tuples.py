"""Audit fresh W5 resets and prior client port use in one loopback trace."""

import argparse
import json
import math
from collections import Counter, defaultdict
from pathlib import Path
from statistics import median

from w5_peers import summarize


def latency(samples):
    if not samples:
        return None
    return {"count": len(samples), "min": min(samples), "median": median(samples), "max": max(samples)}


def prior_uses(trace, ports, failed):
    """No claim about a socket that never connected or an earlier service run."""
    assert type(trace["endpoint"]) is int and 0 < trace["endpoint"] <= 65535
    cycles = trace["cycles"]
    assert type(cycles) is int and cycles // 10 == len(trace["bursts"])
    partials = Counter()
    health = Counter()
    bursts = {}
    history = defaultdict(list)
    ids = set()
    for row in trace["connections"]:
        phase, cycle, key, port = (row[k] for k in ("phase", "cycle", "id", "localPort"))
        assert type(port) is int and 0 < port <= 65535
        assert type(cycle) is int and 0 <= cycle <= cycles
        start, end = row["startedMs"], row["connectedMs"]
        assert all(type(v) in (float, int) and math.isfinite(v) for v in [start, end]) and 0 <= start <= end
        if phase in {"health", "partial"}:
            assert key is None and cycle > 0 and cycle % 5 == 0
            (partials if phase == "partial" else health)[cycle] += 1
        else:
            assert phase in {"burst", "steady", "prewarm"} and (cycle == 0) == (phase == "prewarm")
            assert isinstance(key, str) and key.isdecimal() and key not in ids
            ids.add(key)
            if phase == "burst":
                assert cycle % 10 == 0 and ports[key] == port
                offset = int(key) - trace["bursts"][cycle // 10 - 1]["firstId"]
                assert 0 <= offset < 80
                bursts[key] = row
        history[port].append(row)
    assert partials == Counter({cycle: 8 for cycle in range(5, cycles + 1, 5)})
    assert health == Counter({cycle: 1 for cycle in partials})
    assert bursts.keys() == ports.keys()
    # A repeated port alone cannot identify which connection a server accepted.
    counts = {"reset": Counter(), "other": Counter()}
    for key, row in bursts.items():
        group = counts["reset" if key in failed else "other"]
        peers = [p for p in history[row["localPort"]] if p is not row]
        previous = [p for p in peers if p["connectedMs"] <= row["startedMs"]]
        group["connections"] += 1
        if not previous:
            group["no_prior_observation"] += 1
        for phase in {p["phase"] for p in previous}:
            group["prior_" + phase] += 1
        if any(p["startedMs"] < row["startedMs"] < p["connectedMs"] for p in peers):
            group["overlap"] += 1
    return counts


def analyze(trace):
    evidence = summarize(trace)
    ports = dict(trace["ports"])
    uses = Counter(ports.values())
    waves = trace["bursts"]
    positions = {str(w["firstId"] + i): (j, i) for j, w in enumerate(waves) for i in range(80)}
    failures = [r for r in trace["failures"] if r["key"] == "burst/ECONNRESET/fresh"]
    failed = {r["id"] for r in failures}
    affected = {positions[key][0] for key in failed}
    evidence.update(
        {
            "fresh_resets": len(failed),
            "reset_ports_seen_in_multiple_burst_requests": sum(uses[ports[k]] > 1 for k in failed),
            "zero_bytes_read": sum(r["bytesRead"] == 0 for r in failures),
            "reset_position_zero_based": latency([positions[key][1] for key in failed]),
            "reset_connect_ms": latency([r["connectMs"] for r in failures if r["connectMs"] is not None]),
            "wave_last_connect_ms": {
                key: latency([w["lastConnectMs"] for j, w in enumerate(waves) if (j in affected) == flag])
                for key, flag in [("with_reset", True), ("without_reset", False)]
            },
            "prior_client_connections": prior_uses(trace, ports, failed) if "connections" in trace else None,
        }
    )
    return evidence


if __name__ == "__main__":
    if not __debug__:
        raise RuntimeError("Enable Python assertions")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("trace", type=Path)
    args = parser.parse_args()
    print(json.dumps(analyze(json.loads(args.trace.read_bytes())), indent=2))
