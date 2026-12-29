"""Independent acceptance checks for the Dispatch Live oracle first (F01).

Run from the repository root:
    python3 -B bench/v008/oracle/test_live_oracle.py -v
"""
import ast
import copy
from itertools import combinations, permutations
import hashlib
import json
from pathlib import Path
import sys
import tomllib
import unittest

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
sys.path.insert(0, str(HERE))

import live_oracle as oracle
import live_receipt as receipt


def literal_selection(snapshot, query):
    """A second, deliberately plain reading of the contract definition."""
    radius2 = query["radius"] * query["radius"]
    found = []
    for point in snapshot["locations"]:
        if point["closed"] != 0 or point["capacity"] == 0:
            continue
        dx = point["x"] - query["x"]
        dy = point["y"] - query["y"]
        distance = dx * dx + dy * dy
        if distance <= radius2:
            found.append((distance, point["id"]))
    found.sort()
    return [{"distance_squared": distance, "id": ident} for distance, ident in found[:8]]


def trace_from_operations(initial, operations):
    world = receipt.World(initial)
    steps = []
    for op, request in operations:
        if op == "reserve":
            outcome = receipt.apply_reserve(world, request)
        elif op == "cancel":
            outcome = receipt.apply_cancel(world, request)
        elif op == "tick":
            outcome = receipt.apply_tick(world, request)
        else:
            raise ValueError(op)
        steps.append({
            "observation": receipt.observe(world),
            "op": op,
            "request": request,
            "response": {"body": outcome.body, "status": outcome.status},
        })
    return {
        "contract": "dispatch-live-receipt-trace/1",
        "final": receipt.observe(world),
        "initial": initial,
        "steps": steps,
    }


class ContractTests(unittest.TestCase):
    def test_contract_constants_agree_with_oracle(self):
        contract = tomllib.loads((ROOT / "apps/dispatch/live/contract.toml").read_text())
        self.assertEqual(contract["contract"], "slime.dispatch_live")
        self.assertEqual(contract["contract_version"], oracle.CONTRACT_VERSION)
        self.assertEqual(contract["schema"], oracle.SCHEMA)
        limits = contract["limits"]
        self.assertEqual(limits["id_max"], oracle.U32_MAX)
        self.assertEqual(limits["u64_max"], oracle.U64_MAX)
        self.assertEqual(limits["coord_min"], 0)
        self.assertEqual(limits["coord_max"], oracle.COORD_MAX)
        self.assertEqual(limits["capacity_min"], 0)
        self.assertEqual(limits["capacity_max"], oracle.U32_MAX)
        self.assertEqual(limits["radius_min"], 0)
        self.assertEqual(limits["radius_max"], oracle.RADIUS_MAX)
        self.assertEqual(limits["i32_min"], oracle.I32_MIN)
        self.assertEqual(limits["i32_max"], oracle.I32_MAX)
        self.assertEqual(limits["top_k"], oracle.TOP_K)
        self.assertEqual(limits["tick_period"], oracle.TICK_PERIOD)
        self.assertEqual(limits["frame_min"], oracle.FRAME_MIN)
        self.assertEqual(limits["frame_max"], oracle.FRAME_MAX)
        self.assertEqual(limits["request_id_min"], oracle.REQUEST_ID_MIN)
        self.assertEqual(limits["version_max"], oracle.U32_MAX)
        self.assertEqual(limits["generation_max"], oracle.U64_MAX)
        self.assertEqual(contract["failures"], oracle.FAILURES)
        self.assertEqual(contract["render"]["logical"], "exact")
        self.assertEqual(contract["render"]["reference_mode"], "cpu_reference")
        self.assertEqual(contract["render"]["tolerance_profiles"], oracle.TOLERANCE_PROFILES)
        self.assertEqual(contract["checker"]["diagnostics"], sorted(contract["checker"]["diagnostics"]))
        self.assertEqual(set(contract["checker"]["diagnostics"]), oracle.CHECKER_DIAGNOSTICS)
        self.assertEqual(contract["references"]["public_seeds"],
                         "bench/v008/oracle/live_public_seeds.json")
        self.assertEqual(contract["references"]["holdouts"],
                         "bench/v008/oracle/live_holdouts/manifest.json")
        self.assertEqual(contract["references"]["examples"],
                         "apps/dispatch/live/examples.json")

    def test_examples_follow_the_contract(self):
        examples = json.loads((ROOT / "apps/dispatch/live/examples.json").read_text())
        self.assertEqual(examples["schema"], "dispatch-live-examples/1")
        location = oracle.validate_location(examples["location"])
        query = oracle.validate_query(examples["query"])
        snapshot = oracle.validate_snapshot(examples["snapshot"])
        self.assertEqual(snapshot["locations"], [location])
        self.assertEqual(oracle.rank_locations(snapshot, query), examples["selection"])
        moved = oracle.apply_tick(snapshot, examples["tick"])
        self.assertEqual(moved["generation"], 1)
        self.assertEqual(moved["tick_seq"], 1)
        frame = oracle.build_frame(snapshot, query, frame_id=0, width=8, height=8,
                                   raster=examples["frame"]["raster"])
        self.assertEqual(frame, examples["frame"])
        self.assertEqual(oracle.check_frame(snapshot, query, frame), True)
        reserve = receipt.validate_reserve_request(examples["reserve_request"])
        world = receipt.World(snapshot)
        outcome = receipt.apply_reserve(world, reserve)
        self.assertEqual(outcome.status, examples["reserve_receipt"]["status"])
        self.assertEqual(outcome.body, examples["reserve_receipt"]["body"])
        cancel = receipt.validate_cancel_request(examples["cancel_request"])
        outcome = receipt.apply_cancel(world, cancel)
        self.assertEqual(outcome.status, examples["cancel_receipt"]["status"])
        self.assertEqual(outcome.body, examples["cancel_receipt"]["body"])
        self.assertEqual(examples["observation"], receipt.observe(world))
        self.assertEqual(receipt.canonical_json(oracle.failure_object("stale_version")),
                         examples["failure"]["body"])
        self.assertEqual(oracle.FAILURES["stale_version"], examples["failure"]["status"])
        receipt.check_trace(examples["trace"])


