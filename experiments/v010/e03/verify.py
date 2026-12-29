#!/usr/bin/env python3
"""Independent verifier for the E03 recording-cost experiment.

It reads only raw JSON artifacts produced by the experiment and recomputes:
  * every cached microbenchmark median/mean/p10/p90 from raw_ns trials,
  * the event volume per order request from the live order-service prototype
    and the independent SLMRUN02 capture,
  * the prototype's measured event-path cost from alternating control/events/
    bytes replay trials over the exact live order-service event trace,
  * every cached arm mean/median/p99 and throughput from raw samples_ns,
  * the live order-service alternating-run throughput ratios,
  * build identity (commit, compiler, default, recording and prototype hashes)
    across every artifact and the decision,
  * the full required cell set (1:32:300 and 4:64:500) and decision keys.

The cost model uses the in-process unit-event measurement from replay.json
(one 32-byte event in the same 4 MiB per-core ring, net of its loop control)
multiplied by events/request. The standalone per_event.json microbenchmark is
recomputed from raw_ns and cross-checked against that unit-event cost. The
model must be within 10% of the measured prototype event-path cost.
"""
from __future__ import annotations

import json
import math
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
    "event32_copy_empty",
    "control_loop_events",
    "control_loop_payload",
)
EXPECTED_CELLS = {1: (32, 300), 4: (64, 500)}
EXPECTED_PAIRS = 30
EXPECTED_RING_BYTES = 4 * 1024 * 1024
EXPECTED_OPS = {
    "event32_batched": 8_000_000,
    "event16_batched": 8_000_000,
    "event32_release_each": 8_000_000,
    "event32_plus_payload": 1_000_000,
    "copy_payload_only": 1_000_000,
    "event32_copy_empty": 8_000_000,
    "control_loop_events": 8_000_000,
    "control_loop_payload": 1_000_000,
}


def require(condition: bool, message: str) -> None:
    if not condition:
        raise AssertionError(message)


def load(name: str) -> dict:
    path = RESULTS / name
    if not path.is_file():
        raise AssertionError(f"missing raw artifact {path.relative_to(HERE.parent.parent.parent)}")
    with path.open() as f:
        value = json.load(f)
    require(isinstance(value, dict), f"{name} must be a JSON object")
    return value


def finite_positive(value, label: str) -> float:
    require(not isinstance(value, bool) and isinstance(value, (int, float)),
            f"{label} is not numeric: {value!r}")
    require(math.isfinite(value) and value > 0, f"{label} must be finite and positive: {value!r}")
    return float(value)


def finite_nonnegative(value, label: str) -> float:
    require(not isinstance(value, bool) and isinstance(value, (int, float)),
            f"{label} is not numeric: {value!r}")
    require(math.isfinite(value) and value >= 0, f"{label} must be finite and non-negative: {value!r}")
    return float(value)


def positive_int(value, label: str) -> int:
    require(not isinstance(value, bool) and isinstance(value, int) and value > 0,
            f"{label} must be a positive integer: {value!r}")
    return value


def nonnegative_int(value, label: str) -> int:
    require(not isinstance(value, bool) and isinstance(value, int) and value >= 0,
            f"{label} must be a non-negative integer: {value!r}")
    return value


def hex_string(value, length: int, label: str) -> str:
    require(isinstance(value, str) and len(value) == length
            and all(c in "0123456789abcdefABCDEF" for c in value),
            f"{label} must be a {length}-character hex string: {value!r}")
    return value.lower()


def close(got, expected, label: str, rel: float = 1e-6, abs_tol: float = 1e-6) -> None:
    require(not isinstance(got, bool) and isinstance(got, (int, float)),
            f"{label} is not numeric: {got!r}")
    require(math.isfinite(got), f"{label} is not finite: {got!r}")
    require(abs(got - expected) <= max(abs_tol, rel * max(1.0, abs(expected))),
            f"{label} disagrees with recomputed value: {got!r} vs {expected!r}")


