"""Reviewer regression checks for F01 strict canonical formats.

Run from the repository root:
    python3 -B bench/v008/oracle/test_f01_review_strict_types.py -v
"""
import copy
import hashlib
from pathlib import Path
import sys
import unittest

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))

import live_oracle as oracle
import live_receipt as receipt


class F01ReviewStrictTypes(unittest.TestCase):
    def setUp(self):
        self.snapshot = {
            "generation": 0,
            "tick_seq": 0,
            "locations": [
                {"capacity": 1, "closed": 0, "id": 7, "version": 0, "x": 9, "y": 10},
                {"capacity": 1, "closed": 0, "id": 11, "version": 0, "x": 11, "y": 10},
            ],
        }
        self.query = {"radius": 1, "x": 10, "y": 10}
        self.raster_sha = hashlib.sha256(bytes(8 * 8 * 3)).hexdigest()
        self.raster = {"mode": "cpu_reference", "profile": "exact",
                       "sha256": self.raster_sha}
        self.frame = oracle.build_frame(self.snapshot, self.query, 0, 8, 8,
                                        raster=self.raster)
        self.selection = oracle.rank_locations(self.snapshot, self.query)

    def assertRejected(self, code, call):
        with self.assertRaises(oracle.LiveError) as caught:
            call()
        self.assertEqual(caught.exception.code, code)

    def test_non_string_keys_rejected_in_formats_and_checks(self):
        location = {**self.snapshot["locations"][0], 1: 0}
        query = {**self.query, 1: 0}
        snapshot = {**self.snapshot, 1: 0}
        tick = {"count": 0, "events": [], "generation": 0, "seq": 1, 1: 0}
        reserve = {"generation": 0, "id": 1, "point": 7, "radius": 1,
                   "version": 0, "x": 10, "y": 10, 1: 0}
        cancel = {"generation": 0, "id": 1, 1: 0}
        self.assertRejected("malformed_snapshot", lambda: oracle.validate_location(location))
        self.assertRejected("malformed_query", lambda: oracle.validate_query(query))
        self.assertRejected("malformed_snapshot", lambda: oracle.validate_snapshot(snapshot))
        self.assertRejected("malformed_tick", lambda: oracle.validate_tick(tick))
        self.assertRejected("malformed_request", lambda: receipt.validate_reserve_request(reserve))
        self.assertRejected("malformed_request", lambda: receipt.validate_cancel_request(cancel))

        bad_selection = copy.deepcopy(self.selection)
        bad_selection[1] = 0
        self.assertRejected("MALFORMED_RESULT",
                            lambda: oracle.check_selection(self.snapshot, self.query, bad_selection))
        bad_row = copy.deepcopy(self.selection)
        bad_row["results"][0][1] = 0
        self.assertRejected("MALFORMED_RESULT",
                            lambda: oracle.check_selection(self.snapshot, self.query, bad_row))

        bad_frame = copy.deepcopy(self.frame)
        bad_frame[1] = 0
        self.assertRejected("LOGICAL_FRAME_MISMATCH",
                            lambda: oracle.check_frame(self.snapshot, self.query, bad_frame))
        bad_raster = copy.deepcopy(self.frame)
        bad_raster["raster"][1] = 0
        self.assertRejected("LOGICAL_FRAME_MISMATCH",
                            lambda: oracle.check_frame(self.snapshot, self.query, bad_raster))

    def test_trace_non_string_keys_and_response_types_rejected(self):
        initial = {"generation": 0, "tick_seq": 0,
                   "locations": [dict(self.snapshot["locations"][0])]}
        request = {"generation": 0, "id": 1, "point": 7, "radius": 1,
                   "version": 0, "x": 10, "y": 10}
        world = receipt.World(initial)
        outcome = receipt.apply_reserve(world, request)
        trace = {
            "contract": receipt.TRACE_CONTRACT,
            "initial": initial,
            "steps": [{
                "observation": receipt.observe(world),
                "op": "reserve",
                "request": request,
                "response": {"body": outcome.body, "status": outcome.status},
            }],
            "final": receipt.observe(world),
        }
        receipt.check_trace(trace)
        top = copy.deepcopy(trace)
        top[1] = 0
        self.assertRejected("MALFORMED_TRACE", lambda: receipt.check_trace(top))
        step = copy.deepcopy(trace)
        step["steps"][0][1] = 0
        self.assertRejected("MALFORMED_TRACE", lambda: receipt.check_trace(step))
        response = copy.deepcopy(trace)
        response["steps"][0]["response"][1] = 0
        self.assertRejected("MALFORMED_TRACE", lambda: receipt.check_trace(response))
        observation = copy.deepcopy(trace)
        observation["steps"][0]["observation"][1] = 0
        self.assertRejected("MALFORMED_OBSERVATION", lambda: receipt.check_trace(observation))
        nested = copy.deepcopy(trace)
        nested["steps"][0]["observation"]["locations"][0][1] = 0
        self.assertRejected("INTERMEDIATE_STATE_MISMATCH",
                            lambda: receipt.check_trace(nested))
        for bad_status in (201.0, True, "201"):
            broken = copy.deepcopy(trace)
            broken["steps"][0]["response"]["status"] = bad_status
            self.assertRejected("MALFORMED_TRACE", lambda broken=broken: receipt.check_trace(broken))

    def test_digest_tolerance_and_bound_edges(self):
        self.assertTrue(oracle.check_frame(self.snapshot, self.query, self.frame,
                                           self.raster_sha))
        for bad_reference in ("A" * 64, "0" * 63, 1):
            self.assertRejected("RASTER_MISMATCH",
                                lambda bad=bad_reference: oracle.check_frame(
                                    self.snapshot, self.query, self.frame, bad))
        for change, code in (({"mode": 1}, "UNREGISTERED_TOLERANCE"),
                             ({"profile": 1}, "UNREGISTERED_TOLERANCE"),
                             ({"sha256": "A" * 64}, "RASTER_MISMATCH")):
            broken = copy.deepcopy(self.frame)
            broken["raster"].update(change)
            self.assertRejected(code, lambda broken=broken: oracle.check_frame(
                self.snapshot, self.query, broken, self.raster_sha))

        max_frame = oracle.build_frame(self.snapshot, self.query, oracle.U64_MAX,
                                       4096, 4096)
        self.assertTrue(oracle.check_frame(self.snapshot, self.query, max_frame))
        for field, value in (("frame_id", oracle.U64_MAX + 1), ("frame_id", -1),
                             ("width", 0), ("width", 4097),
                             ("height", 0), ("height", 4097)):
            broken = copy.deepcopy(self.frame)
            broken[field] = value
            self.assertRejected("LOGICAL_FRAME_MISMATCH",
                                lambda broken=broken: oracle.check_frame(
                                    self.snapshot, self.query, broken))

        max_sel_snapshot = dict(self.snapshot, generation=oracle.U64_MAX,
                                tick_seq=oracle.U64_MAX)
        max_selection = oracle.rank_locations(max_sel_snapshot, self.query)
        self.assertTrue(oracle.check_selection(max_sel_snapshot, self.query, max_selection))
        broken = copy.deepcopy(max_selection)
        broken["generation"] = oracle.U64_MAX + 1
        self.assertRejected("MALFORMED_RESULT", lambda: oracle.check_selection(
            max_sel_snapshot, self.query, broken))

        corners = {"generation": 0, "tick_seq": 0, "locations": [
            {"capacity": 1, "closed": 0, "id": 1, "version": 0, "x": 0, "y": 0},
            {"capacity": 1, "closed": 0, "id": 2, "version": 0, "x": 32767, "y": 32767},
        ]}
        query = {"radius": 46340, "x": 0, "y": 0}
        result = oracle.rank_locations(corners, query)
        self.assertEqual(result["results"][-1]["distance_squared"],
                         oracle.MAX_DISTANCE_SQUARED)
        self.assertTrue(oracle.check_selection(corners, query, result))
        broken = copy.deepcopy(result)
        broken["results"][-1]["distance_squared"] = oracle.MAX_DISTANCE_SQUARED + 1
        self.assertRejected("MALFORMED_RESULT", lambda: oracle.check_selection(
            corners, query, broken))


if __name__ == "__main__":
    unittest.main(verbosity=2)