class OracleFormatTests(unittest.TestCase):
    def test_tiny_oracle_example_and_no_sentinel(self):
        points = [
            {"capacity": 0, "closed": 0, "id": 3, "version": 0, "x": 10, "y": 10},
            {"capacity": 1, "closed": 0, "id": 11, "version": 0, "x": 11, "y": 10},
            {"capacity": 1, "closed": 0, "id": 7, "version": 0, "x": 9, "y": 10},
            {"capacity": 1, "closed": 1, "id": 5, "version": 0, "x": 10, "y": 10},
        ]
        query = {"radius": 1, "x": 10, "y": 10}
        for ordering in (points, points[1:] + points[:1], points[::-1]):
            snapshot = {"generation": 4, "locations": ordering, "tick_seq": 2}
            result = oracle.rank_locations(snapshot, query)
            self.assertEqual(result["generation"], 4)
            self.assertEqual(result["tick_seq"], 2)
            self.assertEqual(result["query"], query)
            self.assertEqual(result["results"], [
                {"distance_squared": 1, "id": 7},
                {"distance_squared": 1, "id": 11},
            ])
        zeros = {
            "generation": 0, "tick_seq": 0,
            "locations": [{"capacity": 1, "closed": 0, "id": 0, "version": 0, "x": 0, "y": 0}],
        }
        self.assertEqual(oracle.rank_locations(zeros, {"radius": 0, "x": 0, "y": 0})["results"],
                         [{"distance_squared": 0, "id": 0}])
        top = {
            "generation": 0, "tick_seq": 0,
            "locations": [{"capacity": 1, "closed": 0, "id": oracle.U32_MAX, "version": 0,
                           "x": 32767, "y": 32767}],
        }
        result = oracle.rank_locations(top, {"radius": 0, "x": 32767, "y": 32767})
        self.assertEqual(result["results"], [{"distance_squared": 0, "id": oracle.U32_MAX}])
        empty = oracle.rank_locations({"generation": 0, "tick_seq": 0, "locations": []}, query)
        self.assertEqual(empty["results"], [])

    def test_wide_integer_boundaries_and_malformed_inputs(self):
        corner_a = {"capacity": 1, "closed": 0, "id": 1, "version": 0, "x": 0, "y": 0}
        corner_b = {"capacity": 1, "closed": 0, "id": 2, "version": 0, "x": 32767, "y": 32767}
        snapshot = {"generation": 0, "locations": [corner_a, corner_b], "tick_seq": 0}
        self.assertEqual(oracle.rank_locations(snapshot, {"radius": 46339, "x": 0, "y": 0})["results"],
                         [{"distance_squared": 0, "id": 1}])
        self.assertEqual(oracle.rank_locations(snapshot, {"radius": 46340, "x": 0, "y": 0})["results"],
                         [{"distance_squared": 0, "id": 1},
                          {"distance_squared": 2147352578, "id": 2}])
        # Inclusive boundary and one unit outside.
        probe = {"capacity": 1, "closed": 0, "id": 9, "version": 0, "x": 3, "y": 4}
        probe_snap = {"generation": 0, "locations": [probe], "tick_seq": 0}
        self.assertEqual(len(oracle.rank_locations(probe_snap, {"radius": 5, "x": 0, "y": 0})["results"]), 1)
        self.assertEqual(oracle.rank_locations(probe_snap, {"radius": 4, "x": 0, "y": 0})["results"], [])
        # The maximum possible squared distance is 2,147,352,578, not 2^31.
        self.assertEqual(32767 * 32767 * 2, 2147352578)
        self.assertEqual(len(oracle.rank_locations(snapshot, {
            "radius": 65535, "x": 32767, "y": 0})["results"]), 2)

        bad_locations = [
            dict(corner_a, x=-1), dict(corner_a, x=32768), dict(corner_a, y=-1),
            dict(corner_a, y=32768), dict(corner_a, id=-1), dict(corner_a, id=oracle.U32_MAX + 1),
            dict(corner_a, capacity=-1), dict(corner_a, capacity=oracle.U32_MAX + 1),
            dict(corner_a, closed=2), dict(corner_a, closed=-1), dict(corner_a, closed=True),
            dict(corner_a, version=-1), dict(corner_a, version=oracle.U32_MAX + 1),
            dict(corner_a, x=1.0), dict(corner_a, x="0"), dict(corner_a, id=True),
            {k: v for k, v in corner_a.items() if k != "x"},
            dict(corner_a, extra=0),
        ]
        for loc in bad_locations:
            with self.subTest(loc=loc), self.assertRaises(oracle.LiveError):
                oracle.validate_location(loc)
        bad_queries = [
            {"radius": 0, "x": -1, "y": 0}, {"radius": 0, "x": 32768, "y": 0},
            {"radius": 0, "x": 0, "y": -1}, {"radius": 0, "x": 0, "y": 32768},
            {"radius": -1, "x": 0, "y": 0}, {"radius": 65536, "x": 0, "y": 0},
            {"radius": True, "x": 0, "y": 0}, {"radius": 0, "x": 0},
            {"radius": 0, "x": 0, "y": 0, "z": 0},
        ]
        for query in bad_queries:
            with self.subTest(query=query), self.assertRaises(oracle.LiveError):
                oracle.validate_query(query)
        for snap in (
            {"generation": -1, "locations": [], "tick_seq": 0},
            {"generation": 0, "locations": [], "tick_seq": -1},
            {"generation": True, "locations": [], "tick_seq": 0},
            {"generation": 0, "locations": [corner_a, dict(corner_a)], "tick_seq": 0},
            {"generation": 0, "locations": [], "tick_seq": 0, "extra": 0},
        ):
            with self.subTest(snap=snap), self.assertRaises(oracle.LiveError) as caught:
                oracle.validate_snapshot(snap)
            if snap.get("locations") == [corner_a, dict(corner_a)]:
                self.assertEqual(caught.exception.code, "duplicate_location_id")

    def test_top_eight_and_lane_tail_mutant(self):
        locations = [
            {"capacity": 1, "closed": 0, "id": i, "version": 0, "x": i, "y": 0}
            for i in range(12)
        ]
        snapshot = {"generation": 0, "locations": locations, "tick_seq": 0}
        query = {"radius": 100, "x": 0, "y": 0}
        result = oracle.rank_locations(snapshot, query)
        self.assertEqual([row["id"] for row in result["results"]], list(range(8)))
        self.assertEqual(len(result["results"]), 8)
        oracle.check_selection(snapshot, query, result)
        # A lane implementation that drops the remainder is wrong even when the tail wins.
        points = [
            {"capacity": 1, "closed": 0, "id": 10, "version": 0, "x": 100, "y": 0},
            {"capacity": 1, "closed": 0, "id": 11, "version": 0, "x": 90, "y": 0},
            {"capacity": 1, "closed": 0, "id": 12, "version": 0, "x": 80, "y": 0},
            {"capacity": 1, "closed": 0, "id": 13, "version": 0, "x": 70, "y": 0},
            {"capacity": 1, "closed": 0, "id": 14, "version": 0, "x": 1, "y": 0},
        ]
        lane_snap = {"generation": 1, "locations": points, "tick_seq": 0}
        lane_query = {"radius": 200, "x": 0, "y": 0}
        lane_width = 4
        kept = points[:len(points) - (len(points) % lane_width)]
        lane_result = oracle.rank_locations(
            {"generation": 1, "locations": kept, "tick_seq": 0}, lane_query)
        lane_result = dict(lane_result, generation=1, tick_seq=0, query=lane_query)
        with self.assertRaises(oracle.LiveError) as caught:
            oracle.check_selection(lane_snap, lane_query, lane_result)
        self.assertEqual(caught.exception.code, "MISSING_RESULT")
        self.assertNotIn(14, [row["id"] for row in lane_result["results"]])

    def test_tie_reversal_mutant(self):
        points = [
            {"capacity": 1, "closed": 0, "id": 7, "version": 0, "x": 9, "y": 10},
            {"capacity": 1, "closed": 0, "id": 11, "version": 0, "x": 11, "y": 10},
        ]
        snapshot = {"generation": 0, "locations": points, "tick_seq": 0}
        query = {"radius": 1, "x": 10, "y": 10}
        good = oracle.rank_locations(snapshot, query)
        oracle.check_selection(snapshot, query, good)
        bad = copy.deepcopy(good)
        bad["results"].reverse()
        with self.assertRaises(oracle.LiveError) as caught:
            oracle.check_selection(snapshot, query, bad)
        self.assertEqual(caught.exception.code, "TIE_ORDER")

    def test_ticks_reflect_and_validate(self):
        initial = {
            "generation": 7,
            "locations": [
                {"capacity": 1, "closed": 0, "id": 0, "version": 0, "x": 0, "y": 32767},
                {"capacity": 2, "closed": 0, "id": 5, "version": 4, "x": 100, "y": 200},
                {"capacity": 2, "closed": 1, "id": 9, "version": 7, "x": 10, "y": 10},
            ],
            "tick_seq": 3,
        }
        tick = {
            "count": 3,
            "events": [
                {"dx": -1, "dy": 1, "id": 0, "kind": "move"},
                {"dx": 65534, "dy": -65535, "id": 5, "kind": "move"},
                {"capacity": 9, "closed": 0, "id": 9, "kind": "capacity"},
            ],
            "generation": 7,
            "seq": 4,
        }
        moved = oracle.apply_tick(initial, tick)
        self.assertEqual(moved["generation"], 8)
        self.assertEqual(moved["tick_seq"], 4)
        by_id = {row["id"]: row for row in moved["locations"]}
        self.assertEqual((by_id[0]["x"], by_id[0]["y"], by_id[0]["version"]), (1, 32766, 1))
        self.assertEqual((by_id[5]["x"], by_id[5]["y"]), (100, 199))
        self.assertEqual((by_id[5]["version"],), (5,))
        self.assertEqual((by_id[9]["capacity"], by_id[9]["closed"], by_id[9]["version"]), (9, 0, 8))
        self.assertEqual(initial["locations"][0]["x"], 0)
        # Reflection over the whole legal line.
        for value in range(0, 32768):
            reflected = oracle.reflect(value)
            self.assertEqual(oracle.reflect(reflected), reflected)
            self.assertEqual(oracle.reflect(value + 65534), reflected)
        self.assertEqual(oracle.reflect(-1), 1)
        self.assertEqual(oracle.reflect(32768), 32766)
        # Failures are structured and do not apply partially.
        bad_ticks = [
            (dict(tick, seq=3), "repeated_tick"),
            (dict(tick, seq=6), "truncated_tick"),
            (dict(tick, count=2), "truncated_tick"),
            (dict(tick, generation=6), "stale_generation"),
            (dict(tick, events=[{"dx": 1, "dy": 0, "id": 99, "kind": "move"}], count=1),
             "unknown_location"),
            (dict(tick, events=[{"dx": 1, "dy": 0, "id": 0, "kind": "move"},
                                {"dx": 1, "dy": 0, "id": 0, "kind": "move"}], count=2),
             "duplicate_tick_target"),
        ]
        for bad, code in bad_ticks:
            with self.subTest(code=code, bad=bad), self.assertRaises(oracle.LiveError) as caught:
                oracle.apply_tick(initial, bad)
            self.assertEqual(caught.exception.code, code)
        overflow = copy.deepcopy(initial)
        overflow["locations"][0]["version"] = oracle.U32_MAX
        with self.assertRaises(oracle.LiveError) as caught:
            oracle.apply_tick(overflow, tick)
        self.assertEqual(caught.exception.code, "version_overflow")

    def test_frames_check_logical_state_and_declared_tolerances(self):
        snapshot = {
            "generation": 2,
            "locations": [
                {"capacity": 1, "closed": 0, "id": 7, "version": 1, "x": 9, "y": 10},
                {"capacity": 1, "closed": 0, "id": 11, "version": 0, "x": 11, "y": 10},
            ],
            "tick_seq": 1,
        }
        query = {"radius": 1, "x": 10, "y": 10}
        raster_sha = hashlib.sha256(bytes(8 * 8 * 3)).hexdigest()
        frame = oracle.build_frame(snapshot, query, frame_id=3, width=8, height=8,
                                   raster={"mode": "cpu_reference", "profile": "exact",
                                           "sha256": raster_sha})
        self.assertEqual(frame["selected_ids"], [7, 11])
        self.assertEqual(frame["state_sha256"], oracle.snapshot_digest(snapshot))
        self.assertTrue(oracle.check_frame(snapshot, query, frame, raster_sha))
        wrong = copy.deepcopy(frame)
        wrong["selected_ids"] = [11, 7]
        with self.assertRaises(oracle.LiveError) as caught:
            oracle.check_frame(snapshot, query, wrong, raster_sha)
        self.assertEqual(caught.exception.code, "LOGICAL_FRAME_MISMATCH")
        wrong = copy.deepcopy(frame)
        wrong["raster"]["sha256"] = "0" * 64
        with self.assertRaises(oracle.LiveError) as caught:
            oracle.check_frame(snapshot, query, wrong, raster_sha)
        self.assertEqual(caught.exception.code, "RASTER_MISMATCH")
        wrong = copy.deepcopy(frame)
        wrong["raster"]["profile"] = "loose"
        with self.assertRaises(oracle.LiveError) as caught:
            oracle.check_frame(snapshot, query, wrong, raster_sha)
        self.assertEqual(caught.exception.code, "UNREGISTERED_TOLERANCE")


