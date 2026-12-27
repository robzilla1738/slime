"""Independent negative controls for raw Dispatch evidence."""
import unittest
from report import evaluate, winner


class ReportTests(unittest.TestCase):
    def setUp(self):
        self.points = [dict(id=i, x=x, y=10, capacity=n)
                       for i, x, n in [(11, 11, 1), (7, 9, 1), (3, 10, 0)]]
        self.query = dict(x=10, y=10, radius=1)
        self.config = dict(profile="test", backend="gpu", input_points=3, observations=100,
                           limits=dict(steady_p99_ms=16.67, result_readback_bytes=64))
        self.samples = [dict(sequence=i, backend="gpu", query=self.query, id=7,
                             elapsed_ms=1, result_readback_bytes=8) for i in range(100)]

    def report(self):
        return evaluate(self.config, dict(profile="test", samples=self.samples), self.points)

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
