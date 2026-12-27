"""Recompute scoped allocation deltas from the two independent workload contracts."""
from hashlib import sha256
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
METRICS = ("allocations", "allocated_bytes", "peak_live_bytes")
COUNTERS = (*METRICS, "live_start_bytes", "live_end_bytes")


def require(ok, message):
    if not ok:
        raise ValueError(message)


def windows(rows, ids):
    require([r["request_id"] for r in rows] == ids, "missing or reordered request windows")
    for row in rows:
        require(all(type(row[k]) is int and row[k] >= 0 for k in COUNTERS), "bad heap counter")
        start, end = row["live_start_bytes"], row["live_end_bytes"]
        require(max(start, end) <= row["peak_live_bytes"] <= start + row["allocated_bytes"],
                "impossible live byte count")
        require(row["allocations"] and row["allocated_bytes"], "unmeasured allocation window")


def evidence(data, compiler, service, path, ids):
    require(data["schema"] == f"slime-{service}-heap/1" and data["compiler_sha256"] == compiler
            and data["source_sha256"] == sha256((ROOT / path).read_bytes()).hexdigest(),
            "wrong heap schema, source or compiler")
    windows(data["baseline"], ids)
    return data["baseline"]


def dispatch(data, compiler):
    ids = ["reserve", "rival", "retry", "cancel", "repeat", "probe_invalid"]
    base = evidence(data, compiler, "dispatch", "apps/dispatch/server/dispatch.slime", ids)
    changed = data["additional_copy"]
    windows(changed, ids)
    # The candidate duplicates the response headers once, immediately before
    # encoding. The copy remains live through ResponseSent.
    length = len(b"Cache-Control: no-store\r\nAccess-Control-Allow-Origin: http://127.0.0.1:8790"
                 b"\r\nAccess-Control-Allow-Methods: GET, POST, OPTIONS"
                 b"\r\nAccess-Control-Allow-Headers: Content-Type")
    for old, new in zip(base, changed, strict=True):
        end = old["live_end_bytes"] + length
        require(new == dict(old, allocations=old["allocations"] + 1,
                            allocated_bytes=old["allocated_bytes"] + length,
                            live_end_bytes=end, peak_live_bytes=max(old["peak_live_bytes"], end)),
                "response header copy mismatch")


def shop(data, compiler):
    ids = ["A", "B", "A_retry", "probe_invalid"]
    base = evidence(data, compiler, "shop", "apps/slime_shop/server/main.slime", ids)
    require(len({r["live_start_bytes"] for r in base}) == 1, "Shop retained bytes between requests")
    limits = {k: max(row[k] for row in base) for k in METRICS}
    require(data["limits"] == limits, "incorrect Shop ceilings")
    # Frozen control sizes, independent of the producer's declared deltas.
    sizes = {"A_retry": (8191, list(range(11, 34))), "probe_invalid": (4093, list(range(37, 54)))}
    require(data["controls"].keys() == sizes.keys(), "incomplete Shop controls")
    for request, (temporary, held) in sizes.items():
        control = data["controls"][request]
        require(control["transient_bytes"] == temporary and control["held_lengths"] == held,
                "wrong Shop allocation sizes")
        rows = control["verified_rows"]
        windows(rows, ids)
        for old, new in zip(base, rows, strict=True):
            if old["request_id"] != request:
                require(new == old, "Shop allocation escaped its window")
                continue
            # Temporary copy is already freed when the held strings accumulate.
            end = old["live_end_bytes"]
            require(new == dict(old, allocations=old["allocations"] + 1 + len(held),
                                allocated_bytes=old["allocated_bytes"] + temporary + sum(held),
                                live_end_bytes=end + sum(held),
                                peak_live_bytes=max(old["peak_live_bytes"], end + temporary, end + sum(held)))
                    and all(new[k] > limits[k] for k in METRICS), "Shop controlled allocation mismatch")