class ExhaustiveZeroToSevenTests(unittest.TestCase):
    UNIVERSE = [
        {"capacity": 1, "closed": 0, "id": 0, "version": 0, "x": 0, "y": 0},
        {"capacity": 1, "closed": 0, "id": 1, "version": 3, "x": 10, "y": 10},
        {"capacity": 0, "closed": 0, "id": 3, "version": 1, "x": 10, "y": 10},
        {"capacity": 1, "closed": 0, "id": 7, "version": 0, "x": 9, "y": 10},
        {"capacity": 1, "closed": 0, "id": 11, "version": 0, "x": 11, "y": 10},
        {"capacity": 2, "closed": 1, "id": 5, "version": 7, "x": 10, "y": 10},
        {"capacity": 1, "closed": 0, "id": 4294967295, "version": 42, "x": 32767, "y": 32767},
    ]
    QUERIES = [
        {"radius": 0, "x": 0, "y": 0},
        {"radius": 0, "x": 10, "y": 10},
        {"radius": 0, "x": 32767, "y": 32767},
        {"radius": 1, "x": 10, "y": 10},
        {"radius": 1, "x": 9, "y": 10},
        {"radius": 2, "x": 10, "y": 10},
        {"radius": 65535, "x": 10, "y": 10},
        {"radius": 65535, "x": 0, "y": 0},
    ]

    def test_exhaustive_zero_to_seven(self):
        checked = 0
        by_size = {}
        for size in range(0, 8):
            for subset in combinations(self.UNIVERSE, size):
                expected_by_query = {}
                for query in self.QUERIES:
                    snapshot = {"generation": size * 17, "locations": list(subset), "tick_seq": size}
                    expected = literal_selection(snapshot, query)
                    result = oracle.rank_locations(snapshot, query)
                    self.assertEqual(result["results"], expected)
                    self.assertEqual(result["generation"], size * 17)
                    self.assertEqual(result["tick_seq"], size)
                    self.assertEqual(result["query"], query)
                    oracle.check_selection(snapshot, query, result)
                    expected_by_query[tuple(sorted(query.items()))] = expected
                for order in permutations(subset):
                    snapshot = {"generation": size * 17, "locations": list(order), "tick_seq": size}
                    for query in self.QUERIES:
                        result = oracle.rank_locations(snapshot, query)
                        expected = expected_by_query[tuple(sorted(query.items()))]
                        self.assertEqual(result["results"], expected)
                        checked += 1
                        by_size[size] = by_size.get(size, 0) + 1
        total_permutations = sum(len(list(permutations(self.UNIVERSE, n))) for n in range(8))
        self.assertEqual(total_permutations, 13700)
        self.assertEqual(checked, total_permutations * len(self.QUERIES))

    def test_exhaustive_zero_to_seven_tick_movement(self):
        for size in range(0, 8):
            for subset in combinations(self.UNIVERSE, size):
                events = [
                    {"dx": 32767 - point["x"] + 1, "dy": -point["y"], "id": point["id"], "kind": "move"}
                    for point in subset
                ]
                snapshot = {"generation": size, "locations": list(reversed(subset)), "tick_seq": 0}
                tick = {"count": len(events), "events": events, "generation": size, "seq": 1}
                moved = oracle.apply_tick(snapshot, tick)
                self.assertEqual(moved["generation"], size + 1)
                self.assertEqual(moved["tick_seq"], 1)
                moved_by_id = {row["id"]: row for row in moved["locations"]}
                for original in subset:
                    row = moved_by_id[original["id"]]
                    # x + dx is 32768 before reflection; y + (-y) is zero.
                    self.assertEqual(row["x"], 32766)
                    self.assertEqual(row["y"], 0)
                    self.assertEqual(row["version"], original["version"] + 1)


