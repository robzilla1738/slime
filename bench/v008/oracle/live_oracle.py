"""Independent wide-integer scalar oracle for Dispatch Live.

This module is deliberately separate from Slime production kernels, the
Dispatch server, Wasm/WebGPU scoring and the old Dispatch oracle.  It imports
only Python's standard library.  Python integers are unbounded, so every
distance, reflection and sum is evaluated in exact wide arithmetic before any
narrow value is accepted.
"""

import hashlib
import json

CONTRACT_VERSION = 1
SCHEMA = "dispatch-live/1"

U32_MAX = 4294967295
U64_MAX = 18446744073709551615
I32_MIN = -2147483648
I32_MAX = 2147483647
COORD_MAX = 32767
RADIUS_MAX = 65535
MAX_DISTANCE_SQUARED = 2 * COORD_MAX * COORD_MAX
TOP_K = 8
TICK_PERIOD = 65534
FRAME_MIN = 1
FRAME_MAX = 4096
REQUEST_ID_MIN = 1
LEDGER_KIND = ("cancelled", "reserved", "tick")

FAILURES = {
    "capacity_overflow": 409,
    "duplicate_location_id": 400,
    "duplicate_tick_target": 400,
    "generation_overflow": 409,
    "idempotency_mismatch": 409,
    "ineligible": 409,
    "ledger_overflow": 409,
    "malformed_observation": 400,
    "malformed_query": 400,
    "malformed_request": 400,
    "malformed_snapshot": 400,
    "malformed_tick": 400,
    "malformed_trace": 400,
    "repeated_tick": 409,
    "stale_generation": 409,
    "stale_version": 409,
    "truncated_tick": 400,
    "unknown_location": 404,
    "unknown_reservation": 404,
    "version_overflow": 409,
}

CHECKER_DIAGNOSTICS = {
    "DISTANCE_MISMATCH",
    "DOUBLE_RESERVATION",
    "DUPLICATE_RESULT_ID",
    "FINAL_STATE_MISMATCH",
    "INTERMEDIATE_STATE_MISMATCH",
    "LOGICAL_FRAME_MISMATCH",
    "MALFORMED_OBSERVATION",
    "MALFORMED_RESULT",
    "MALFORMED_TRACE",
    "MISSING_RESULT",
    "RASTER_MISMATCH",
    "RESPONSE_MISMATCH",
    "RESULT_HEADER_MISMATCH",
    "STALE_GENERATION_ACCEPTED",
    "TIE_ORDER",
    "UNEXPECTED_RESULT_ID",
    "UNREGISTERED_TOLERANCE",
}

TOLERANCE_PROFILES = {
    "exact": {"max_channel_delta": 0, "max_changed_pixels": 0},
}


class LiveError(ValueError):
    """A contract failure or a local independent-checker diagnostic."""

    def __init__(self, code, detail):
        self.code = code
        self.detail = detail
        super().__init__(f"{code}: {detail}")


def canonical_json(value):
    """Contract canonical JSON: sorted ASCII keys, no whitespace, integers only."""
    return json.dumps(value, sort_keys=True, separators=(",", ":"),
                      ensure_ascii=True, allow_nan=False)


def canonical_bytes(value):
    return canonical_json(value).encode("ascii")


def failure_object(code):
    if code not in FAILURES:
        raise LiveError("MALFORMED_TRACE", f"unknown wire failure code {code!r}")
    return {"error": code, "status": FAILURES[code]}


def failure_response(code):
    return FAILURES[code], canonical_json(failure_object(code))


def _uint(value, high, code, name, low=0):
    if type(value) is not int or not low <= value <= high:
        raise LiveError(code, f"{name} must be an integer in {low}..{high}")
    return value


def _keys(value, expected, code, label):
    if type(value) is not dict:
        raise LiveError(code, f"{label} must be an object")
    if any(type(key) is not str for key in value):
        raise LiveError(code, f"{label} keys must be strings")
    if set(value) != set(expected):
        missing = sorted(set(expected) - set(value))
        extra = sorted(set(value) - set(expected))
        raise LiveError(code, f"{label} keys differ: missing={missing} extra={extra}")
    return value


