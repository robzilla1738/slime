"""Regenerate the frozen Dispatch Live fixture manifests and holdouts.

The outputs are deterministic; running this script twice must leave every
frozen byte unchanged.  The frozen data lives outside production code.
"""
import copy
import hashlib
import json
from pathlib import Path
import sys

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
sys.path.insert(0, str(HERE))

import live_oracle as oracle
import live_receipt as receipt


def write_json(path, value):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(value, indent=2, sort_keys=True) + "\n")


def trace_for(initial, operations):
    world = receipt.World(initial)
    steps = []
    for op, request in operations:
        if op == "reserve":
            outcome = receipt.apply_reserve(world, request)
        elif op == "cancel":
            outcome = receipt.apply_cancel(world, request)
        else:
            outcome = receipt.apply_tick(world, request)
        steps.append({
            "observation": receipt.observe(world),
            "op": op,
            "request": request,
            "response": {"body": outcome.body, "status": outcome.status},
        })
    return {
        "contract": receipt.TRACE_CONTRACT,
        "final": receipt.observe(world),
        "initial": initial,
        "steps": steps,
    }


def freeze_public_seeds():
    specs = [
        ("zero", 1000, 0, 4),
        ("one", 1001, 1, 4),
        ("two", 1002, 2, 4),
        ("three", 1003, 3, 4),
        ("four", 1004, 4, 4),
        ("five", 1005, 5, 4),
        ("six", 1006, 6, 4),
        ("seven", 1007, 7, 4),
        ("odd-17", 1017, 17, 4),
        ("old-dispatch-100003", 100003, 100003, 4),
        ("flagship-1048579", 1048579, 1048579, 4),
    ]
    seeds = []
    for name, seed, count, queries in specs:
        digest = oracle.fixture_digest(seed, count, queries)
        seeds.append({"count": count, "digest": digest, "name": name,
                      "queries": queries, "seed": seed})
        print(f"seed {name}: {digest}", file=sys.stderr)
    manifest = {
        "frozen": True,
        "generator": "dispatch-live-fixture/1",
        "prng": "splitmix64",
        "schema": "slime-dispatch-live-public-seeds/1",
        "seeds": seeds,
    }
    write_json(HERE / "live_public_seeds.json", manifest)
    return manifest


def freeze_examples():
    location = {"capacity": 1, "closed": 0, "id": 0, "version": 0, "x": 10, "y": 10}
    snapshot = {"generation": 0, "locations": [location], "tick_seq": 0}
    query = {"radius": 0, "x": 10, "y": 10}
    selection = oracle.rank_locations(snapshot, query)
    tick = {"count": 1, "events": [{"dx": 1, "dy": 0, "id": 0, "kind": "move"}],
            "generation": 0, "seq": 1}
    raster = {"mode": "cpu_reference", "profile": "exact",
              "sha256": hashlib.sha256(bytes(8 * 8 * 3)).hexdigest()}
    frame = oracle.build_frame(snapshot, query, frame_id=0, width=8, height=8, raster=raster)
    reserve = {"generation": 0, "id": 1, "point": 0, "radius": 0,
               "version": 0, "x": 10, "y": 10}
    world = receipt.World(snapshot)
    reserve_outcome = receipt.apply_reserve(world, reserve)
    cancel = {"generation": 1, "id": 1}
    cancel_outcome = receipt.apply_cancel(world, cancel)
    trace = trace_for(snapshot, [("reserve", reserve), ("cancel", cancel)])
    examples = {
        "cancel_receipt": {"body": cancel_outcome.body, "status": cancel_outcome.status},
        "cancel_request": cancel,
        "failure": {"body": oracle.canonical_json(oracle.failure_object("stale_version")),
                    "status": oracle.FAILURES["stale_version"]},
        "frame": frame,
        "location": location,
        "observation": receipt.observe(world),
        "query": query,
        "reserve_receipt": {"body": reserve_outcome.body, "status": reserve_outcome.status},
        "reserve_request": reserve,
        "schema": "dispatch-live-examples/1",
        "selection": selection,
        "snapshot": snapshot,
        "tick": tick,
        "trace": trace,
    }
    write_json(ROOT / "apps/dispatch/live/examples.json", examples)
    return examples