class ReceiptTests(unittest.TestCase):
    def initial(self, generation=0):
        return {
            "generation": generation,
            "locations": [
                {"capacity": 1, "closed": 0, "id": 7, "version": 0, "x": 9, "y": 10},
                {"capacity": 1, "closed": 0, "id": 11, "version": 0, "x": 11, "y": 10},
                {"capacity": 0, "closed": 0, "id": 3, "version": 0, "x": 10, "y": 10},
                {"capacity": 2, "closed": 1, "id": 5, "version": 0, "x": 10, "y": 10},
            ],
            "tick_seq": 0,
        }

    def reserve_request(self, request_id=1, point=7, version=0, generation=0):
        return {"generation": generation, "id": request_id, "point": point, "radius": 1,
                "version": version, "x": 10, "y": 10}

    def test_reserve_cancel_and_idempotency(self):
        initial = self.initial()
        operations = [
            ("reserve", self.reserve_request()),
            ("cancel", {"generation": 1, "id": 1}),
            ("cancel", {"generation": 99, "id": 1}),
            ("reserve", self.reserve_request()),
        ]
        trace = trace_from_operations(initial, operations)
        receipt.check_trace(trace)
        self.assertEqual(trace["steps"][0]["response"]["body"],
                         '{"generation":1,"id":1,"point":7,"version":1}')
        self.assertEqual(trace["steps"][1]["response"]["body"],
                         '{"cancelled":true,"generation":2,"id":1,"point":7,"version":2}')
        # Identical retries recover exact receipt bytes; stale cancel repeats still do too.
        self.assertEqual(trace["steps"][2]["response"], trace["steps"][1]["response"])
        self.assertEqual(trace["steps"][3]["response"], trace["steps"][0]["response"])
        self.assertEqual(len(trace["final"]["ledger"]), 2)
        self.assertEqual(trace["final"]["generation"], 2)
        self.assertEqual(trace["final"]["reservations"][0]["cancelled"], 1)
        by_id = {row["id"]: row for row in trace["final"]["locations"]}
        self.assertEqual(by_id[7]["capacity"], 1)
        # Reused key with different content fails and does not mutate.
        mutated = self.reserve_request(point=11)
        world = receipt.World(initial)
        first = receipt.apply_reserve(world, self.reserve_request())
        before = receipt.observe(world)
        second = receipt.apply_reserve(world, mutated)
        self.assertEqual(first.status, 201)
        self.assertEqual(second.status, 409)
        self.assertEqual(second.body, '{"error":"idempotency_mismatch","status":409}')
        self.assertEqual(receipt.observe(world), before)
        # Rejected formats and stale/ineligible inputs give exact canonical failures.
        for bad in (
            dict(self.reserve_request(), id=0),
            dict(self.reserve_request(), id=True),
            dict(self.reserve_request(), radius=65536),
            dict(self.reserve_request(), extra=1),
            {k: v for k, v in self.reserve_request().items() if k != "generation"},
        ):
            with self.subTest(bad=bad), self.assertRaises(oracle.LiveError) as caught:
                receipt.validate_reserve_request(bad)
            self.assertEqual(caught.exception.code, "malformed_request")
        world = receipt.World(initial)
        stale = receipt.apply_reserve(world, self.reserve_request(generation=9))
        self.assertEqual((stale.status, stale.failure_code), (409, "stale_generation"))
        stale_version = receipt.apply_reserve(world, self.reserve_request(version=9))
        self.assertEqual((stale_version.status, stale_version.failure_code), (409, "stale_version"))
        closed = receipt.apply_reserve(world, self.reserve_request(point=5))
        self.assertEqual((closed.status, closed.failure_code), (409, "ineligible"))
        full = receipt.apply_reserve(world, self.reserve_request(point=3))
        self.assertEqual((full.status, full.failure_code), (409, "ineligible"))
        unknown = receipt.apply_reserve(world, self.reserve_request(point=99))
        self.assertEqual((unknown.status, unknown.failure_code), (404, "unknown_location"))
        unknown_cancel = receipt.apply_cancel(world, {"generation": 0, "id": 9})
        self.assertEqual((unknown_cancel.status, unknown_cancel.failure_code), (404, "unknown_reservation"))
        # Request 1 consumes point 7; second buyer at the old version cannot double reserve.
        ok = receipt.apply_reserve(world, self.reserve_request())
        self.assertEqual(ok.status, 201)
        second_buyer = receipt.apply_reserve(world, self.reserve_request(request_id=2))
        self.assertEqual(second_buyer.status, 409)
        self.assertEqual(world.locations[7]["capacity"], 0)

    def test_catches_double_reservation(self):
        initial = self.initial()
        operations = [
            ("reserve", self.reserve_request()),
            ("reserve", self.reserve_request(request_id=2)),
        ]
        good = trace_from_operations(initial, operations)
        receipt.check_trace(good)
        self.assertEqual(good["steps"][1]["response"]["status"], 409)
        mutant = copy.deepcopy(good)
        # A server that lets both racing buyers take the last slot and never goes below zero.
        mutant_step = mutant["steps"][1]
        mutant_step["response"] = {
            "body": '{"generation":2,"id":2,"point":7,"version":2}',
            "status": 201,
        }
        obs = copy.deepcopy(good["steps"][0]["observation"])
        obs["generation"] = 2
        obs["tick_seq"] = 0
        for loc in obs["locations"]:
            if loc["id"] == 7:
                loc["version"] = 2
        obs["ledger"].append({
            "generation": 2, "kind": "reserved", "point": 7, "request_id": 2,
            "seq": 2, "tick_seq": None,
        })
        obs["reservations"].append({
            "cancel_receipt": None, "cancelled": 0, "id": 2, "point": 7,
            "receipt": mutant_step["response"]["body"],
            "request": '{"generation":0,"id":2,"point":7,"radius":1,"version":0,"x":10,"y":10}',
            "status": 201,
        })
        mutant_step["observation"] = obs
        mutant["final"] = copy.deepcopy(obs)
        with self.assertRaises(oracle.LiveError) as caught:
            receipt.check_trace(mutant)
        self.assertEqual(caught.exception.code, "DOUBLE_RESERVATION")

    def test_catches_stale_generation_acceptance(self):
        initial = self.initial(generation=5)
        operations = [("reserve", self.reserve_request(generation=4))]
        good = trace_from_operations(initial, operations)
        receipt.check_trace(good)
        self.assertEqual(good["steps"][0]["response"]["status"], 409)
        self.assertEqual(good["steps"][0]["response"]["body"],
                         '{"error":"stale_generation","status":409}')
        mutant = copy.deepcopy(good)
        step = mutant["steps"][0]
        step["response"] = {"body": '{"generation":6,"id":1,"point":7,"version":1}', "status": 201}
        step["observation"] = copy.deepcopy(good["final"])
        step["observation"]["generation"] = 6
        for loc in step["observation"]["locations"]:
            if loc["id"] == 7:
                loc["capacity"] = 0
                loc["version"] = 1
        step["observation"]["reservations"] = [{
            "cancel_receipt": None, "cancelled": 0, "id": 1, "point": 7,
            "receipt": step["response"]["body"],
            "request": '{"generation":4,"id":1,"point":7,"radius":1,"version":0,"x":10,"y":10}',
            "status": 201,
        }]
        step["observation"]["ledger"] = [{
            "generation": 6, "kind": "reserved", "point": 7, "request_id": 1,
            "seq": 1, "tick_seq": None,
        }]
        mutant["final"] = copy.deepcopy(step["observation"])
        with self.assertRaises(oracle.LiveError) as caught:
            receipt.check_trace(mutant)
        self.assertEqual(caught.exception.code, "STALE_GENERATION_ACCEPTED")

    def test_catches_wrong_intermediate_update_with_correct_final_bytes(self):
        initial = self.initial()
        operations = [
            ("reserve", self.reserve_request()),
            ("cancel", {"generation": 1, "id": 1}),
        ]
        good = trace_from_operations(initial, operations)
        receipt.check_trace(good)
        mutant = copy.deepcopy(good)
        # Responses and final bytes are exactly right. Only the state after reserve is wrong:
        # the first write bumps version by two, the cancellation bumps by zero to hide it.
        for index in range(2):
            self.assertEqual(mutant["steps"][index]["response"],
                             good["steps"][index]["response"])
        self.assertEqual(mutant["final"], good["final"])
        self.assertEqual(receipt.canonical_json(mutant["final"]),
                         receipt.canonical_json(good["final"]))
        for loc in mutant["steps"][0]["observation"]["locations"]:
            if loc["id"] == 7:
                loc["version"] = 2
        with self.assertRaises(oracle.LiveError) as caught:
            receipt.check_trace(mutant)
        self.assertEqual(caught.exception.code, "INTERMEDIATE_STATE_MISMATCH")
        self.assertIn("locations", caught.exception.detail)
        # A final-state-only comparison is fooled; the receipt checker is not.
        self.assertEqual(mutant["final"], good["final"])

    def test_repeat_tick_is_rejected_and_trace_checks_it(self):
        initial = self.initial()
        move = {"count": 1, "events": [{"dx": 1, "dy": 0, "id": 7, "kind": "move"}],
                "generation": 0, "seq": 1}
        repeated = dict(move, generation=1, seq=1)
        operations = [("tick", move), ("tick", repeated)]
        good = trace_from_operations(initial, operations)
        receipt.check_trace(good)
        self.assertEqual(good["steps"][0]["response"]["status"], 200)
        self.assertEqual(good["steps"][1]["response"]["body"],
                         '{"error":"repeated_tick","status":409}')
        truncated = dict(move, generation=0, seq=3)
        world = receipt.World(initial)
        receipt.apply_tick(world, move)
        before = receipt.observe(world)
        bad = receipt.apply_tick(world, truncated)
        self.assertEqual((bad.status, bad.failure_code), (400, "truncated_tick"))
        self.assertEqual(receipt.observe(world), before)