def validate_location(value, code="malformed_snapshot"):
    _keys(value, ("id", "x", "y", "capacity", "closed", "version"), code, "location")
    location = {
        "capacity": _uint(value["capacity"], U32_MAX, code, "capacity"),
        "closed": _uint(value["closed"], 1, code, "closed"),
        "id": _uint(value["id"], U32_MAX, code, "id"),
        "version": _uint(value["version"], U32_MAX, code, "version"),
        "x": _uint(value["x"], COORD_MAX, code, "x"),
        "y": _uint(value["y"], COORD_MAX, code, "y"),
    }
    return location


def validate_query(value, code="malformed_query"):
    _keys(value, ("x", "y", "radius"), code, "query")
    return {
        "radius": _uint(value["radius"], RADIUS_MAX, code, "radius"),
        "x": _uint(value["x"], COORD_MAX, code, "x"),
        "y": _uint(value["y"], COORD_MAX, code, "y"),
    }


def validate_snapshot(value):
    _keys(value, ("generation", "locations", "tick_seq"), "malformed_snapshot", "snapshot")
    generation = _uint(value["generation"], U64_MAX, "malformed_snapshot", "generation")
    tick_seq = _uint(value["tick_seq"], U64_MAX, "malformed_snapshot", "tick_seq")
    if type(value["locations"]) is not list:
        raise LiveError("malformed_snapshot", "locations must be a list")
    seen = set()
    locations = []
    for item in value["locations"]:
        location = validate_location(item)
        if location["id"] in seen:
            raise LiveError("duplicate_location_id", f"duplicate location {location['id']}")
        seen.add(location["id"])
        locations.append(location)
    locations.sort(key=lambda row: row["id"])
    return {"generation": generation, "locations": locations, "tick_seq": tick_seq}


def snapshot_digest(snapshot):
    return hashlib.sha256(canonical_bytes(validate_snapshot(snapshot))).hexdigest()


def _distance(location, query):
    dx = location["x"] - query["x"]
    dy = location["y"] - query["y"]
    return dx * dx + dy * dy


def _rank_validated(locations, query):
    """Return sorted (distance_squared, id) rows using wide Python integers."""
    results = []
    radius2 = query["radius"] * query["radius"]
    for location in locations:
        if location["closed"] != 0 or location["capacity"] == 0:
            continue
        distance = _distance(location, query)
        if distance <= radius2:
            results.append((distance, location["id"]))
    results.sort()
    return [{"distance_squared": distance, "id": ident} for distance, ident in results[:TOP_K]]


def score_location(location, query):
    location = validate_location(location)
    query = validate_query(query)
    if location["closed"] != 0 or location["capacity"] == 0:
        return None
    distance = _distance(location, query)
    if distance > query["radius"] * query["radius"]:
        return None
    return {"distance_squared": distance, "id": location["id"]}


def rank_locations(snapshot, query):
    snapshot = validate_snapshot(snapshot)
    query = validate_query(query)
    return {
        "generation": snapshot["generation"],
        "query": query,
        "results": _rank_validated(snapshot["locations"], query),
        "tick_seq": snapshot["tick_seq"],
    }


