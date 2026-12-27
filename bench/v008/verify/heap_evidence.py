"""Recompute scoped allocation and owned HTTP field copy deltas."""
from hashlib import sha256
import json
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
METRICS = ("allocations", "allocated_bytes", "peak_live_bytes", "peak_new_live_bytes", "new_live_end_bytes")
COUNTERS = (*METRICS, "live_start_bytes", "live_end_bytes")


def require(ok, message):
    if not ok:
        raise ValueError(message)


def windows(rows, ids):
    require([r["request_id"] for r in rows] == ids, "missing or reordered request windows")
    for row in rows:
        require(all(type(row.get(k)) is int and row[k] >= 0 for k in COUNTERS), "bad heap counter")
        start, end = row["live_start_bytes"], row["live_end_bytes"]
        require(max(start, end) <= row["peak_live_bytes"] <= start + row["allocated_bytes"],
                "impossible live byte count")
        require(row["allocations"] and row["allocated_bytes"], "unmeasured allocation window")
        # Old bytes surviving to the end must have remained live throughout.
        # All new bytes at either peak must fit alongside those survivors.
        new_peak, new_end = row["peak_new_live_bytes"], row["new_live_end_bytes"]
        require(0 <= end - new_end <= start and new_end <= new_peak
                and 0 < new_peak <= row["allocated_bytes"]
                and end - new_end + new_peak <= row["peak_live_bytes"] <= start + new_peak,
                "impossible lifetime for allocations born in the request")


def evidence(data, compiler, service, path, ids):
    require(data["schema"] == f"slime-{service}-heap/1" and data["compiler_sha256"] == compiler
            and data["source_sha256"] == sha256((ROOT / path).read_bytes()).hexdigest(),
            "wrong heap schema, source or compiler")
    windows(data["baseline"], ids)
    return data["baseline"]


def dispatch(data, compiler):
    ids = ["reserve", "rival", "retry", "cancel", "repeat", "probe_invalid"]
    base = evidence(data, compiler, "dispatch", "apps/dispatch/server/dispatch.slime", ids)
    # Reconstruct the native replay request fields independently. The five
    # digit ephemeral port contributes five bytes, HTTP separators contribute
    # none, and every nonempty owned span is a separate copy.
    control = data["http_copies"]
    expected = []
    for name in ids:
        if name in ("reserve", "rival", "retry"):
            path = "/reserve"
            body = json.dumps(dict(id=2 if name == "rival" else 1, point=7, version=0, x=10, y=10, radius=1))
        else:
            path = "/cancel"
            body = "{}" if name == "probe_invalid" else '{"id": 1}'
        fields = ["POST", path, body, "Host", "127.0.0.1:12345", "X-Request-Id", name, "Content-Type",
                  "application/json", "Content-Length", str(len(body)), "Connection", "close"]
        expected.append((name, len(fields), sum(map(len, fields))))
    require(control["ceiling"] == max(size for _, _, size in expected), "wrong HTTP copy ceiling")
    for key, factor in (("baseline", 1), ("repeated", 2)):
        report = control[key]
        require(report["complete"] is True and report["gap"] is None
                and report["scope"] == "native_process_http_parse_owned_fields_request_start_through_response_sent",
                "invalid HTTP copy coverage")
        for row, (name, count, size) in zip(report["requests"], expected, strict=True):
            require(type(row["operations"]) is int and type(row["bytes"]) is int
                    and row == dict(request_id=name, operations=count * factor, bytes=size * factor),
                    f"wrong HTTP field copies at {key}/{name}")
    changed = data["additional_copy"]
    windows(changed, ids)
    # The candidate duplicates the response headers once, immediately before
    # encoding. The copy remains live through ResponseSent.
    length = len(b"Cache-Control: no-store\r\nAccess-Control-Allow-Origin: http://127.0.0.1:8790"
                 b"\r\nAccess-Control-Allow-Methods: GET, POST, OPTIONS"
                 b"\r\nAccess-Control-Allow-Headers: Content-Type")
    for old, new in zip(base, changed, strict=True):
        end = old["live_end_bytes"] + length
        new_end = old["new_live_end_bytes"] + length
        require(new == dict(old, allocations=old["allocations"] + 1,
                            allocated_bytes=old["allocated_bytes"] + length,
                            live_end_bytes=end, peak_live_bytes=max(old["peak_live_bytes"], end),
                            new_live_end_bytes=new_end,
                            peak_new_live_bytes=max(old["peak_new_live_bytes"], new_end)),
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
            new_end = old["new_live_end_bytes"]
            require(new == dict(old, allocations=old["allocations"] + 1 + len(held),
                                allocated_bytes=old["allocated_bytes"] + temporary + sum(held),
                                live_end_bytes=end + sum(held),
                                new_live_end_bytes=new_end + sum(held),
                                peak_new_live_bytes=max(old["peak_new_live_bytes"],
                                                        new_end + temporary, new_end + sum(held)),
                                peak_live_bytes=max(old["peak_live_bytes"], end + temporary, end + sum(held)))
                    and all(new[k] > limits[k] for k in METRICS), "Shop controlled allocation mismatch")