class StrictCanonicalTypeTests(unittest.TestCase):
    def setUp(self):
        self.snapshot = {
            "generation": 0,
            "locations": [
                {"capacity": 1, "closed": 0, "id": 7, "version": 0, "x": 9, "y": 10},
                {"capacity": 1, "closed": 0, "id": 11, "version": 0, "x": 11, "y": 10},
            ],
            "tick_seq": 0,
        }
        self.query = {"radius": 1, "x": 10, "y": 10}

    def test_check_selection_rejects_noncanonical_fields(self):
        good = oracle.rank_locations(self.snapshot, self.query)
        self.assertTrue(oracle.check_selection(self.snapshot, self.query, good))
        bad_queries = [
            {"radius": 1.0, "x": 10, "y": 10},
            {"radius": 1, "x": 10.0, "y": 10},
            {"radius": 1, "x": 10, "y": 10.0},
            {"radius": True, "x": 10, "y": 10},
            {"radius": 1, "x": False, "y": 10},
            {"radius": 1, "x": 10, "y": True},
            {"radius": 1, "x": 10, "y": 10, "extra": 0},
            {"radius": 1, "x": 10},
            [],
        ]
        for bad_query in bad_queries:
            with self.subTest(bad_query=bad_query):
                observed = copy.deepcopy(good)
                observed["query"] = bad_query
                with self.assertRaises(oracle.LiveError) as caught:
                    oracle.check_selection(self.snapshot, self.query, observed)
                self.assertIn(caught.exception.code,
                              ("MALFORMED_RESULT", "RESULT_HEADER_MISMATCH"))
        for field, value in (("generation", 0.0), ("generation", False),
                             ("tick_seq", 0.0), ("tick_seq", False),
                             ("generation", -1), ("tick_seq", -1)):
            with self.subTest(field=field, value=value):
                observed = copy.deepcopy(good)
                observed[field] = value
                with self.assertRaises(oracle.LiveError):
                    oracle.check_selection(self.snapshot, self.query, observed)
        for row in (
            {"distance_squared": 1.0, "id": 7},
            {"distance_squared": 1, "id": 7.0},
            {"distance_squared": True, "id": 7},
            {"distance_squared": 1, "id": False},
            {"distance_squared": -1, "id": 7},
            {"distance_squared": 1, "id": oracle.U32_MAX + 1},
            {"distance_squared": "1", "id": 7},
        ):
            with self.subTest(row=row):
                observed = copy.deepcopy(good)
                observed["results"][0] = row
                with self.assertRaises(oracle.LiveError):
                    oracle.check_selection(self.snapshot, self.query, observed)

    def test_check_frame_rejects_noncanonical_fields(self):
        raster_sha = hashlib.sha256(bytes(8 * 8 * 3)).hexdigest()
        raster = {"mode": "cpu_reference", "profile": "exact", "sha256": raster_sha}
        frame = oracle.build_frame(self.snapshot, self.query, 0, 8, 8, raster=raster)
        self.assertTrue(oracle.check_frame(self.snapshot, self.query, frame, raster_sha))
        for bad_query in (
            {"radius": 1.0, "x": 10, "y": 10},
            {"radius": 1, "x": 10.0, "y": 10},
            {"radius": 1, "x": 10, "y": 10.0},
            {"radius": True, "x": 10, "y": 10},
            {"radius": 1, "x": False, "y": 10},
            {"radius": 1, "x": 10, "y": 10, "extra": 0},
            {"radius": 1, "x": 10},
            [],
        ):
            with self.subTest(bad_query=bad_query):
                broken = copy.deepcopy(frame)
                broken["query"] = bad_query
                with self.assertRaises(oracle.LiveError):
                    oracle.check_frame(self.snapshot, self.query, broken, raster_sha)
        for bad_ids in ([7.0, 11.0], [7.0, 11], [7, 11.0], [True, 11],
                        [7, 11, 1, 2, 3, 4, 5, 6, 7], [-1], [oracle.U32_MAX + 1],
                        "7,11", [7, "11"], [7, None]):
            with self.subTest(bad_ids=bad_ids):
                broken = copy.deepcopy(frame)
                broken["selected_ids"] = bad_ids
                with self.assertRaises(oracle.LiveError) as caught:
                    oracle.check_frame(self.snapshot, self.query, broken, raster_sha)
                self.assertEqual(caught.exception.code, "LOGICAL_FRAME_MISMATCH")
        # Boolean/float equality must not hide valid IDs 0 and 1.
        for ident, imposter in ((0, False), (0, 0.0), (1, True), (1, 1.0)):
            with self.subTest(ident=ident, imposter=imposter):
                snapshot = {
                    "generation": 0,
                    "locations": [{"capacity": 1, "closed": 0, "id": ident,
                                   "version": 0, "x": 5, "y": 5}],
                    "tick_seq": 0,
                }
                query = {"radius": 0, "x": 5, "y": 5}
                frame = oracle.build_frame(snapshot, query, 0, 8, 8, raster=raster)
                self.assertEqual(frame["selected_ids"], [ident])
                frame["selected_ids"] = [imposter]
                with self.assertRaises(oracle.LiveError) as caught:
                    oracle.check_frame(snapshot, query, frame, raster_sha)
                self.assertEqual(caught.exception.code, "LOGICAL_FRAME_MISMATCH")
        for field, value in (("frame_id", 0.0), ("frame_id", False),
                             ("width", 8.0), ("width", True),
                             ("height", 8.0), ("height", True),
                             ("generation", 0.0), ("generation", False),
                             ("tick_seq", 0.0), ("tick_seq", False),
                             ("state_sha256", 0), ("state_sha256", "0" * 63),
                             ("state_sha256", "0" * 64), ("extra", 0)):
            with self.subTest(field=field, value=value):
                broken = copy.deepcopy(frame)
                broken[field] = value
                with self.assertRaises(oracle.LiveError):
                    oracle.check_frame(self.snapshot, self.query, broken, raster_sha)
        for raster_value in (
            None, {"mode": "cpu_reference", "profile": "exact", "sha256": raster_sha}.copy(),
            1, [],
        ):
            with self.subTest(raster_none_or_bad_type=type(raster_value).__name__):
                broken = copy.deepcopy(frame)
                if raster_value is None or not isinstance(raster_value, dict):
                    broken["raster"] = raster_value
                else:
                    broken["raster"] = {"mode": "cpu_reference", "profile": "exact",
                                        "sha256": raster_sha, "extra": 0}
                with self.assertRaises(oracle.LiveError):
                    oracle.check_frame(self.snapshot, self.query, broken, None)
        for raster_change in (
            {"mode": 1}, {"profile": 1}, {"sha256": 1}, {"sha256": "0" * 63},
            {"sha256": "A" * 64}, {"extra": 0},
        ):
            with self.subTest(raster_change=raster_change):
                broken = copy.deepcopy(frame)
                broken["raster"].update(raster_change)
                with self.assertRaises(oracle.LiveError):
                    oracle.check_frame(self.snapshot, self.query, broken, raster_sha)

    def test_all_format_validators_reject_noncanonical_numbers(self):
        good_location = {"capacity": 1, "closed": 0, "id": 0, "version": 0, "x": 0, "y": 0}
        for field, value in (("x", 0.0), ("y", False), ("id", 0.0),
                             ("capacity", True), ("version", 0.0), ("closed", False)):
            with self.subTest(location_field=field, value=value):
                with self.assertRaises(oracle.LiveError):
                    oracle.validate_location(dict(good_location, **{field: value}))
        good_query = {"radius": 1, "x": 10, "y": 10}
        for field, value in (("x", 10.0), ("y", False), ("radius", True)):
            with self.subTest(query_field=field, value=value):
                with self.assertRaises(oracle.LiveError):
                    oracle.validate_query(dict(good_query, **{field: value}))
        good_tick = {"count": 1, "events": [{"dx": 1, "dy": 0, "id": 0, "kind": "move"}],
                     "generation": 0, "seq": 1}
        for field, value in (("count", 1.0), ("generation", False), ("seq", 1.0)):
            with self.subTest(tick_field=field, value=value):
                with self.assertRaises(oracle.LiveError):
                    oracle.validate_tick(dict(good_tick, **{field: value}))
        for event_change in ({"dx": 1.0}, {"dy": True}, {"id": 0.0}):
            with self.subTest(event_change=event_change):
                tick = copy.deepcopy(good_tick)
                tick["events"][0].update(event_change)
                with self.assertRaises(oracle.LiveError):
                    oracle.validate_tick(tick)
        good_reserve = {"generation": 0, "id": 1, "point": 0, "radius": 1,
                        "version": 0, "x": 10, "y": 10}
        for field, value in (("generation", False), ("id", 1.0), ("point", 0.0),
                             ("radius", True), ("version", 0.0), ("x", 10.0), ("y", False)):
            with self.subTest(reserve_field=field, value=value):
                with self.assertRaises(oracle.LiveError):
                    receipt.validate_reserve_request(dict(good_reserve, **{field: value}))
        with self.assertRaises(oracle.LiveError):
            receipt.validate_cancel_request({"generation": False, "id": 1})
        with self.assertRaises(oracle.LiveError):
            receipt.validate_cancel_request({"generation": 0, "id": 1.0})
        # Trace observations also compare exact JSON types, not Python equality.
        initial = {"generation": 0, "locations": [dict(good_location)], "tick_seq": 0}
        trace = trace_from_operations(initial, [
            ("reserve", {"generation": 0, "id": 1, "point": 0, "radius": 0,
                         "version": 0, "x": 0, "y": 0}),
        ])
        receipt.check_trace(trace)
        broken = copy.deepcopy(trace)
        for location in broken["steps"][0]["observation"]["locations"]:
            location["version"] = 0.0
        with self.assertRaises(oracle.LiveError):
            receipt.check_trace(broken)


