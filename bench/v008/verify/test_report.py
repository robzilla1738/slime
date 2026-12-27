"""Independent negative controls for raw Dispatch evidence."""
import hashlib
import json
from pathlib import Path
import struct
import tempfile
import unittest
from copy import deepcopy
from report import check_raw, evaluate, winner, validate_workload


class ReportTests(unittest.TestCase):
    def setUp(self):
        self.points = [dict(id=i, x=x, y=10, capacity=n, closed=False)
                       for i, x, n in [(11, 11, 1), (7, 9, 1), (3, 10, 0)]]
        self.query = dict(x=10, y=10, radius=1)
        self.config = dict(profile="test", backend="gpu", input_points=3, observations=100,
                           limits=dict(steady_p99_ms=16.67, result_readback_bytes=64))
        self.samples = [dict(sequence=i, backend="gpu", query=self.query, id=7, distance_squared=1,
                             elapsed_ms=1, upload_bytes=16, result_readback_bytes=8) for i in range(100)]
        self.warmup = [dict(row, sequence=i-16) for i, row in enumerate(self.samples[:16])]
        self.warmup[0]["upload_bytes"] = 80

        def digest(*values):
            return hashlib.sha256(struct.pack(f"<{len(values)}I", *values)).hexdigest()

        cold = [
            ["device"], ["alloc", 1, 60, 136, False], ["alloc", 2, 16, 72, False],
            ["alloc", 3, 8, 9, False], ["alloc", 4, 24, 132, False], ["alloc", 5, 4, 64, True],
            ["init", 5, 0, 4], ["unmapInit", 5, digest(3)], ["alloc", 6, 8, 132, False],
            ["write", 1, 0, 60, digest(11,11,10,1,0, 7,9,10,1,0, 3,10,10,0,0)],
        ]
        resident = [
            ["write", 2, 0, 16, digest(10,10,1,0)], ["copy", 6, 0, 3, 0, 8],
            ["submit", 1], ["map", 3, 1, 0, 8], ["read", 3, 0, 8, [1,0,0,0,7,0,0,0]],
            ["unmap", 3],
        ]
        self.rows = [dict(query=self.query, backend="gpu", id=7, distance_squared=1,
                          operations=deepcopy((cold if i == 0 else []) + resident)) for i in range(16)]
        self.trace = dict(schema="dispatch-query-trace-v1", rows=self.rows,
                          adapters=[dict(vendor="fixture", architecture="test", isFallbackAdapter=False)],
                          teardown=[["free", i] for i in [5, 1, 2, 3, 4, 6]] + [["destroyDevice"]])
        self.data = dict(profile="test", samples=self.samples, warmup=self.warmup, prepare_ms=1,
                         first=deepcopy(self.warmup[0]), resources=self.trace,
                         vendor="fixture", architecture="test")

    def report(self):
        return evaluate(self.config, self.data, self.points)

    def test_raw_comparison(self):
        with tempfile.TemporaryDirectory() as out:
            raw = Path(out) / "samples.json"
            observed = {k: v for k, v in self.data.items() if k != "profile"}
            raw.write_text(json.dumps(observed))
            check_raw(raw, self.data, {})
            self.rows[1]["operations"].pop()
            with self.assertRaisesRegex(ValueError, "raw measurements"):
                check_raw(raw, self.data, {})

    def test_missing_trace_cannot_pass(self):
        for field in ["resources", "warmup", "first", "prepare_ms"]:
            saved = self.data.pop(field)
            self.assertEqual(self.report()["verdict"], "inconclusive")
            self.data[field] = saved
        del self.rows[2]["operations"]
        self.assertEqual(self.report()["verdict"], "inconclusive")
        self.samples[-1]["id"] = 3
        self.assertEqual(self.report()["verdict"], "fail")

    def test_gpu_abi(self):
        self.assertEqual(self.report()["untimed_replay"], dict(
            queries=16, peak_gpu_buffer_bytes=120, first_upload_bytes=80,
            resident_upload_bytes=16, device_copy_bytes_per_query=8, mapped_readback_bytes_per_query=8))
        for op, index, wrong in [(1, 2, 61), (2, 4, 0), (7, -1, "wrong count"),
                                 (9, -1, "changed input"), (10, -1, "wrong query"),
                                 (11, -1, 16), (14, -1, [0]*8)]:
            row = self.rows[0]["operations"][op]
            original = row[index]
            row[index] = wrong
            self.assertEqual(self.report()["verdict"], "fail")
            row[index] = original
        self.rows[15]["operations"].insert(1, ["copy", 6, 0, 3, 0, 8])
        self.assertEqual(self.report()["verdict"], "fail")
        self.rows[15]["operations"].pop(1)
        self.trace["teardown"].pop(0)
        self.assertEqual(self.report()["verdict"], "fail")

    def test_replay_and_warmup(self):
        for row, key, value in [
            (self.trace["adapters"][0], "isFallbackAdapter", True),
            (self.trace["adapters"][0], "vendor", "other"),
            (self.warmup[15], "upload_bytes", 76),
            (self.warmup[7], "id", 11),
            (self.data["first"], "upload_bytes", 16),
            (self.rows[4], "distance_squared", 2),
            (self.samples[97], "result_readback_bytes", 0),
            (self.samples[98], "upload_bytes", 0),
        ]:
            with self.subTest(key=key, value=value):
                saved = row[key]
                row[key] = value
                self.assertEqual(self.report()["verdict"], "fail")
                row[key] = saved
        del self.samples[99]["upload_bytes"]
        self.assertEqual(self.report()["verdict"], "inconclusive")

    def test_wasm_growth_and_copies(self):
        self.config["backend"] = "cpu"
        for row in self.samples + self.warmup:
            row.update(backend="cpu", upload_bytes=0, result_readback_bytes=0)
        self.data["first"] = deepcopy(self.warmup[0])
        self.trace["teardown"] = []
        del self.trace["adapters"]
        for i, row in enumerate(self.rows):
            ops = [["copy", 0, 1, 60], ["copy", 0, 1, 16], ["copy", 1, 0, 24],
                   ["copy", 0, 2, 8], ["copy", 0, 2, 8], ["copy", 2, 0, 8], ["copy", 0, 0, 8],
                   ["copy", 0, 2, 8], ["copy", 0, 2, 8], ["copy", 2, 0, 8]]
            if i == 0:
                ops.insert(3, ["grow", 2, 65536])
                ops.insert(0, ["grow", 1, 65536])
            row.update(backend="cpu", operations=ops)
        self.assertEqual(self.report()["untimed_replay"], dict(
            queries=16, wasm_growth_bytes=131072, typed_array_copy_bytes_per_query=156))
        for op in [["grow", 2, 65536], ["copy", 0, 1, 60]]:
            self.rows[12]["operations"].append(op)
            self.assertEqual(self.report()["verdict"], "fail")
            self.rows[12]["operations"].pop()
        self.rows[0]["operations"][0][1] = True
        self.assertEqual(self.report()["verdict"], "fail")

    def test_ranking(self):
        self.assertEqual(self.report()["verdict"], "pass")
        self.points.reverse()
        self.assertEqual(winner(self.points, self.query), 7)
        self.points[1]["capacity"] = 0
        self.assertEqual(winner(self.points, self.query), 11)
        self.points[2]["closed"] = True
        self.assertIsNone(winner(self.points, self.query))

    def test_wrong_result_and_fallback(self):
        for key, value in [("id", 11), ("backend", "cpu"), ("result_readback_bytes", 1600048)]:
            with self.subTest(key=key):
                original = self.samples[0][key]
                self.samples[0][key] = value
                self.assertEqual(self.report()["verdict"], "fail")
                self.samples[0][key] = original

    def test_distance_required_even_for_correct_id(self):
        self.samples[0].pop("distance_squared")
        self.assertEqual(self.report()["verdict"], "inconclusive")
        self.samples[0]["distance_squared"] = True
        self.assertEqual(self.report()["verdict"], "fail")
        self.samples[0]["distance_squared"] = 2
        self.assertEqual(self.report()["verdict"], "fail")

    def test_workload_cannot_repeat_an_easy_query(self):
        points = [dict(id=0, x=0, y=0, capacity=0, closed=True, version=1)]
        samples = [dict(query=dict(x=113, y=101, radius=0))]
        validate_workload(points, samples)
        with self.assertRaises(ValueError):
            validate_workload(points, samples * 2)
        points[0]["x"] = 1
        with self.assertRaises(ValueError):
            validate_workload(points, samples)

    def test_p99(self):
        self.samples[0]["elapsed_ms"] = 30
        self.assertEqual(self.report()["verdict"], "pass")
        self.samples[99]["elapsed_ms"] = 30
        self.assertEqual(self.report()["verdict"], "fail")

    def test_unknown_limits(self):
        self.config["limits"]["unobservable"] = 1
        with self.assertRaises(ValueError):
            self.report()

    def test_telemetry(self):
        self.samples[3].pop("result_readback_bytes")
        self.assertEqual(self.report()["verdict"], "inconclusive")
        self.samples[4]["id"] = 3
        self.assertEqual(self.report()["verdict"], "fail")
        self.samples[5]["elapsed_ms"] = float("nan")
        with self.assertRaises(ValueError):
            self.report()

    def test_repeated_and_missing(self):
        self.samples[-1] = self.samples[0]
        with self.assertRaises(ValueError):
            self.report()
        self.samples.pop()
        with self.assertRaises(ValueError):
            self.report()


if __name__ == "__main__":
    unittest.main()
