"""Independent durable-receipt checker for Dispatch Live.

The checker replays the contract state machine itself and compares every
intermediate observation, response byte and final observation.  It imports
only the standard library and the separate wide-integer oracle module; it
never imports production kernels, the server or any app package.
"""

from collections import namedtuple

import live_oracle as oracle
from live_oracle import (LiveError, U32_MAX, U64_MAX, REQUEST_ID_MIN, canonical_json,
                         failure_object, failure_response)

CANONICAL_JSON = canonical_json
Outcome = namedtuple("Outcome", "status body failure_code")

TRACE_CONTRACT = "dispatch-live-receipt-trace/1"
RESERVE_KEYS = ("generation", "id", "point", "radius", "version", "x", "y")
CANCEL_KEYS = ("generation", "id")


def _uint(value, high, name, low=0):
    if type(value) is not int or not low <= value <= high:
        raise LiveError("malformed_request", f"{name} must be an integer in {low}..{high}")
    return value


def _keys(value, expected, label):
    if type(value) is not dict:
        raise LiveError("malformed_request", f"{label} must be an object")
    if any(type(key) is not str for key in value):
        raise LiveError("malformed_request", f"{label} keys must be strings")
    if set(value) != set(expected):
        raise LiveError("malformed_request", f"{label} keys differ")
    return value


def validate_reserve_request(request):
    _keys(request, RESERVE_KEYS, "reserve request")
    return {
        "generation": _uint(request["generation"], U64_MAX, "generation"),
        "id": _uint(request["id"], U32_MAX, "id", low=REQUEST_ID_MIN),
        "point": _uint(request["point"], U32_MAX, "point"),
        "radius": _uint(request["radius"], oracle.RADIUS_MAX, "radius"),
        "version": _uint(request["version"], U32_MAX, "version"),
        "x": _uint(request["x"], oracle.COORD_MAX, "x"),
        "y": _uint(request["y"], oracle.COORD_MAX, "y"),
    }


def validate_cancel_request(request):
    _keys(request, CANCEL_KEYS, "cancel request")
    return {
        "generation": _uint(request["generation"], U64_MAX, "generation"),
        "id": _uint(request["id"], U32_MAX, "id", low=REQUEST_ID_MIN),
    }


def _failure(code):
    status, body = failure_response(code)
    return Outcome(status, body, code)


class World:
    """Authoritative contract state rebuilt from the initial snapshot."""

    def __init__(self, snapshot):
        checked = oracle.validate_snapshot(snapshot)
        self.generation = checked["generation"]
        self.tick_seq = checked["tick_seq"]
        self.locations = {row["id"]: dict(row) for row in checked["locations"]}
        self.reservations = {}
        self.ledger = []
        self.ledger_seq = 0

    def snapshot(self):
        return {
            "generation": self.generation,
            "locations": [dict(self.locations[ident]) for ident in sorted(self.locations)],
            "tick_seq": self.tick_seq,
        }

    def reservation_rows(self):
        return [{
            "cancel_receipt": rec["cancel_receipt"],
            "cancelled": rec["cancelled"],
            "id": rec["id"],
            "point": rec["point"],
            "receipt": rec["receipt"],
            "request": rec["request"],
            "status": 201,
        } for _, rec in sorted(self.reservations.items())]

    def observe(self):
        return {
            "generation": self.generation,
            "ledger": [dict(row) for row in sorted(self.ledger, key=lambda row: row["seq"])],
            "locations": self.snapshot()["locations"],
            "reservations": self.reservation_rows(),
            "tick_seq": self.tick_seq,
        }


def observe(world):
    return world.observe()


def _eligible(location, request):
    if location["closed"] != 0 or location["capacity"] == 0:
        return False
    dx = location["x"] - request["x"]
    dy = location["y"] - request["y"]
    return dx * dx + dy * dy <= request["radius"] * request["radius"]


