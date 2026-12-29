#!/usr/bin/env python3
"""Independent verifier for the E03 recording-cost experiment.

It reads only raw JSON artifacts produced by the experiment, recomputes the
per-event cost model from the microbenchmark and event volume, recomputes the
measured prototype cost from alternating order-service runs, and checks that
the model is within 10% of the prototype and that the recorded decision agrees
with the raw numbers.

This file is also the experiment's failing control: on a clean checkout before
the experiment has run, `results/` is absent and verification fails.
"""
from __future__ import annotations

import json
import math
import statistics
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
RESULTS = HERE / "results"
REQUIRED_MODES = (
    "event32_batched",
    "event16_batched",
    "event32_release_each",
    "event32_plus_1024B",
    "copy_1024B_only",
)


def load(name: str) -> dict:
    path = RESULTS / name
    if not path.is_file():
        raise AssertionError(f"missing raw artifact {path.relative_to(HERE.parent.parent.parent)}")
    with path.open() as f:
        return json.load(f)


def finite_positive(value, label: str) -> float:
    if isinstance(value, bool) or not isinstance(value, (int, float)):
        raise AssertionError(f"{label} is not numeric: {value!r}")
    if not math.isfinite(value) or value <= 0:
        raise AssertionError(f"{label} must be finite and positive: {value!r}")
    return float(value)


def mean_sample(arm: dict) -> float:
    samples = arm.get("samples_ns")
    if not isinstance(samples, list) or not samples:
        raise AssertionError("arm has no raw samples_ns")
    if any(isinstance(x, bool) or not isinstance(x, int) or x <= 0 for x in samples):
        raise AssertionError("arm samples_ns contains non-positive/non-integer values")
    if arm.get("requests") != len(samples):
        raise AssertionError("requests does not match samples_ns length")
    return sum(samples) / len(samples)


def arm_rps(arm: dict) -> float:
    elapsed = finite_positive(arm.get("elapsed_ns"), "elapsed_ns")
    requests = arm.get("requests")
    if not isinstance(requests, int) or requests <= 0:
        raise AssertionError("requests must be a positive integer")
    reported = arm.get("rps")
    calculated = requests * 1e9 / elapsed
    if reported is None or abs(calculated - reported) / calculated > 1e-6:
        raise AssertionError(f"rps {reported!r} disagrees with requests/elapsed {calculated!r}")
    return calculated


def check_alternation(cell: dict) -> None:
    pairs = cell.get("pairs")
    if not isinstance(pairs, list) or len(pairs) < 30:
        raise AssertionError(f"cell c={cell.get('clients')} needs at least 30 alternating pairs")
    starts = {"default": 0, "prototype": 0}
    previous = None
    for index, pair in enumerate(pairs):
        order = pair.get("order")
        if order not in (["default", "prototype"], ["prototype", "default"]):
            raise AssertionError(f"pair {index} has invalid order {order!r}")
        if previous is not None and order == previous:
            raise AssertionError(f"pair {index} repeats order {order}")
        previous = order
        starts[order[0]] += 1
        for arm in ("default", "prototype"):
            if arm not in pair.get("arms", {}):
                raise AssertionError(f"pair {index} missing {arm} arm")
    if abs(starts["default"] - starts["prototype"]) > 1:
        raise AssertionError(f"unbalanced alternating orders: {starts}")