def median(values: list[float]) -> float:
    require(bool(values), "empty median input")
    ordered = sorted(values)
    n = len(ordered)
    return ordered[n // 2] if n & 1 else 0.5 * (ordered[n // 2 - 1] + ordered[n // 2])


def recompute_per_event(entry: dict, label: str) -> dict:
    ops = positive_int(entry.get("ops"), f"{label}.ops")
    trials = positive_int(entry.get("trials"), f"{label}.trials")
    require(trials >= 5, f"{label}.trials must be >= 5")
    raw = entry.get("raw_ns")
    require(isinstance(raw, list) and len(raw) == trials, f"{label}.raw_ns length must equal trials")
    require(all(not isinstance(x, bool) and isinstance(x, int) and x > 0 for x in raw),
            f"{label}.raw_ns must contain positive integers")
    ordered = sorted(raw)
    expected = {
        "median_ns_per_op": ordered[trials // 2] / ops,
        "mean_ns_per_op": (sum(raw) / trials) / ops,
        "p10_ns_per_op": ordered[1] / ops,
        "p90_ns_per_op": ordered[trials - 2] / ops,
    }
    for key, value in expected.items():
        finite_positive(entry.get(key), f"{label}.{key}")
        close(entry[key], value, f"{label}.{key}", rel=1e-6, abs_tol=1e-5)
    return expected


def recompute_arm(arm: dict, label: str, expected_requests: int) -> float:
    require(isinstance(arm, dict), f"{label} must be an object")
    requests = positive_int(arm.get("requests"), f"{label}.requests")
    require(requests == expected_requests,
            f"{label}.requests {requests} != cell measured {expected_requests}")
    samples = arm.get("samples_ns")
    require(isinstance(samples, list) and len(samples) == requests,
            f"{label}.samples_ns length must equal requests")
    require(all(not isinstance(x, bool) and isinstance(x, int) and x > 0 for x in samples),
            f"{label}.samples_ns must contain positive integers")
    ordered = sorted(samples)
    mean = sum(samples) / len(samples)
    median_value = ordered[len(ordered) // 2]
    p99_idx = ((99 * requests + 99) // 100) - 1
    require(0 <= p99_idx < len(ordered), f"{label} p99 index out of range")
    p99 = ordered[p99_idx]
    finite_positive(arm.get("mean_ns"), f"{label}.mean_ns")
    finite_positive(arm.get("median_ns"), f"{label}.median_ns")
    finite_positive(arm.get("p99_ns"), f"{label}.p99_ns")
    close(arm["mean_ns"], mean, f"{label}.mean_ns", rel=1e-6, abs_tol=1e-6)
    close(arm["median_ns"], median_value, f"{label}.median_ns", rel=1e-6, abs_tol=1e-6)
    close(arm["p99_ns"], p99, f"{label}.p99_ns", rel=1e-6, abs_tol=1e-6)
    elapsed = finite_positive(arm.get("elapsed_ns"), f"{label}.elapsed_ns")
    rps = finite_positive(arm.get("rps"), f"{label}.rps")
    close(rps, requests * 1e9 / elapsed, f"{label}.rps", rel=1e-6, abs_tol=1e-6)
    positive_int(arm.get("service_cpu_ns"), f"{label}.service_cpu_ns")
    return rps


def check_alternation(cell: dict, label: str) -> None:
    pairs = cell.get("pairs")
    require(isinstance(pairs, list) and len(pairs) >= EXPECTED_PAIRS,
            f"{label} needs at least {EXPECTED_PAIRS} alternating pairs")
    starts = {"default": 0, "prototype": 0}
    previous = None
    for index, pair in enumerate(pairs):
        require(isinstance(pair, dict), f"{label} pair {index} must be an object")
        require(pair.get("pair") == index + 1, f"{label} pair {index} has wrong pair number")
        order = pair.get("order")
        require(order in (["default", "prototype"], ["prototype", "default"]),
                f"{label} pair {index} has invalid order {order!r}")
        require(previous is None or order != previous,
                f"{label} pair {index} repeats order {order}")
        previous = order
        starts[order[0]] += 1
        arms = pair.get("arms")
        require(isinstance(arms, dict) and set(arms) == {"default", "prototype"},
                f"{label} pair {index} must contain exactly default and prototype arms")
    require(abs(starts["default"] - starts["prototype"]) <= 1,
            f"{label} unbalanced alternating orders: {starts}")


def main() -> int:
    per_event = load("per_event.json")
    require(per_event.get("ring_bytes") == EXPECTED_RING_BYTES,
            f"per_event.ring_bytes must be {EXPECTED_RING_BYTES}")
    require(per_event.get("event_words") == 4, "per_event.event_words must be 4")
    require(per_event.get("publish_every") == 64, "per_event.publish_every must be 64")
    require(per_event.get("payload_bytes") == 1024, "per_event.payload_bytes must be 1024")
    per_event_build = per_event.get("build")
    require(isinstance(per_event_build, dict), "per_event.build missing")
    per_event_commit = hex_string(per_event_build.get("commit"), 40, "per_event.build.commit")
    per_event_compiler = hex_string(per_event_build.get("compiler_sha256"), 64,
                                    "per_event.build.compiler_sha256")
    require(isinstance(per_event_build.get("host"), str) and per_event_build["host"],
            "per_event.build.host missing")
    results = per_event.get("results")
    require(isinstance(results, dict), "per_event.results missing")
    recomputed = {}
    for mode in REQUIRED_MODES:
        entry = results.get(mode)
        require(isinstance(entry, dict), f"per_event missing mode {mode}")
        require(entry.get("ops") == EXPECTED_OPS[mode],
                f"per_event.{mode}.ops must be {EXPECTED_OPS[mode]}")
        recomputed[mode] = recompute_per_event(entry, f"per_event.{mode}")
    standalone_event = (recomputed["event32_batched"]["median_ns_per_op"]
                        - recomputed["control_loop_events"]["median_ns_per_op"])
    require(standalone_event > 0,
            f"net standalone event cost is not positive: {standalone_event:.6f} ns")

    stats = load("event_stats.json")
    stats_build = stats.get("build")
    require(isinstance(stats_build, dict), "event_stats.build missing")
    stats_commit = hex_string(stats_build.get("commit"), 40, "event_stats.build.commit")
    stats_compiler = hex_string(stats_build.get("compiler_sha256"), 64,
                                "event_stats.build.compiler_sha256")
    stats_proto_sha = hex_string(stats_build.get("prototype_sha256"), 64,
                                 "event_stats.build.prototype_sha256")
    stats_record_sha = hex_string(stats_build.get("record_sha256"), 64,
                                  "event_stats.build.record_sha256")
    capture = stats.get("capture")
    require(isinstance(capture, dict), "event_stats.capture missing")
    orders = positive_int(capture.get("orders"), "event_stats.capture.orders")
    require(orders >= 10, "event_stats.capture.orders must be >= 10")
    frames = positive_int(capture.get("frames"), "event_stats.capture.frames")
    capture_events_per_order = frames / orders
    close(capture.get("events_per_order"), capture_events_per_order,
          "event_stats.capture.events_per_order", rel=1e-9, abs_tol=1e-9)
    capture_kinds = capture.get("kinds")
    require(isinstance(capture_kinds, dict) and capture_kinds,
            "event_stats.capture.kinds missing")
    require(all(positive_int(v, f"event_stats.capture.kinds[{k}]") for k, v in capture_kinds.items()),
            "event_stats.capture.kinds must contain positive integers")
    require(sum(capture_kinds.values()) == frames,
            "event_stats.capture.kinds do not sum to frames")
    positive_int(capture.get("bytes"), "event_stats.capture.bytes")
    hex_string(capture.get("sha256"), 64, "event_stats.capture.sha256")
    header = capture.get("header")
    require(isinstance(header, dict), "event_stats.capture.header missing")
    require(header.get("complete") is True, "capture header must be complete")
    require(header.get("dropped_events") == 0, "capture header dropped_events must be 0")
    require(header.get("dropped_bytes") == 0, "capture header dropped_bytes must be 0")
    require(header.get("excluded_requests") == 0, "capture header excluded_requests must be 0")
    proto = stats.get("prototype")
    require(isinstance(proto, dict), "event_stats.prototype missing")
    proto_orders = positive_int(proto.get("orders"), "event_stats.prototype.orders")
    require(proto_orders == orders, "event_stats.prototype.orders must equal capture.orders")
    proto_events = positive_int(proto.get("events"), "event_stats.prototype.events")
    payload_bytes = nonnegative_int(proto.get("payload_bytes"), "event_stats.prototype.payload_bytes")
    ring_bytes = nonnegative_int(proto.get("ring_bytes"), "event_stats.prototype.ring_bytes")
    threads = positive_int(proto.get("threads"), "event_stats.prototype.threads")
    events_per_request = proto_events / proto_orders
    bytes_per_request = payload_bytes / proto_orders
    close(proto.get("events_per_order"), events_per_request,
          "event_stats.prototype.events_per_order", rel=1e-9, abs_tol=1e-9)
    close(proto.get("payload_bytes_per_order"), bytes_per_request,
          "event_stats.prototype.payload_bytes_per_order", rel=1e-9, abs_tol=1e-9)
    proto_kinds = proto.get("kinds")
    require(isinstance(proto_kinds, dict) and proto_kinds, "event_stats.prototype.kinds missing")
    require(all(positive_int(v, f"event_stats.prototype.kinds[{k}]") for k, v in proto_kinds.items()),
            "event_stats.prototype.kinds must contain positive integers")
    require(sum(proto_kinds.values()) == proto_events,
            "event_stats.prototype.kinds do not sum to events")
    summary = proto.get("summary")
    require(isinstance(summary, dict), "event_stats.prototype.summary missing")
    require(summary.get("events") == proto_events, "prototype summary events mismatch")
    require(summary.get("payload_bytes") == payload_bytes, "prototype summary payload_bytes mismatch")
    require(summary.get("ring_bytes") == ring_bytes, "prototype summary ring_bytes mismatch")
    require(summary.get("threads") == threads, "prototype summary threads mismatch")
    require(summary.get("kinds") == proto_kinds, "prototype summary kinds mismatch")
    require(summary.get("failed") == 0, "prototype summary failed must be 0")
    require(summary.get("dropped") == 0, "prototype summary dropped must be 0")
    require(summary.get("mode") == "bytes", "prototype summary mode must be bytes")
    ratio = events_per_request / capture_events_per_order
    require(0.5 <= ratio <= 2.0,
            f"prototype event/request {events_per_request:.3f} differs too far from "
            f"capture {capture_events_per_order:.3f} (ratio {ratio:.3f})")

    replay = load("replay.json")
    replay_build = replay.get("build")
    require(isinstance(replay_build, dict), "replay.build missing")
    replay_commit = hex_string(replay_build.get("commit"), 40, "replay.build.commit")
    replay_compiler = hex_string(replay_build.get("compiler_sha256"), 64,
                                 "replay.build.compiler_sha256")
    replay_proto_sha = hex_string(replay_build.get("prototype_sha256"), 64,
                                  "replay.build.prototype_sha256")
    hex_string(replay.get("trace_sha256"), 64, "replay.trace_sha256")
    require(replay.get("trace_events") == proto_events,
            "replay trace event count disagrees with live prototype")
    require(replay.get("trace_payload_bytes") == payload_bytes,
            "replay trace payload bytes disagree with live prototype")
    require(replay.get("requests_covered") == proto_orders,
            "replay request coverage disagrees with capture")
    positive_int(replay.get("passes"), "replay.passes")
    trials = positive_int(replay.get("trials"), "replay.trials")
    control_raw = replay.get("control_ns_per_pass")
    events_raw = replay.get("events_ns_per_pass")
    bytes_raw = replay.get("bytes_ns_per_pass")
    unit_raw = replay.get("unit_event_ns_per_event")
    unit_control_raw = replay.get("unit_control_ns_per_event")
    for label, values, count_key in (
        ("control", control_raw, "control_trials"),
        ("events", events_raw, "events_trials"),
        ("bytes", bytes_raw, "bytes_trials"),
        ("unit", unit_raw, "unit_trials"),
        ("unit_control", unit_control_raw, "unit_control_trials"),
    ):
        require(isinstance(values, list) and len(values) >= 2,
                f"replay {label} trials missing")
        require(all(not isinstance(x, bool) and isinstance(x, (int, float)) and x > 0
                    for x in values), f"replay {label} trials contain invalid values")
        require(replay.get(count_key) == len(values),
                f"replay {count_key} disagrees with {label} raw trials")
    require(sum(replay.get(k, 0) for k in (
        "control_trials", "events_trials", "bytes_trials", "unit_trials", "unit_control_trials"
    )) == trials, "replay trial counts do not sum to trials")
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
        finite_positive(replay.get(key), f"replay.{key}")
        close(replay[key], value, f"replay.{key}", rel=1e-6, abs_tol=1e-3)
    measured_events = (events_med - control_med) / proto_orders
    measured_bytes = (bytes_med - control_med) / proto_orders
    c_event = unit_med - unit_control_med
    finite_positive(replay.get("unit_event_net_ns_per_event"), "replay.unit_event_net_ns_per_event")
    close(replay["unit_event_net_ns_per_event"], c_event,
          "replay.unit_event_net_ns_per_event", rel=1e-6, abs_tol=1e-6)
    finite_positive(replay.get("events_added_ns_per_request"), "replay.events_added_ns_per_request")
    close(replay["events_added_ns_per_request"], measured_events,
          "replay.events_added_ns_per_request", rel=1e-6, abs_tol=1e-6)
    finite_positive(replay.get("bytes_added_ns_per_request"), "replay.bytes_added_ns_per_request")
    close(replay["bytes_added_ns_per_request"], measured_bytes,
          "replay.bytes_added_ns_per_request", rel=1e-6, abs_tol=1e-6)
    close(replay.get("events_per_request"), events_per_request,
          "replay.events_per_request", rel=1e-9, abs_tol=1e-9)
    close(replay.get("payload_bytes_per_request"), bytes_per_request,
          "replay.payload_bytes_per_request", rel=1e-9, abs_tol=1e-9)
    require(measured_events > 0,
            f"measured prototype event cost is not positive: {measured_events:.3f} ns")
    require(c_event > 0, f"unit event cost is not positive: {c_event:.6f} ns")
    require(abs(standalone_event - c_event) / c_event <= 0.25,
            f"standalone microbenchmark event cost {standalone_event:.3f} ns differs too far "
            f"from in-process unit event cost {c_event:.3f} ns")

    predicted_ns = events_per_request * c_event
    relative_error = abs(predicted_ns - measured_events) / measured_events
    require(relative_error <= 0.10,
            f"cost model {predicted_ns:.3f} ns/request is {relative_error*100:.1f}% from "
            f"measured prototype {measured_events:.3f} ns/request (limit 10%)")

    runs = load("runs.json")
    build = runs.get("build")
    require(isinstance(build, dict), "runs.build missing")
    runs_commit = hex_string(build.get("commit"), 40, "runs.build.commit")
    runs_compiler = hex_string(build.get("compiler_sha256"), 64, "runs.build.compiler_sha256")
    runs_default_sha = hex_string(build.get("default_sha256"), 64, "runs.build.default_sha256")
    runs_proto_sha = hex_string(build.get("prototype_sha256"), 64, "runs.build.prototype_sha256")
    require(runs_default_sha != runs_proto_sha, "default and prototype binaries must differ")
    require(isinstance(build.get("host"), str) and build["host"], "runs.build.host missing")
    require(build.get("mode") in ("bytes", "events"), f"runs.build.mode invalid: {build.get('mode')!r}")
    pairs_expected = positive_int(build.get("pairs"), "runs.build.pairs")
    require(pairs_expected >= EXPECTED_PAIRS, f"runs.build.pairs must be >= {EXPECTED_PAIRS}")
    cells = runs.get("cells")
    require(isinstance(cells, list) and len(cells) == len(EXPECTED_CELLS),
            f"runs.cells must contain exactly the {len(EXPECTED_CELLS)} expected cells")
    require(build.get("cells") == sorted(EXPECTED_CELLS),
            f"runs.build.cells must be {sorted(EXPECTED_CELLS)}")
    by_clients = {}
    for cell in cells:
        require(isinstance(cell, dict), "runs cell must be an object")
        clients = positive_int(cell.get("clients"), "runs cell clients")
        require(clients not in by_clients, f"duplicate runs cell clients={clients}")
        require(clients in EXPECTED_CELLS, f"unexpected runs cell clients={clients}")
        warmup = positive_int(cell.get("warmup"), f"runs cell {clients}.warmup")
        measured = positive_int(cell.get("measured"), f"runs cell {clients}.measured")
        require((warmup, measured) == EXPECTED_CELLS[clients],
                f"runs cell {clients} load {(warmup, measured)} != {EXPECTED_CELLS[clients]}")
        check_alternation(cell, f"runs cell {clients}")
        require(len(cell["pairs"]) == pairs_expected,
                f"runs cell {clients} pair count disagrees with build.pairs")
        by_clients[clients] = cell
    require(set(by_clients) == set(EXPECTED_CELLS),
            f"runs cells missing clients: {sorted(set(EXPECTED_CELLS) - set(by_clients))}")
    retention = {}
    for clients, cell in sorted(by_clients.items()):
        ratios = []
        for pair in cell["pairs"]:
            base = recompute_arm(pair["arms"]["default"],
                                 f"runs c{clients} p{pair['pair']} default", cell["measured"])
            rec_arm = pair["arms"]["prototype"]
            rec = recompute_arm(rec_arm, f"runs c{clients} p{pair['pair']} prototype",
                                cell["measured"])
            positive_int(rec_arm.get("prototype_events"),
                         f"runs c{clients} p{pair['pair']} prototype_events")
            nonnegative_int(rec_arm.get("prototype_payload_bytes"),
                            f"runs c{clients} p{pair['pair']} prototype_payload_bytes")
            ratios.append(rec / base)
        retention[str(clients)] = median(ratios)

    decision = load("decision.json")
    required_decision = (
        "question", "decision", "c_event_ns", "events_per_request",
        "model_ns_per_request", "measured_ns_per_request", "relative_error",
        "bytes_prototype_ns_per_request", "retained_throughput", "fallback",
        "changes_orders", "summary", "live_note", "build_commit",
        "compiler_sha256", "default_sha256", "prototype_sha256", "record_sha256",
    )
    for key in required_decision:
        require(key in decision, f"decision.json missing {key}")
    require(isinstance(decision["question"], str) and decision["question"],
            "decision.json question must be non-empty")
    require(decision["decision"] in ("yes", "no", "conditional"),
            "decision.json decision must be yes, no or conditional")
    require(isinstance(decision["fallback"], str) and decision["fallback"],
            "decision.json fallback must be non-empty")
    require(isinstance(decision["changes_orders"], list) and decision["changes_orders"]
            and all(isinstance(x, str) and x for x in decision["changes_orders"]),
            "decision.json changes_orders must be a non-empty string list")
    require(isinstance(decision["summary"], str) and decision["summary"],
            "decision.json summary must be non-empty")
    require(isinstance(decision["live_note"], str) and decision["live_note"],
            "decision.json live_note must be non-empty")
    decision_commit = hex_string(decision["build_commit"], 40, "decision.build_commit")
    decision_compiler = hex_string(decision["compiler_sha256"], 64, "decision.compiler_sha256")
    decision_default_sha = hex_string(decision["default_sha256"], 64, "decision.default_sha256")
    decision_proto_sha = hex_string(decision["prototype_sha256"], 64, "decision.prototype_sha256")
    decision_record_sha = hex_string(decision["record_sha256"], 64, "decision.record_sha256")
    require({per_event_commit, stats_commit, replay_commit, runs_commit, decision_commit}
            == {runs_commit}, "build commit disagrees across artifacts")
    require({per_event_compiler, stats_compiler, replay_compiler, runs_compiler,
             decision_compiler} == {runs_compiler}, "compiler_sha256 disagrees across artifacts")
    require({stats_proto_sha, replay_proto_sha, runs_proto_sha, decision_proto_sha}
            == {runs_proto_sha}, "prototype_sha256 disagrees across artifacts")
    require(runs_default_sha == decision_default_sha,
            "default_sha256 disagrees between runs.json and decision.json")
    require(stats_record_sha == decision_record_sha,
            "record_sha256 disagrees between event_stats.json and decision.json")
    checks = (
        ("model_ns_per_request", predicted_ns),
        ("measured_ns_per_request", measured_events),
        ("relative_error", relative_error),
        ("events_per_request", events_per_request),
        ("bytes_prototype_ns_per_request", measured_bytes),
        ("c_event_ns", c_event),
    )
    for key, expected in checks:
        finite_positive(decision.get(key), f"decision.{key}")
        close(decision[key], expected, f"decision.{key}", rel=1e-6, abs_tol=1e-6)
    retained = decision.get("retained_throughput")
    require(isinstance(retained, dict), "decision.json retained_throughput must be an object")
    require(set(retained) == {str(c) for c in EXPECTED_CELLS},
            f"decision.json retained_throughput keys must be {sorted(str(c) for c in EXPECTED_CELLS)}")
    for key, value in retention.items():
        finite_positive(retained.get(key), f"decision.retained_throughput[{key}]")
        close(retained[key], value, f"decision.retained_throughput[{key}]",
              rel=1e-9, abs_tol=1e-9)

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
