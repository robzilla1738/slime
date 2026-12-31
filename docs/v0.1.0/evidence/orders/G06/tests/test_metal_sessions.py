"""The hardware evidence must account for the entire executed suite."""
import json
import sys
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(HERE))
import metal_report as report


class MetalSessions(unittest.TestCase):
    def test_all_known_cases_still_require_an_unfiltered_run(self):
        cases = sorted(report.REQUIRED)
        lines = "\n".join(f"test {case} ... ok" for case in cases)
        summary = f"test result: ok. {len(cases)} passed; 0 failed; 0 ignored; "
        log = f"{lines}\n\n{summary}0 measured; 0 filtered out; finished in 1.01s"
        self.assertEqual(report.check_tests(log), cases)
        for field in ("measured", "filtered out", "ignored"):
            with self.subTest(field=field), self.assertRaises(ValueError):
                report.check_tests(log.replace(f"0 {field}", f"1 {field}"))

    def test_each_required_capability_matters_independently(self):
        device = json.loads((HERE / "candidate-10-metal.json").read_text())["device"]
        report.check_device(device)
        for flag in ("matrix_units", "subgroups"):
            reduced = [name for name in device["features"] if name != flag]
            with self.subTest(flag=flag), self.assertRaises(ValueError):
                report.check_device({**device, "features": reduced})