def check_selection(snapshot, query, observed):
    """Check one selection result exactly against the independent oracle."""
    expected = rank_locations(snapshot, query)
    _keys(observed, ("generation", "query", "results", "tick_seq"),
          "MALFORMED_RESULT", "selection result")
    generation = _uint(observed["generation"], U64_MAX, "MALFORMED_RESULT", "generation")
    tick_seq = _uint(observed["tick_seq"], U64_MAX, "MALFORMED_RESULT", "tick_seq")
    observed_query = validate_query(observed["query"], code="MALFORMED_RESULT")
    if (generation != expected["generation"]
            or tick_seq != expected["tick_seq"]
            or observed_query != expected["query"]):
        raise LiveError("RESULT_HEADER_MISMATCH",
                        "selection generation, tick_seq or query differs from oracle")
    rows = observed["results"]
    if type(rows) is not list:
        raise LiveError("MALFORMED_RESULT", "results must be a list")
    for row in rows:
        if type(row) is not dict or set(row) != {"distance_squared", "id"}:
            raise LiveError("MALFORMED_RESULT", "result row keys differ")
        if (type(row["distance_squared"]) is not int or type(row["id"]) is not int
                or not 0 <= row["distance_squared"] <= MAX_DISTANCE_SQUARED
                or not 0 <= row["id"] <= U32_MAX):
            raise LiveError("MALFORMED_RESULT", "result row has invalid integer")
    if len(rows) > TOP_K:
        raise LiveError("MALFORMED_RESULT", "result has more than eight rows")
    ids = [row["id"] for row in rows]
    if len(set(ids)) != len(ids):
        raise LiveError("DUPLICATE_RESULT_ID", "result repeats an ID")
    expected_rows = expected["results"]
    expected_ids = [row["id"] for row in expected_rows]
    missing = [ident for ident in expected_ids if ident not in ids]
    if missing:
        raise LiveError("MISSING_RESULT", f"result omits eligible IDs {missing}")
    unexpected = [ident for ident in ids if ident not in expected_ids]
    if unexpected:
        raise LiveError("UNEXPECTED_RESULT_ID", f"result has ineligible IDs {unexpected}")
    distances = {row["id"]: row["distance_squared"] for row in expected_rows}
    for row in rows:
        if row["distance_squared"] != distances[row["id"]]:
            raise LiveError("DISTANCE_MISMATCH",
                            f"id {row['id']} distance {row['distance_squared']} != {distances[row['id']]}")
    if ids != expected_ids:
        raise LiveError("TIE_ORDER",
                        f"ordered IDs {ids} differ from (distance, id) order {expected_ids}")
    return True


def reflect(value):
    """Periodic triangular wave over the inclusive coordinates 0..32767."""
    if type(value) is not int:
        raise LiveError("malformed_tick", "reflection input must be an integer")
    ring = value % TICK_PERIOD
    return ring if ring <= COORD_MAX else TICK_PERIOD - ring


def validate_tick(value):
    _keys(value, ("count", "events", "generation", "seq"), "malformed_tick", "tick")
    count = _uint(value["count"], U32_MAX, "malformed_tick", "count")
    generation = _uint(value["generation"], U64_MAX, "malformed_tick", "generation")
    seq = _uint(value["seq"], U64_MAX, "malformed_tick", "seq")
    events = value["events"]
    if type(events) is not list:
        raise LiveError("malformed_tick", "events must be a list")
    if count != len(events):
        raise LiveError("truncated_tick", f"count {count} != {len(events)} events")
    normalized = []
    targets = set()
    for event in events:
        if type(event) is not dict or "kind" not in event:
            raise LiveError("malformed_tick", "event must be an object with kind")
        kind = event["kind"]
        if kind == "move":
            _keys(event, ("dx", "dy", "id", "kind"), "malformed_tick", "move event")
            target = _uint(event["id"], U32_MAX, "malformed_tick", "event id")
            dx = _uint(event["dx"], I32_MAX, "malformed_tick", "dx", low=I32_MIN)
            dy = _uint(event["dy"], I32_MAX, "malformed_tick", "dy", low=I32_MIN)
            normalized.append({"dx": dx, "dy": dy, "id": target, "kind": "move"})
        elif kind == "capacity":
            _keys(event, ("capacity", "closed", "id", "kind"), "malformed_tick", "capacity event")
            target = _uint(event["id"], U32_MAX, "malformed_tick", "event id")
            capacity = _uint(event["capacity"], U32_MAX, "malformed_tick", "capacity")
            closed = _uint(event["closed"], 1, "malformed_tick", "closed")
            normalized.append({"capacity": capacity, "closed": closed, "id": target,
                               "kind": "capacity"})
        else:
            raise LiveError("malformed_tick", f"unknown event kind {kind!r}")
        if target in targets:
            raise LiveError("duplicate_tick_target", f"location {target} appears twice in tick")
        targets.add(target)
    return {"count": count, "events": normalized, "generation": generation, "seq": seq}