def apply_reserve(world, request):
    try:
        req = validate_reserve_request(request)
    except LiveError as error:
        if error.code in oracle.FAILURES:
            return _failure(error.code)
        raise
    key = canonical_json(req)
    existing = world.reservations.get(req["id"])
    if existing is not None:
        if existing["request"] == key:
            return Outcome(201, existing["receipt"], None)
        return _failure("idempotency_mismatch")
    if req["generation"] != world.generation:
        return _failure("stale_generation")
    location = world.locations.get(req["point"])
    if location is None:
        return _failure("unknown_location")
    if req["version"] != location["version"]:
        return _failure("stale_version")
    if not _eligible(location, req):
        return _failure("ineligible")
    if location["version"] == U32_MAX:
        return _failure("version_overflow")
    if world.generation == U64_MAX:
        return _failure("generation_overflow")
    if world.ledger_seq == U64_MAX:
        return _failure("ledger_overflow")
    location["capacity"] -= 1
    location["version"] += 1
    world.generation += 1
    world.ledger_seq += 1
    body = canonical_json({
        "generation": world.generation,
        "id": req["id"],
        "point": req["point"],
        "version": location["version"],
    })
    world.reservations[req["id"]] = {
        "cancel_receipt": None,
        "cancelled": 0,
        "id": req["id"],
        "point": req["point"],
        "receipt": body,
        "request": key,
    }
    world.ledger.append({
        "generation": world.generation,
        "kind": "reserved",
        "point": req["point"],
        "request_id": req["id"],
        "seq": world.ledger_seq,
        "tick_seq": None,
    })
    return Outcome(201, body, None)


def apply_cancel(world, request):
    try:
        req = validate_cancel_request(request)
    except LiveError as error:
        if error.code in oracle.FAILURES:
            return _failure(error.code)
        raise
    record = world.reservations.get(req["id"])
    if record is None:
        return _failure("unknown_reservation")
    if record["cancelled"] == 1:
        return Outcome(200, record["cancel_receipt"], None)
    if req["generation"] != world.generation:
        return _failure("stale_generation")
    location = world.locations.get(record["point"])
    if location is None:
        return _failure("unknown_location")
    if location["version"] == U32_MAX:
        return _failure("version_overflow")
    if location["capacity"] == U32_MAX:
        return _failure("capacity_overflow")
    if world.generation == U64_MAX:
        return _failure("generation_overflow")
    if world.ledger_seq == U64_MAX:
        return _failure("ledger_overflow")
    location["capacity"] += 1
    location["version"] += 1
    world.generation += 1
    world.ledger_seq += 1
    record["cancelled"] = 1
    body = canonical_json({
        "cancelled": True,
        "generation": world.generation,
        "id": req["id"],
        "point": record["point"],
        "version": location["version"],
    })
    record["cancel_receipt"] = body
    world.ledger.append({
        "generation": world.generation,
        "kind": "cancelled",
        "point": record["point"],
        "request_id": req["id"],
        "seq": world.ledger_seq,
        "tick_seq": None,
    })
    return Outcome(200, body, None)


def apply_tick(world, request):
    try:
        tick = oracle.validate_tick(request)
    except LiveError as error:
        if error.code in oracle.FAILURES:
            return _failure(error.code)
        raise
    if world.ledger_seq == U64_MAX:
        return _failure("ledger_overflow")
    try:
        moved = oracle.apply_tick(world.snapshot(), tick)
    except LiveError as error:
        if error.code in oracle.FAILURES:
            return _failure(error.code)
        raise
    world.generation = moved["generation"]
    world.tick_seq = moved["tick_seq"]
    world.locations = {row["id"]: dict(row) for row in moved["locations"]}
    world.ledger_seq += 1
    world.ledger.append({
        "generation": world.generation,
        "kind": "tick",
        "point": None,
        "request_id": None,
        "seq": world.ledger_seq,
        "tick_seq": world.tick_seq,
    })
    return Outcome(200, canonical_json({
        "generation": world.generation,
        "tick_seq": world.tick_seq,
    }), None)


