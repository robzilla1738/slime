"""Reconstruct Dispatch's adapter ABI independently of the measured JavaScript."""
import hashlib
import json
import math
import struct


def same(a, b):
    # Python equality alone would accept true for a buffer ID of 1.
    return json.dumps(a, sort_keys=True, allow_nan=False) == json.dumps(b, sort_keys=True, allow_nan=False)


def wasm_ops(n, cold):
    """Host is 0. Score and pairwise minimum use separate private Wasm memories."""
    ops = []
    for memory, width in [(1, 28), (2, 24)]:
        limit = (1 << 20) // width
        count = n if memory == 1 else n // 2
        if cold and count:
            first = min(count, limit) * width + (16 if memory == 1 else 0)
            ops.append(["grow", memory, math.ceil(first / 65536) * 65536])
        while count:
            for start in range(0, count, limit):
                size = min(count - start, limit)
                inputs = (20 * size, 16) if memory == 1 else (8 * size, 8 * size)
                ops.extend(["copy", 0, memory, length] for length in inputs)
                ops.append(["copy", memory, 0, 8 * size])
            if memory == 1:
                break
            if n % 2:
                ops.append(["copy", 0, 0, 8])
            n = (n + 1) // 2
            count = n // 2
    return ops


def gpu_layout(n):
    # Storage and copy flags, uniform query, mapped readback and count.
    layout = [(20*n, 136, False), (16, 72, False), (8, 9, False),
              (8*n, 132, False), (4, 64, True)]
    while n > 1:
        n = (n + 127) // 128
        layout.append((8*n, 132, False))
    return [["alloc", i, *entry] for i, entry in enumerate(layout, 1)]


def gpu_ops(points, row, cold):
    n = len(points)
    layout = gpu_layout(n)
    ops = []
    if cold:
        packed = hashlib.sha256()
        for p in points:
            packed.update(struct.pack("<5I", p["id"], p["x"], p["y"], p["capacity"], p["closed"]))
        count = hashlib.sha256(struct.pack("<I", n)).hexdigest()
        ops.extend([["device"], *layout[:5], ["init", 5, 0, 4], ["unmapInit", 5, count],
                    *layout[5:], ["write", 1, 0, 20*n, packed.hexdigest()]])
    q = row["query"]
    query = hashlib.sha256(struct.pack("<4I", q["x"], q["y"], q["radius"]**2, 0)).hexdigest()
    rank = (0xffffffff, 0) if row["id"] is None else (row["distance_squared"], row["id"])
    final = len(layout) if n > 1 else 4
    ops.extend([["write", 2, 0, 16, query], ["copy", final, 0, 3, 0, 8], ["submit", 1],
                ["map", 3, 1, 0, 8], ["read", 3, 0, 8, list(struct.pack("<2I", *rank))],
                ["unmap", 3]])
    return ops


def summarize(trace, gpu):
    """Report only complete traces whose operations matched the independent plan."""
    first = trace["rows"][0]["operations"]
    resident = trace["rows"][1]["operations"]
    if gpu:
        return dict(queries=len(trace["rows"]),
                    peak_gpu_buffer_bytes=sum(op[2] for op in first if op[0] == "alloc"),
                    first_upload_bytes=sum(op[3] for op in first if op[0] in ("write", "init")),
                    resident_upload_bytes=sum(op[3] for op in resident if op[0] == "write"),
                    device_copy_bytes_per_query=sum(op[5] for op in resident if op[0] == "copy"),
                    mapped_readback_bytes_per_query=sum(op[3] for op in resident if op[0] == "read"))
    return dict(queries=len(trace["rows"]),
                wasm_growth_bytes=sum(op[2] for op in first if op[0] == "grow"),
                typed_array_copy_bytes_per_query=sum(op[3] for op in resident if op[0] == "copy"))


def check_adapter(trace, evidence, profile, missing, failures):
    adapters = trace.get("adapters")
    vendor, architecture = evidence.get("vendor"), evidence.get("architecture")
    if not adapters or not all(isinstance(s, str) and s.strip() for s in (vendor, architecture)):
        missing.add("adapter identity")
        return
    if (not same(adapters, [dict(vendor=vendor, architecture=architecture, isFallbackAdapter=False)])
            or any(name in (vendor + architecture).lower() for name in ("swiftshader", "llvmpipe", "software"))
            or (profile == "apple-m5-max" and vendor != "apple")):
        failures.append("fallback adapter or mismatched identity")