def apply_tick(snapshot, tick):
    """Apply a sequenced tick atomically and return a new validated snapshot."""
    snapshot = validate_snapshot(snapshot)
    tick = validate_tick(tick)
    if tick["seq"] <= snapshot["tick_seq"]:
        raise LiveError("repeated_tick",
                        f"tick seq {tick['seq']} <= committed {snapshot['tick_seq']}")
    if snapshot["tick_seq"] == U64_MAX or tick["seq"] != snapshot["tick_seq"] + 1:
        raise LiveError("truncated_tick",
                        f"tick seq {tick['seq']} is not next after {snapshot['tick_seq']}")
    if tick["generation"] != snapshot["generation"]:
        raise LiveError("stale_generation",
                        f"tick generation {tick['generation']} != {snapshot['generation']}")
    if snapshot["generation"] == U64_MAX:
        raise LiveError("generation_overflow", "generation is already maximum")
    by_id = {row["id"]: dict(row) for row in snapshot["locations"]}
    for event in tick["events"]:
        target = event["id"]
        location = by_id.get(target)
        if location is None:
            raise LiveError("unknown_location", f"tick targets missing location {target}")
        if location["version"] == U32_MAX:
            raise LiveError("version_overflow", f"location {target} version is maximum")
        if event["kind"] == "move":
            location["x"] = reflect(location["x"] + event["dx"])
            location["y"] = reflect(location["y"] + event["dy"])
        else:
            location["capacity"] = event["capacity"]
            location["closed"] = event["closed"]
        location["version"] += 1
    locations = sorted(by_id.values(), key=lambda row: row["id"])
    return {"generation": snapshot["generation"] + 1, "locations": locations,
            "tick_seq": tick["seq"]}


def _sha256_hex(value, code, name):
    if (type(value) is not str or len(value) != 64
            or any(ch not in "0123456789abcdef" for ch in value)):
        raise LiveError(code, f"{name} must be 64 lowercase hex digits")
    return value


def _validate_raster(raster):
    _keys(raster, ("mode", "profile", "sha256"), "malformed_trace", "raster")
    if type(raster["mode"]) is not str or raster["mode"] not in ("cpu_reference", "device"):
        raise LiveError("UNREGISTERED_TOLERANCE", "unknown raster mode")
    if type(raster["profile"]) is not str or raster["profile"] not in TOLERANCE_PROFILES:
        raise LiveError("UNREGISTERED_TOLERANCE",
                        f"tolerance profile {raster['profile']!r} is not registered")
    _sha256_hex(raster["sha256"], "RASTER_MISMATCH", "raster sha256")
    return {"mode": raster["mode"], "profile": raster["profile"], "sha256": raster["sha256"]}


def build_frame(snapshot, query, frame_id, width, height, raster=None, selected_ids=None):
    snapshot = validate_snapshot(snapshot)
    query = validate_query(query)
    frame_id = _uint(frame_id, U64_MAX, "MALFORMED_TRACE", "frame_id")
    width = _uint(width, FRAME_MAX, "MALFORMED_TRACE", "width", low=FRAME_MIN)
    height = _uint(height, FRAME_MAX, "MALFORMED_TRACE", "height", low=FRAME_MIN)
    if selected_ids is None:
        selected_ids = [row["id"] for row in _rank_validated(snapshot["locations"], query)]
    if type(selected_ids) is not list or len(selected_ids) > TOP_K:
        raise LiveError("MALFORMED_TRACE", "selected_ids must be a list of at most eight IDs")
    checked_ids = [_uint(ident, U32_MAX, "MALFORMED_TRACE", "selected id")
                   for ident in selected_ids]
    frame = {
        "frame_id": frame_id,
        "generation": snapshot["generation"],
        "height": height,
        "query": query,
        "selected_ids": checked_ids,
        "state_sha256": snapshot_digest(snapshot),
        "tick_seq": snapshot["tick_seq"],
        "width": width,
    }
    if raster is not None:
        frame["raster"] = _validate_raster(raster)
    return frame


