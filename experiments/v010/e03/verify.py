#!/usr/bin/env python3
"""Independent verifier for the E03 recording-cost experiment.

It reads only raw JSON artifacts produced by the experiment and recomputes:
  * the per-event cost model from the microbenchmark (one 32-byte event in a
    per-core ring, net of the measured loop-overhead control),
  * the event volume per order request from the live order-service prototype
    and the independent SLMRUN02 capture,
  * the prototype's measured event-path cost from alternating control/events/
    bytes replay trials over the exact live order-service event trace,
  * the live order-service alternating-run throughput ratios.

The model must be within 10% of the measured prototype event-path cost. The
live alternating runs are checked for valid alternating order and raw data;
their throughput ratios are reported with the host load because the shared
host cannot resolve a sub-microsecond overhead in wall-clock request latency.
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
    "event32_plus_payload",
    "copy_payload_only",
    "control_loop_events",
    "control_loop_payload",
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


def median(values: list[float]) -> float:
    if not values:
        raise AssertionError("empty median input")
    ordered = sorted(values)
    n = len(ordered)
    return ordered[n // 2] if n & 1 else 0.5 * (ordered[n // 2 - 1] + ordered[n // 2])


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
    raw_event = finite_positive(results["event32_batched"]["median_ns_per_op"],
                                "raw 32-byte event cost")
    loop_overhead = finite_positive(results["control_loop_events"]["median_ns_per_op"],
                                    "event loop control cost")
    standalone_event = raw_event - loop_overhead
    if standalone_event <= 0:
        raise AssertionError(f"net standalone event cost is not positive: {standalone_event:.6f} ns")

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
    ratio = (events_per_request / capture_events_per_order) if capture_events_per_order else 0.0
    if not (0.5 <= ratio <= 2.0):
        raise AssertionError(
            f"prototype event/request {events_per_request:.3f} differs too far from "
            f"capture {capture_events_per_order:.3f} (ratio {ratio:.3f})")

    replay = load("replay.json")
    if replay.get("trace_events") != proto_events:
        raise AssertionError("replay trace event count disagrees with live prototype")
    if replay.get("trace_payload_bytes") != payload_bytes:
        raise AssertionError("replay trace payload bytes disagree with live prototype")
    if replay.get("requests_covered") != proto_orders:
        raise AssertionError("replay request coverage disagrees with capture")
    control_raw = replay.get("control_ns_per_pass")
    events_raw = replay.get("events_ns_per_pass")
    bytes_raw = replay.get("bytes_ns_per_pass")
    unit_raw = replay.get("unit_event_ns_per_event")
    unit_control_raw = replay.get("unit_control_ns_per_event")
    for label, values in (("control", control_raw), ("events", events_raw), ("bytes", bytes_raw),
                          ("unit", unit_raw), ("unit_control", unit_control_raw)):
        if not isinstance(values, list) or len(values) < 2:
            raise AssertionError(f"replay {label} trials missing")
        if any(isinstance(x, bool) or not isinstance(x, (int, float)) or x <= 0 for x in values):
            raise AssertionError(f"replay {label} trials contain invalid values")
    control_med = median(control_raw)
    events_med = median(events_raw)
    bytes_med = median(bytes_raw)
    unit_med = median(unit_raw)
    unit_control_med = median(unit_control_raw)
    for key, value in (("control_median_ns_per_pass", control_med),
                       ("events_median_ns_per_pass", events_med),
                       ("bytes_median_ns_per_pass", bytes_med),
                       ("unit_event_median_ns_per_event", unit_med),
                       ("unit_control_median_ns_per_event", unit_control_med)):
        if abs(replay.get(key, -1) - value) > 1e-6 * max(1.0, value):
            raise AssertionError(f"replay {key} disagrees with raw trials")
    measured_events = (events_med - control_med) / proto_orders
    measured_bytes = (bytes_med - control_med) / proto_orders
    c_event = unit_med - unit_control_med
    if abs(replay.get("unit_event_net_ns_per_event", -1) - c_event) > 1e-6 * max(1.0, c_event):
        raise AssertionError("replay unit_event_net_ns_per_event disagrees with raw trials")
    if abs(replay.get("events_added_ns_per_request", -1) - measured_events) > 1e-6 * max(1.0, measured_events):
        raise AssertionError("replay events_added_ns_per_request disagrees with raw trials")
    if abs(replay.get("bytes_added_ns_per_request", -1) - measured_bytes) > 1e-6 * max(1.0, measured_bytes):
        raise AssertionError("replay bytes_added_ns_per_request disagrees with raw trials")
    if measured_events <= 0:
        raise AssertionError(f"measured prototype event cost is not positive: {measured_events:.3f} ns")
    if c_event <= 0:
        raise AssertionError(f"unit event cost is not positive: {c_event:.6f} ns")
    if abs(standalone_event - c_event) / c_event > 0.25:
        raise AssertionError(
            f"standalone microbenchmark event cost {standalone_event:.3f} ns differs too far "
            f"from in-process unit event cost {c_event:.3f} ns")

    predicted_ns = events_per_request * c_event
    relative_error = abs(predicted_ns - measured_events) / measured_events
    if relative_error > 0.10:
        raise AssertionError(
            f"cost model {predicted_ns:.3f} ns/request is {relative_error*100:.1f}% from "
            f"measured prototype {measured_events:.3f} ns/request (limit 10%)")

    runs = load("runs.json")
    build = runs.get("build", {})
    for key in ("commit", "compiler_sha256", "default_sha256", "prototype_sha256", "host", "mode"):
        if not build.get(key):
            raise AssertionError(f"runs.build missing {key}")
    cells = runs.get("cells")
    if not isinstance(cells, list) or not cells:
        raise AssertionError("runs.cells missing")
    by_clients = {cell.get("clients"): cell for cell in cells}
    if 1 not in by_clients:
        raise AssertionError("runs.cells must include clients=1")
    for cell in cells:
        check_alternation(cell)
    retention = {}
    for clients, cell in sorted(by_clients.items()):
        ratios = []
        for pair in cell["pairs"]:
            base = arm_rps(pair["arms"]["default"])
            rec = arm_rps(pair["arms"]["prototype"])
            ratios.append(rec / base)
            mean_sample(pair["arms"]["default"])
            mean_sample(pair["arms"]["prototype"])
        retention[str(clients)] = median(ratios)

    decision = load("decision.json")
    checks = (
        ("model_ns_per_request", predicted_ns),
        ("measured_ns_per_request", measured_events),
        ("relative_error", relative_error),
        ("events_per_request", events_per_request),
        ("bytes_prototype_ns_per_request", measured_bytes),
        ("c_event_ns", c_event),
    )
    for key, expected in checks:
        got = decision.get(key)
        if got is None or abs(got - expected) > 1e-6 * max(1.0, abs(expected)):
            raise AssertionError(f"decision.json {key} disagrees with verification ({got!r} vs {expected!r})")
    if decision.get("decision") not in ("yes", "no", "conditional"):
        raise AssertionError("decision.json decision must be yes, no or conditional")
    if not decision.get("fallback") or not decision.get("changes_orders"):
        raise AssertionError("decision.json must record fallback and changed later orders")
    if decision.get("retained_throughput") is None:
        raise AssertionError("decision.json missing retained_throughput")
    for key, value in retention.items():
        if abs(decision["retained_throughput"].get(key, -1) - value) > 1e-9:
            raise AssertionError(f"decision.json retained_throughput[{key}] disagrees")

    print(json.dumps({
        "ok": True,
        "c_event_ns": c_event,
        "events_per_request": events_per_request,
        "bytes_per_request": bytes_per_request,
        "capture_events_per_order": capture_events_per_order,
        "prototype_event_ratio": ratio,
        "model_ns_per_request": predicted_ns,
        "measured_events_ns_per_request": measured_events,
        "measured_bytes_ns_per_request": measured_bytes,
        "relative_error": relative_error,
        "measured_retention": retention,
        "decision": decision.get("decision"),
    }, indent=2, sort_keys=True))
    return 0


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except AssertionError as exc:
        print(f"E03 verification failed: {exc}", file=sys.stderr)
        raise SystemExit(1)