class SeedAndHoldoutTests(unittest.TestCase):
    def test_public_seeds_are_frozen_outside_production(self):
        path = HERE / "live_public_seeds.json"
        manifest = json.loads(path.read_text())
        self.assertEqual(manifest["schema"], "slime-dispatch-live-public-seeds/1")
        self.assertEqual(manifest["generator"], "dispatch-live-fixture/1")
        self.assertEqual(manifest["prng"], "splitmix64")
        self.assertIs(manifest["frozen"], True)
        names = [row["name"] for row in manifest["seeds"]]
        self.assertEqual(len(names), len(set(names)))
        seeds = [row["seed"] for row in manifest["seeds"]]
        self.assertEqual(len(seeds), len(set(seeds)))
        counts = {row["count"] for row in manifest["seeds"]}
        self.assertTrue(set(range(8)).issubset(counts))
        self.assertIn(100003, counts)
        self.assertIn(1048579, counts)
        for row in manifest["seeds"]:
            with self.subTest(seed=row["name"]):
                self.assertEqual(oracle.fixture_digest(row["seed"], row["count"], row["queries"]),
                                 row["digest"])
        self.assertNotIn("/apps/", str(path))
        self.assertNotIn("/packages/", str(path))

    def test_sealed_holdouts_match_manifest_and_oracle(self):
        folder = HERE / "live_holdouts"
        manifest = json.loads((folder / "manifest.json").read_text())
        self.assertEqual(manifest["schema"], "slime-dispatch-live-holdout-manifest/1")
        self.assertIs(manifest["sealed"], True)
        self.assertEqual(manifest["custodian"], "independent-review")
        self.assertGreaterEqual(len(manifest["cases"]), 4)
        seen = set()
        for row in manifest["cases"]:
            with self.subTest(case=row["name"]):
                self.assertTrue(row["file"].startswith("live_holdouts/"))
                self.assertNotIn("..", row["file"])
                self.assertNotIn("/apps/", row["file"])
                self.assertNotIn("/packages/", row["file"])
                raw = (HERE / row["file"]).read_bytes()
                self.assertEqual(hashlib.sha256(raw).hexdigest(), row["sha256"])
                case = json.loads(raw)
                self.assertEqual(case["name"], row["name"])
                self.assertGreater(hashlib.sha256(raw).hexdigest() and len(raw), 0)
                self.assertNotIn(case["name"], seen)
                seen.add(case["name"])
                kind = case["kind"]
                if kind == "selection":
                    self.assertEqual(
                        oracle.rank_locations(case["snapshot"], case["query"]),
                        case["expected"])
                elif kind == "tick":
                    for item in case["items"]:
                        if "failure" in item:
                            with self.assertRaises(oracle.LiveError) as caught:
                                oracle.apply_tick(case["snapshot"], item["tick"])
                            self.assertEqual(caught.exception.code, item["failure"])
                        else:
                            self.assertEqual(oracle.apply_tick(case["snapshot"], item["tick"]),
                                             item["expected"])
                elif kind == "frame":
                    self.assertTrue(oracle.check_frame(case["snapshot"], case["query"],
                                                       case["frame"], case["raster_sha256"]))
                    for bad in case["reject"]:
                        with self.assertRaises(oracle.LiveError) as caught:
                            oracle.check_frame(case["snapshot"], case["query"],
                                               bad["frame"], case["raster_sha256"])
                        self.assertEqual(caught.exception.code, bad["code"])
                elif kind == "trace":
                    receipt.check_trace(case["trace"])
                    for bad in case["reject"]:
                        with self.assertRaises(oracle.LiveError) as caught:
                            receipt.check_trace(bad["trace"])
                        self.assertEqual(caught.exception.code, bad["code"])
                else:
                    self.fail(f"unknown holdout kind {kind}")

    def test_oracle_does_not_import_production_kernels(self):
        allowed_imports = {
            "hashlib", "json", "math", "sys", "typing", "dataclasses", "collections",
            "itertools", "os", "pathlib", "unittest", "copy",
        }
        for name in ("live_oracle.py", "live_receipt.py"):
            source = (HERE / name).read_text()
            tree = ast.parse(source)
            for node in ast.walk(tree):
                if isinstance(node, ast.Import):
                    for alias in node.names:
                        root = alias.name.split(".")[0]
                        self.assertIn(root, allowed_imports | {"live_oracle", "live_receipt"},
                                      f"unexpected import {alias.name} in {name}")
                elif isinstance(node, ast.ImportFrom):
                    root = (node.module or "").split(".")[0]
                    self.assertIn(root, allowed_imports | {"live_oracle", "live_receipt"},
                                  f"unexpected import {node.module} in {name}")
            for banned in ("dispatch_score", "apps.", "packages.", "slime_vm", "wasm"):
                self.assertNotIn(banned, source, f"production reference {banned} in {name}")
        production = [
            ROOT / "packages/dispatch_score/src/lib.slime",
            ROOT / "apps/dispatch/server/dispatch.slime",
            ROOT / "apps/dispatch/compute/index.mjs",
            ROOT / "apps/dispatch/compute/browser.mjs",
            ROOT / "apps/dispatch/web/client.mjs",
        ]
        for path in production:
            if not path.exists():
                continue
            text = path.read_text()
            for marker in ("live_oracle", "live_receipt", "live_holdouts", "live_public_seeds"):
                self.assertNotIn(marker, text, f"{marker} leaked into production file {path}")


if __name__ == "__main__":
    unittest.main(verbosity=2)