def check_frame(snapshot, query, frame, reference_raster_sha256=None):
    snapshot = validate_snapshot(snapshot)
    query = validate_query(query)
    if type(frame) is not dict:
        raise LiveError("LOGICAL_FRAME_MISMATCH", "frame must be an object")
    logical_keys = {"frame_id", "generation", "height", "query", "selected_ids",
                    "state_sha256", "tick_seq", "width"}
    allowed = logical_keys | {"raster"}
    if not logical_keys.issubset(frame) or not set(frame).issubset(allowed):
        raise LiveError("LOGICAL_FRAME_MISMATCH", "frame keys differ")
    try:
        _uint(frame["frame_id"], U64_MAX, "LOGICAL_FRAME_MISMATCH", "frame_id")
        _uint(frame["width"], FRAME_MAX, "LOGICAL_FRAME_MISMATCH", "width", low=FRAME_MIN)
        _uint(frame["height"], FRAME_MAX, "LOGICAL_FRAME_MISMATCH", "height", low=FRAME_MIN)
        _uint(frame["generation"], U64_MAX, "LOGICAL_FRAME_MISMATCH", "generation")
        _uint(frame["tick_seq"], U64_MAX, "LOGICAL_FRAME_MISMATCH", "tick_seq")
        frame_query = validate_query(frame["query"], code="LOGICAL_FRAME_MISMATCH")
        _sha256_hex(frame["state_sha256"], "LOGICAL_FRAME_MISMATCH", "state_sha256")
    except LiveError as error:
        raise LiveError("LOGICAL_FRAME_MISMATCH", error.detail) from error
    if frame["generation"] != snapshot["generation"] or frame["tick_seq"] != snapshot["tick_seq"]:
        raise LiveError("LOGICAL_FRAME_MISMATCH", "frame generation or tick_seq differs")
    if frame_query != query:
        raise LiveError("LOGICAL_FRAME_MISMATCH", "frame query differs")
    if frame["state_sha256"] != snapshot_digest(snapshot):
        raise LiveError("LOGICAL_FRAME_MISMATCH", "frame state_sha256 differs")
    selected = frame["selected_ids"]
    if type(selected) is not list or len(selected) > TOP_K:
        raise LiveError("LOGICAL_FRAME_MISMATCH",
                        "selected_ids must be a list of at most eight u32 IDs")
    checked_ids = []
    for ident in selected:
        if type(ident) is not int or not 0 <= ident <= U32_MAX:
            raise LiveError("LOGICAL_FRAME_MISMATCH", "selected_ids must contain only u32 IDs")
        checked_ids.append(ident)
    expected_ids = [row["id"] for row in _rank_validated(snapshot["locations"], query)]
    if checked_ids != expected_ids:
        raise LiveError("LOGICAL_FRAME_MISMATCH",
                        f"selected IDs {checked_ids} != {expected_ids}")
    if "raster" in frame:
        raster = frame["raster"]
        if type(raster) is not dict:
            raise LiveError("LOGICAL_FRAME_MISMATCH", "raster must be an object")
        _keys(raster, ("mode", "profile", "sha256"), "LOGICAL_FRAME_MISMATCH", "raster")
        if type(raster["profile"]) is not str or raster["profile"] not in TOLERANCE_PROFILES:
            raise LiveError("UNREGISTERED_TOLERANCE",
                            f"tolerance profile {raster['profile']!r} is not registered")
        if type(raster["mode"]) is not str or raster["mode"] not in ("cpu_reference", "device"):
            raise LiveError("UNREGISTERED_TOLERANCE", "unknown raster mode")
        _sha256_hex(raster["sha256"], "RASTER_MISMATCH", "raster sha256")
        if reference_raster_sha256 is not None:
            _sha256_hex(reference_raster_sha256, "RASTER_MISMATCH", "reference raster sha256")
            if raster["sha256"] != reference_raster_sha256:
                raise LiveError("RASTER_MISMATCH", "raster digest differs from reference")
    elif reference_raster_sha256 is not None:
        _sha256_hex(reference_raster_sha256, "RASTER_MISMATCH", "reference raster sha256")
        raise LiveError("RASTER_MISMATCH", "reference raster required but frame has none")
    return True