def main() -> int:
    per_event = load("per_event.json")
    results = per_event.get("results", {})
    for mode in REQUIRED_MODES:
        entry = results.get(mode)
        if not isinstance(entry, dict):
            raise AssertionError(f"per_event missing mode {mode}")
        finite_positive(entry.get("median_ns_per_op"), f"{mode}.median_ns_per_op")
        finite_positive(entry.get("mean_ns_per_op"), f"{mode}.mean_ns_per_op")
        raw = entry.get("raw_ns")
        if not isinstance(raw, list) or len(raw) != entry.get("trials") or len(raw) < 5:
            raise AssertionError(f"{mode} raw trials missing")
        if any(isinstance(x, bool) or not isinstance(x, int) or x <= 0 for x in raw):
            raise AssertionError(f"{mode} raw_ns has invalid values")
    c_event = finite_positive(results["event32_batched"]["median_ns_per_op"],
                              "cost per 32-byte event")
    c_byte = finite_positive(results["copy_1024B_only"]["median_ns_per_op"],
                             "cost per 1024-byte copy") / 1024.0

    stats = load("event_stats.json")
    capture = stats.get("capture", {})
    orders = capture.get("orders")
    if not isinstance(orders, int) or orders < 10:
        raise AssertionError("event_stats capture.orders must be >= 10")
    frames = capture.get("frames")
    if not isinstance(frames, int) or frames <= 0:
        raise AssertionError("event_stats capture.frames must be positive")
    capture_events_per_order = frames / orders
    capture_kinds = capture.get("kinds")
    if not isinstance(capture_kinds, dict) or not capture_kinds:
        raise AssertionError("event_stats capture.kinds missing")
    if sum(capture_kinds.values()) != frames:
        raise AssertionError("event_stats capture.kinds do not sum to frames")
    proto = stats.get("prototype", {})
    proto_events = proto.get("events")
    proto_orders = proto.get("orders")
    if not isinstance(proto_events, int) or proto_events <= 0:
        raise AssertionError("event_stats prototype.events must be positive")
    if not isinstance(proto_orders, int) or proto_orders <= 0:
        raise AssertionError("event_stats prototype.orders must be positive")
    payload_bytes = proto.get("payload_bytes")
    if not isinstance(payload_bytes, int) or payload_bytes < 0:
        raise AssertionError("event_stats prototype.payload_bytes missing")
    events_per_request = proto_events / proto_orders
    bytes_per_request = payload_bytes / proto_orders
    # The prototype's event boundary count must stay in the same range as the
    # independent SLMRUN02 capture; a large divergence means the prototype is
    # not measuring the order service's real event volume.
    ratio = (events_per_request / capture_events_per_order) if capture_events_per_order else 0.0
    if not (0.5 <= ratio <= 2.0):
        raise AssertionError(
            f"prototype event/request {events_per_request:.3f} differs too far from "
            f"capture {capture_events_per_order:.3f} (ratio {ratio:.3f})")

    runs = load("runs.json")
    build = runs.get("build", {})
    for key in ("commit", "compiler_sha256", "default_sha256", "prototype_sha256", "host", "mode"):
        if not build.get(key):
            raise AssertionError(f"runs.build missing {key}")
    mode = build.get("mode")
    cells = runs.get("cells")
    if not isinstance(cells, list) or not cells:
        raise AssertionError("runs.cells missing")
    by_clients = {cell.get("clients"): cell for cell in cells}
    if 1 not in by_clients:
        raise AssertionError("runs.cells must include clients=1")
    for cell in cells:
        check_alternation(cell)

    # Model predicted added service time per request.
    predicted_ns = events_per_request * c_event
    if mode == "bytes":
        predicted_ns += bytes_per_request * c_byte

    cell1 = by_clients[1]
    added = []
    base_means = []
    proto_means = []
    for pair in cell1["pairs"]:
        default = pair["arms"]["default"]
        prototype = pair["arms"]["prototype"]
        default_mean = mean_sample(default)
        prototype_mean = mean_sample(prototype)
        base_means.append(default_mean)
        proto_means.append(prototype_mean)
        added.append(prototype_mean - default_mean)
    measured_added = statistics.median(added)
    if measured_added <= 0:
        raise AssertionError(f"measured prototype added latency is not positive: {measured_added:.3f} ns")
    relative_error = abs(predicted_ns - measured_added) / measured_added
    within_10_percent = relative_error <= 0.10
    if not within_10_percent:
        raise AssertionError(
            f"cost model {predicted_ns:.3f} ns/request is {relative_error*100:.1f}% from "
            f"measured prototype {measured_added:.3f} ns/request (limit 10%)")

    # Throughput retention at every measured cell (median paired ratio).
    retention = {}
    for clients, cell in sorted(by_clients.items()):
        ratios = []
        for pair in cell["pairs"]:
            base = arm_rps(pair["arms"]["default"])
            rec = arm_rps(pair["arms"]["prototype"])
            ratios.append(rec / base)
        retention[str(clients)] = statistics.median(ratios)
    base_median = statistics.median(base_means)
    predicted_retention = base_median / (base_median + predicted_ns)
    min_retention = min(retention.values())

    decision = load("decision.json")
    expected_retained = min_retention
    if decision.get("model_ns_per_request") is None or \
            abs(decision["model_ns_per_request"] - predicted_ns) > 1e-6 * max(1.0, predicted_ns):
        raise AssertionError("decision.json model_ns_per_request disagrees with raw model")
    if decision.get("measured_ns_per_request") is None or \
            abs(decision["measured_ns_per_request"] - measured_added) > 1e-6 * max(1.0, measured_added):
        raise AssertionError("decision.json measured_ns_per_request disagrees with raw runs")
    if decision.get("relative_error") is None or \
            abs(decision["relative_error"] - relative_error) > 1e-9:
        raise AssertionError("decision.json relative_error disagrees with verification")
    if decision.get("events_per_request") is None or \
            abs(decision["events_per_request"] - events_per_request) > 1e-9:
        raise AssertionError("decision.json events_per_request disagrees with raw stats")
    if decision.get("retained_throughput") is None:
        raise AssertionError("decision.json missing retained_throughput")
    for key, value in retention.items():
        if abs(decision["retained_throughput"].get(key, -1) - value) > 1e-9:
            raise AssertionError(f"decision.json retained_throughput[{key}] disagrees")
    if decision.get("decision") not in ("yes", "no", "conditional"):
        raise AssertionError("decision.json decision must be yes, no or conditional")
    if not decision.get("fallback") or not decision.get("changes_orders"):
        raise AssertionError("decision.json must record fallback and changed later orders")

    print(json.dumps({
        "ok": True,
        "c_event_ns": c_event,
        "c_byte_ns": c_byte,
        "events_per_request": events_per_request,
        "bytes_per_request": bytes_per_request,
        "capture_events_per_order": capture_events_per_order,
        "prototype_event_ratio": ratio,
        "model_ns_per_request": predicted_ns,
        "measured_ns_per_request": measured_added,
        "relative_error": relative_error,
        "predicted_retention_c1": predicted_retention,
        "measured_retention": retention,
        "min_measured_retention": min_retention,
        "expected_98_percent": expected_retained >= 0.98,
        "decision": decision.get("decision"),
    }, indent=2, sort_keys=True))
    return 0


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except AssertionError as exc:
        print(f"E03 verification failed: {exc}", file=sys.stderr)
        raise SystemExit(1)