def freeze_holdouts():
    folder = HERE / "live_holdouts"
    cases = {}

    # h01: hand-written expected order over IDs 0, 9, 7, 11, 4294967295.
    h01_snapshot = {
        "generation": 12, "tick_seq": 4,
        "locations": [
            {"capacity": 1, "closed": 0, "id": 4294967295, "version": 1, "x": 10, "y": 11},
            {"capacity": 1, "closed": 0, "id": 11, "version": 0, "x": 11, "y": 10},
            {"capacity": 0, "closed": 0, "id": 3, "version": 0, "x": 10, "y": 10},
            {"capacity": 1, "closed": 0, "id": 7, "version": 0, "x": 9, "y": 10},
            {"capacity": 2, "closed": 1, "id": 5, "version": 8, "x": 10, "y": 10},
            {"capacity": 1, "closed": 0, "id": 9, "version": 2, "x": 10, "y": 10},
            {"capacity": 1, "closed": 0, "id": 0, "version": 0, "x": 10, "y": 10},
            {"capacity": 1, "closed": 0, "id": 2, "version": 0, "x": 12, "y": 10},
        ],
    }
    h01_query = {"radius": 1, "x": 10, "y": 10}
    h01_expected = {
        "generation": 12,
        "query": h01_query,
        "results": [
            {"distance_squared": 0, "id": 0},
            {"distance_squared": 0, "id": 9},
            {"distance_squared": 1, "id": 7},
            {"distance_squared": 1, "id": 11},
            {"distance_squared": 1, "id": 4294967295},
        ],
        "tick_seq": 4,
    }
    cases["h01_selection_ties"] = {
        "expected": h01_expected, "kind": "selection", "name": "h01_selection_ties",
        "query": h01_query, "snapshot": h01_snapshot,
    }

    # h02: hand-written wide-integer boundary at radius 46340.
    h02_snapshot = {
        "generation": 0, "tick_seq": 0,
        "locations": [
            {"capacity": 1, "closed": 0, "id": 2, "version": 0, "x": 32767, "y": 32767},
            {"capacity": 1, "closed": 0, "id": 1, "version": 0, "x": 0, "y": 0},
            {"capacity": 1, "closed": 0, "id": 4, "version": 0, "x": 0, "y": 32767},
            {"capacity": 1, "closed": 0, "id": 3, "version": 0, "x": 32767, "y": 0},
        ],
    }
    h02_query = {"radius": 46340, "x": 0, "y": 0}
    h02_expected = {
        "generation": 0,
        "query": h02_query,
        "results": [
            {"distance_squared": 0, "id": 1},
            {"distance_squared": 1073676289, "id": 3},
            {"distance_squared": 1073676289, "id": 4},
            {"distance_squared": 2147352578, "id": 2},
        ],
        "tick_seq": 0,
    }
    cases["h02_selection_boundary"] = {
        "expected": h02_expected, "kind": "selection", "name": "h02_selection_boundary",
        "query": h02_query, "snapshot": h02_snapshot,
    }

    # h03: hand-written tick reflection and failure cases against one snapshot.
    h03_initial = {
        "generation": 10, "tick_seq": 5,
        "locations": [
            {"capacity": 1, "closed": 0, "id": 0, "version": 0, "x": 0, "y": 0},
            {"capacity": 2, "closed": 0, "id": 5, "version": 3, "x": 100, "y": 200},
            {"capacity": 1, "closed": 0, "id": 1, "version": 7, "x": 32767, "y": 32767},
        ],
    }
    good_tick = {
        "count": 3,
        "events": [
            {"dx": -1, "dy": 32768, "id": 0, "kind": "move"},
            {"dx": 1, "dy": -65535, "id": 1, "kind": "move"},
            {"capacity": 9, "closed": 1, "id": 5, "kind": "capacity"},
        ],
        "generation": 10,
        "seq": 6,
    }
    h03_expected = {
        "generation": 11, "tick_seq": 6,
        "locations": [
            {"capacity": 1, "closed": 0, "id": 0, "version": 1, "x": 1, "y": 32766},
            {"capacity": 1, "closed": 0, "id": 1, "version": 8, "x": 32766, "y": 32766},
            {"capacity": 9, "closed": 1, "id": 5, "version": 4, "x": 100, "y": 200},
        ],
    }
    cases["h03_ticks"] = {
        "kind": "tick",
        "name": "h03_ticks",
        "snapshot": h03_initial,
        "items": [
            {"expected": h03_expected, "tick": good_tick},
            {"failure": "repeated_tick",
             "tick": {"count": 0, "events": [], "generation": 10, "seq": 5}},
            {"failure": "truncated_tick",
             "tick": {"count": 0, "events": [], "generation": 10, "seq": 7}},
            {"failure": "truncated_tick",
             "tick": {"count": 1, "events": [], "generation": 10, "seq": 6}},
            {"failure": "stale_generation",
             "tick": {"count": 0, "events": [], "generation": 9, "seq": 6}},
            {"failure": "duplicate_tick_target",
             "tick": {"count": 2, "events": [
                 {"dx": 1, "dy": 0, "id": 0, "kind": "move"},
                 {"dx": 1, "dy": 0, "id": 0, "kind": "move"}],
                 "generation": 10, "seq": 6}},
            {"failure": "unknown_location",
             "tick": {"count": 1, "events": [
                 {"dx": 1, "dy": 0, "id": 99, "kind": "move"}],
                 "generation": 10, "seq": 6}},
        ],
    }

    # h04: logical frame plus exact raster evidence and rejection cases.
    h04_snapshot = {
        "generation": 3, "tick_seq": 2,
        "locations": [
            {"capacity": 1, "closed": 0, "id": 11, "version": 1, "x": 11, "y": 10},
            {"capacity": 1, "closed": 0, "id": 7, "version": 0, "x": 9, "y": 10},
        ],
    }
    h04_query = {"radius": 1, "x": 10, "y": 10}
    raster_sha = hashlib.sha256(bytes(4 * 4 * 3)).hexdigest()
    frame = oracle.build_frame(
        h04_snapshot, h04_query, frame_id=5, width=4, height=4,
        raster={"mode": "cpu_reference", "profile": "exact", "sha256": raster_sha})
    rejects = []
    wrong = copy.deepcopy(frame)
    wrong["selected_ids"] = [11, 7]
    rejects.append({"code": "LOGICAL_FRAME_MISMATCH", "frame": wrong})
    wrong = copy.deepcopy(frame)
    wrong["state_sha256"] = "0" * 64
    rejects.append({"code": "LOGICAL_FRAME_MISMATCH", "frame": wrong})
    wrong = copy.deepcopy(frame)
    wrong["raster"]["sha256"] = "0" * 64
    rejects.append({"code": "RASTER_MISMATCH", "frame": wrong})
    wrong = copy.deepcopy(frame)
    wrong["raster"]["profile"] = "loose"
    rejects.append({"code": "UNREGISTERED_TOLERANCE", "frame": wrong})
    cases["h04_frame"] = {
        "frame": frame, "kind": "frame", "name": "h04_frame", "query": h04_query,
        "raster_sha256": raster_sha, "reject": rejects, "snapshot": h04_snapshot,
    }

    # h05: correct evidence plus double-reservation and hidden intermediate faults.
    h05_initial = {
        "generation": 0, "tick_seq": 0,
        "locations": [
            {"capacity": 1, "closed": 0, "id": 7, "version": 0, "x": 9, "y": 10},
            {"capacity": 1, "closed": 0, "id": 11, "version": 0, "x": 11, "y": 10},
            {"capacity": 0, "closed": 0, "id": 3, "version": 0, "x": 10, "y": 10},
        ],
    }
    reserve1 = {"generation": 0, "id": 1, "point": 7, "radius": 1,
                "version": 0, "x": 10, "y": 10}
    reserve2 = {"generation": 0, "id": 2, "point": 7, "radius": 1,
                "version": 0, "x": 10, "y": 10}
    cancel1 = {"generation": 1, "id": 1}
    h05_trace = trace_for(h05_initial, [
        ("reserve", reserve1), ("reserve", reserve1), ("reserve", reserve2),
        ("cancel", cancel1), ("cancel", cancel1),
    ])
    reject_trace = copy.deepcopy(h05_trace)
    reject_trace["steps"][2]["response"] = {
        "body": '{"generation":2,"id":2,"point":7,"version":2}', "status": 201}
    rejects = [{"code": "DOUBLE_RESERVATION", "trace": reject_trace}]
    hidden = copy.deepcopy(h05_trace)
    for location in hidden["steps"][0]["observation"]["locations"]:
        if location["id"] == 7:
            location["version"] = 2
    rejects.append({"code": "INTERMEDIATE_STATE_MISMATCH", "trace": hidden})
    cases["h05_receipt_trace"] = {
        "kind": "trace", "name": "h05_receipt_trace", "reject": rejects,
        "trace": h05_trace,
    }

    # h06: stale generation rejection and recovery, plus accepted-stale fault.
    h06_initial = {
        "generation": 5, "tick_seq": 0,
        "locations": [
            {"capacity": 1, "closed": 0, "id": 7, "version": 0, "x": 9, "y": 10},
        ],
    }
    stale = {"generation": 4, "id": 1, "point": 7, "radius": 1,
             "version": 0, "x": 10, "y": 10}
    fresh = {"generation": 5, "id": 1, "point": 7, "radius": 1,
             "version": 0, "x": 10, "y": 10}
    h06_trace = trace_for(h06_initial, [("reserve", stale), ("reserve", fresh)])
    stale_trace = copy.deepcopy(h06_trace)
    stale_trace["steps"][0]["response"] = {
        "body": '{"generation":6,"id":1,"point":7,"version":1}', "status": 201}
    cases["h06_receipt_stale"] = {
        "kind": "trace", "name": "h06_receipt_stale",
        "reject": [{"code": "STALE_GENERATION_ACCEPTED", "trace": stale_trace}],
        "trace": h06_trace,
    }

    manifest_cases = []
    for name, case in sorted(cases.items()):
        relative = f"live_holdouts/{name}.json"
        path = HERE / relative
        write_json(path, case)
        raw = path.read_bytes()
        manifest_cases.append({
            "file": relative,
            "name": name,
            "sha256": hashlib.sha256(raw).hexdigest(),
        })
        print(f"holdout {name}: {hashlib.sha256(raw).hexdigest()}", file=sys.stderr)
    manifest = {
        "cases": manifest_cases,
        "custodian": "independent-review",
        "schema": "slime-dispatch-live-holdout-manifest/1",
        "sealed": True,
    }
    write_json(folder / "manifest.json", manifest)
    return manifest


if __name__ == "__main__":
    freeze_public_seeds()
    freeze_examples()
    freeze_holdouts()
