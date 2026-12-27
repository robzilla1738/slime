"""Offline controls for the 2,000-order growth and post-limit verifier."""
from copy import deepcopy
import json
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

import record_growth as growth


class Growth(unittest.TestCase):
    def setUp(self):
        tmp = TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.out = Path(tmp.name)
        self.binaries = {arm: self.out / arm for arm in ("default", "record")}
        self.binaries["default"].write_bytes(b"W5")
        self.binaries["record"].write_bytes(b"W5_SLIME_RECORD_OUT")
        self.plan = growth.plan_for(self.binaries, False)
        growth.save(self.out / "plan.json", self.plan)
        for pair in range(1, 6):
            for i, arm in enumerate(("default", "growth", "full")):
                run = self.out / f"p{pair}-{arm}"
                run.mkdir()
                samples, windows = [], []
                for window in range(20):
                    # Give the saturated binary half the reference throughput.
                    elapsed = 40000 if arm == "full" else 20000
                    times = [100] * 100
                    times[0] += 3 * pair + i
                    samples.extend(times)
                    windows.append(dict(end_order=100*(window+1), median_ns=100.0,
                                        elapsed_ns=elapsed, rps=100e9/elapsed))
                growth.save(run / "metrics.json", dict(samples_ns=samples, windows=windows, connections=8))
                (run / "observed.jsonl").write_text('["request",200,"response"]\n' * 2000)

    def recompute(self, report=None):
        # Isolate timing and evidence binding. Real SQLite and archive audits
        # run on the growth campaign, including when a budget has been missed.
        with patch.object(growth, "check_receipts"), patch.object(growth, "audit", return_value=None):
            return growth.recompute(self.out, self.plan, report)

    def test_false_pass_rejected(self):
        report = self.recompute()
        self.assertIs(report["passed"], False)
        self.assertIs(self.recompute(report)["passed"], False)
        forged = deepcopy(report)
        forged["passed"] = forged["summary"]["passed"] = forged["summary"]["full_passed"] = True
        forged["summary"]["median_full_rps_ratio"] = 1.0
        with self.assertRaisesRegex(ValueError, "growth report"):
            self.recompute(forged)

    def test_inputs_bound_to_plan(self):
        self.plan = growth.plan_for(self.binaries, True)
        with self.assertRaisesRegex(ValueError, "protocol"):
            self.recompute()
        self.binaries["record"].write_bytes(b"another_SLIME_RECORD_OUT")
        self.plan = growth.plan_for(self.binaries, False)
        with self.assertRaisesRegex(ValueError, "binaries"):
            self.recompute()

    def test_malformed_reused_and_inconsistent_windows(self):
        path = self.out / "p1-default/metrics.json"
        original = growth.read(path)
        for edit, message in (
            (lambda m: m["samples_ns"].pop(), "samples"),
            (lambda m: m["samples_ns"].__setitem__(0, True), "samples"),
            (lambda m: m["windows"].pop(), "incomplete"),
            (lambda m: m["windows"][0].update(elapsed_ns=1000), "duration"),
            (lambda m: m["windows"][0].update(median_ns=99), "growth windows"),
            (lambda m: m["windows"][1].update(rps=10), "growth windows"),
            (lambda m: m.update(growth.read(self.out / "p1-growth/metrics.json")), "reused"),
        ):
            data = deepcopy(original)
            edit(data)
            path.write_text(json.dumps(data))
            with self.assertRaisesRegex(ValueError, message):
                self.recompute()

    def test_missing_receipt_and_reused_archive(self):
        with patch.object(growth, "check_receipts"), patch.object(growth, "audit", return_value={"sha256": "a"*64}):
            with self.assertRaisesRegex(ValueError, "reused growth recording"):
                growth.recompute(self.out, self.plan)
        (self.out / "p1-default/observed.jsonl").write_text("")
        with self.assertRaisesRegex(ValueError, "order count"):
            self.recompute()


if __name__ == "__main__":
    unittest.main()