def audit(config, evidence, points, report):
    """Require all cold and warm observations, then check a separate untimed replay."""
    failures = report["failures"]
    missing = set(report["missing"])
    if config["backend"] not in ("cpu", "gpu"):
        raise ValueError("unsupported Dispatch backend")
    gpu = config["backend"] == "gpu"
    samples = evidence["samples"]
    if len(samples) < 16:
        raise ValueError("incomplete query cycle")
    warmup = evidence.get("warmup")
    if warmup is None:
        missing.add("warmup")
        warmup = []
    elif not isinstance(warmup, list) or len(warmup) != 16:
        raise ValueError("expected 16 warmup rows")
    if not evidence.get("first"):
        missing.add("first")
    elif warmup and not same(evidence["first"], warmup[0]):
        failures.append("inconsistent first query")
    prepare = evidence.get("prepare_ms")
    if prepare is None:
        missing.add("prepare_ms")
    elif type(prepare) not in (int, float) or not math.isfinite(prepare) or prepare < 0:
        raise ValueError("invalid preparation time")
    # Reuse the independently checked timed answers. Each warmup and replay
    # must agree with the corresponding slot, including no-match sentinel.
    def check_answer(row, slot, label):
        if type(row) is not dict:
            raise ValueError(f"invalid {label} row")
        for name in ("query", "backend", "id", "distance_squared"):
            if name not in row or name not in samples[slot]:
                missing.add(name)
            elif not same(row[name], samples[slot][name]):
                failures.append(f"{label} {slot} inconsistent {name}")

    for i, row in enumerate(warmup):
        check_answer(row, i, "warmup")
        if not same(row["sequence"], i - 16):
            raise ValueError("warmup order")
    for i, row in enumerate(warmup + samples, -len(warmup)):
        elapsed = row.get("elapsed_ms")
        if elapsed is None:
            missing.add("elapsed_ms")
        elif type(elapsed) not in (int, float) or not math.isfinite(elapsed) or elapsed <= 0:
            raise ValueError("invalid duration")
        upload = (16 + (20*len(points) + 4 if i == -16 else 0)) if gpu else 0
        for name, expected in (("upload_bytes", upload), ("result_readback_bytes", 8 if gpu else 0)):
            if row.get(name) is None:
                missing.add(name)
            elif not same(row[name], expected):
                failures.append(f"sample {i} inconsistent {name}")

    trace = evidence.get("resources")
    if trace is None:
        missing.add("resources")
    else:
        if type(trace) is not dict or trace["schema"] != "dispatch-query-trace-v1":
            raise ValueError("unsupported resource trace")
        if type(trace["rows"]) is not list or len(trace["rows"]) != 16:
            raise ValueError("incomplete resource replay")
        teardown = []
        if gpu:
            check_adapter(trace, evidence, config["profile"], missing, failures)
            layout = gpu_layout(len(points))
            teardown = [["free", 5]] + [["free", op[1]] for op in layout if op[1] != 5] + [["destroyDevice"]]
        if trace.get("teardown") is None:
            missing.add("teardown")
        elif not same(trace["teardown"], teardown):
            failures.append("unexpected adapter teardown")
        for i, row in enumerate(trace["rows"]):
            check_answer(row, i, "resource replay")
            if row.get("operations") is None:
                missing.add("operations")
                continue
            if gpu and (failures or "distance_squared" not in samples[i]):
                continue
            ops = gpu_ops(points, samples[i], i == 0) if gpu else wasm_ops(len(points), i == 0)
            if not same(row["operations"], ops):
                failures.append(f"resource replay {i} unexpected operations")
        if not failures and not missing:
            report["untimed_replay"] = summarize(trace, gpu)
    report["missing"] = sorted(missing)
    report["verdict"] = "fail" if failures else "inconclusive" if missing else "pass"