def _first_difference(expected, observed, path="root"):
    if type(expected) is not type(observed):
        return f"{path}: expected type {type(expected).__name__}, got {type(observed).__name__}"
    if isinstance(expected, dict):
        if any(type(key) is not str for key in observed):
            return f"{path}: keys must be strings"
        if set(expected) != set(observed):
            missing = sorted(set(expected) - set(observed))
            extra = sorted(set(observed) - set(expected))
            return f"{path}: keys missing={missing} extra={extra}"
        for key in sorted(expected):
            found = _first_difference(expected[key], observed[key], f"{path}.{key}")
            if found is not None:
                return found
        return None
    if isinstance(expected, list):
        if len(expected) != len(observed):
            return f"{path}: expected {len(expected)} entries, got {len(observed)}"
        for index, (left, right) in enumerate(zip(expected, observed)):
            found = _first_difference(left, right, f"{path}[{index}]")
            if found is not None:
                return found
        return None
    if expected != observed:
        return f"{path}: expected {expected!r}, got {observed!r}"
    return None


def _check_observation(expected, observed, step):
    if type(observed) is not dict or set(observed) != {
            "generation", "ledger", "locations", "reservations", "tick_seq"}:
        raise LiveError("MALFORMED_OBSERVATION", f"step {step}: observation shape differs")
    difference = _first_difference(expected, observed)
    if difference is not None:
        raise LiveError("INTERMEDIATE_STATE_MISMATCH", f"step {step}: {difference}")


def check_trace(trace):
    """Replay a receipt trace and reject any wrong byte or intermediate state."""
    if type(trace) is not dict or set(trace) != {"contract", "final", "initial", "steps"}:
        raise LiveError("MALFORMED_TRACE", "trace must have contract, initial, steps, final")
    if trace["contract"] != TRACE_CONTRACT:
        raise LiveError("MALFORMED_TRACE", f"unsupported trace contract {trace['contract']!r}")
    if type(trace["steps"]) is not list:
        raise LiveError("MALFORMED_TRACE", "steps must be a list")
    try:
        world = World(trace["initial"])
    except LiveError as error:
        raise LiveError("MALFORMED_TRACE", f"initial snapshot: {error.detail}") from error
    for index, step in enumerate(trace["steps"]):
        if type(step) is not dict or set(step) != {"observation", "op", "request", "response"}:
            raise LiveError("MALFORMED_TRACE", f"step {index}: shape differs")
        op = step["op"]
        if op not in ("reserve", "cancel", "tick"):
            raise LiveError("MALFORMED_TRACE", f"step {index}: unknown op {op!r}")
        response = step["response"]
        if (type(response) is not dict or set(response) != {"body", "status"}
                or type(response["body"]) is not str or type(response["status"]) is not int):
            raise LiveError("MALFORMED_TRACE", f"step {index}: response shape differs")
        capacity_before = None
        if op == "reserve":
            try:
                preview = validate_reserve_request(step["request"])
                location = world.locations.get(preview["point"])
                capacity_before = location["capacity"] if location is not None else None
            except LiveError:
                capacity_before = None
        if op == "reserve":
            expected = apply_reserve(world, step["request"])
        elif op == "cancel":
            expected = apply_cancel(world, step["request"])
        else:
            expected = apply_tick(world, step["request"])
        if response["status"] != expected.status or response["body"] != expected.body:
            if expected.failure_code is not None and 200 <= response["status"] < 300:
                if op == "reserve" and capacity_before == 0:
                    raise LiveError("DOUBLE_RESERVATION",
                                    f"step {index}: accepted a second reservation with no capacity")
                if expected.failure_code == "stale_generation":
                    raise LiveError("STALE_GENERATION_ACCEPTED",
                                    f"step {index}: accepted stale generation")
            raise LiveError("RESPONSE_MISMATCH",
                            f"step {index}: expected {expected.status} {expected.body!r}, "
                            f"got {response['status']} {response['body']!r}")
        _check_observation(observe(world), step["observation"], index)
    expected_final = observe(world)
    final = trace["final"]
    if type(final) is not dict or set(final) != {
            "generation", "ledger", "locations", "reservations", "tick_seq"}:
        raise LiveError("MALFORMED_OBSERVATION", "final observation shape differs")
    difference = _first_difference(expected_final, final)
    if difference is not None:
        raise LiveError("FINAL_STATE_MISMATCH", difference)
    return {
        "generation": world.generation,
        "ledger": len(world.ledger),
        "reservations": len(world.reservations),
        "steps": len(trace["steps"]),
    }