# --------------------------------------------------------------------------
# Deterministic public-seed fixtures (SplitMix64, fixture format version 1)

MASK64 = U64_MAX
GAMMA = 0x9E3779B97F4A7C15
MUL1 = 0xBF58476D1CE4E5B9
MUL2 = 0x94D049BB133111EB


def _splitmix_next(state):
    state = (state + GAMMA) & MASK64
    z = state
    z = ((z ^ (z >> 30)) * MUL1) & MASK64
    z = ((z ^ (z >> 27)) * MUL2) & MASK64
    z = z ^ (z >> 31)
    return state, z


def validate_fixture_parameters(seed, count, queries):
    _uint(seed, U64_MAX, "MALFORMED_TRACE", "seed")
    if type(count) is not int or not 0 <= count <= U32_MAX + 1:
        raise LiveError("MALFORMED_TRACE", "fixture count out of range")
    if type(queries) is not int or not 0 <= queries <= 10000:
        raise LiveError("MALFORMED_TRACE", "fixture query count out of range")


def fixture_digest(seed, count, queries=4):
    """Digest the canonical fixture stream; no dataset is held in memory."""
    validate_fixture_parameters(seed, count, queries)
    digest = hashlib.sha256()
    digest.update(b"dispatch-live-fixture/1\n")
    digest.update(f"seed={seed}\n".encode("ascii"))
    digest.update(f"count={count}\n".encode("ascii"))
    state = seed & MASK64
    for ident in range(count):
        state, a = _splitmix_next(state)
        state, b = _splitmix_next(state)
        state, c = _splitmix_next(state)
        digest.update(
            f'{{"capacity":{c % 4},"closed":{(c >> 8) & 1},"id":{ident},'
            f'"version":{(c >> 16) & 7},"x":{a % 32768},"y":{b % 32768}}}\n'.encode("ascii"))
    digest.update(b"queries\n")
    for _ in range(queries):
        state, a = _splitmix_next(state)
        state, b = _splitmix_next(state)
        state, c = _splitmix_next(state)
        digest.update(
            f'{{"radius":{c % 65536},"x":{a % 32768},"y":{b % 32768}}}\n'.encode("ascii"))
    return digest.hexdigest()


def generate_fixture(seed, count, queries=4):
    validate_fixture_parameters(seed, count, queries)
    state = seed & MASK64
    locations = []
    for ident in range(count):
        state, a = _splitmix_next(state)
        state, b = _splitmix_next(state)
        state, c = _splitmix_next(state)
        locations.append({
            "capacity": c % 4,
            "closed": (c >> 8) & 1,
            "id": ident,
            "version": (c >> 16) & 7,
            "x": a % 32768,
            "y": b % 32768,
        })
    query_rows = []
    for _ in range(queries):
        state, a = _splitmix_next(state)
        state, b = _splitmix_next(state)
        state, c = _splitmix_next(state)
        query_rows.append({"radius": c % 65536, "x": a % 32768, "y": b % 32768})
    return {
        "fixture_version": 1,
        "queries": query_rows,
        "seed": seed,
        "snapshot": {"generation": 0, "locations": locations, "tick_seq": 0},
    }
