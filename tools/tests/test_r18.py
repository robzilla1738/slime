"""Regression controls for the required performance and everyday gates."""

import copy
import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

TOOLS = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(TOOLS))
import ci_perf_guard as perf
sys.path.insert(0, str(TOOLS.parent / "docs/v0.1.0/evidence/orders/R18"))
import pairs as perf_pairs


class Performance(unittest.TestCase):
    def test_complete_finite_results_required_on_both_sides(self):
        ref = json.loads((TOOLS / "ci_perf_baseline.json").read_bytes())
        compare = lambda a, b: perf.compare_against_baseline(a, b, 15, 25)
        self.assertEqual(compare(ref, ref), [])
        for key in ("cache_bytes", "binary_bytes", "check_ms", "release_build_ms"):
            for value in (None, float("nan"), float("inf"), -1, False):
                with self.subTest(key=key, value=value):
                    other = copy.deepcopy(ref)
                    if value is None:
                        del other["targets"]["shop"][key]
                    else:
                        other["targets"]["shop"][key] = value
                    self.assertTrue(compare(ref, other))
                    self.assertTrue(compare(other, ref))
        other = copy.deepcopy(ref)
        del other["targets"]["shop"]
        self.assertTrue(compare(ref, other))
        self.assertTrue(compare(other, ref))
        self.assertTrue(compare(other, other))

    def test_missing_baseline_fails_before_measurement(self):
        command = [sys.executable, "-B", TOOLS / "ci_perf_guard.py", "--slime", sys.executable]
        run = subprocess.run(command, capture_output=True, text=True)
        self.assertNotEqual(run.returncode, 0)
        self.assertIn("baseline is required", run.stderr)

    def test_empty_multi_unit_cache_is_not_a_savings(self):
        ref = json.loads((TOOLS / "ci_perf_baseline.json").read_bytes())
        for name in ("dispatch", "shop", "order_service"):
            other = copy.deepcopy(ref)
            other["targets"][name]["cache_bytes"] = 0
            self.assertTrue(perf.compare_against_baseline(other, ref, 15, 25))
            self.assertTrue(perf.compare_against_baseline(other, other, 15, 25))

    def test_cache_metadata_does_not_count_as_a_native_unit(self):
        with tempfile.TemporaryDirectory() as folder:
            cache = Path(folder)
            (cache / "metadata").write_bytes(b"index")
            with self.assertRaisesRegex(ValueError, "missing native units"):
                perf.cache_ledger(cache)

    def test_qualification_requires_tighter_release_limits(self):
        ref = json.loads((TOOLS / "ci_perf_baseline.json").read_bytes())
        ref["compiler_bytes"] = 10000
        ref["targets"]["shop"].update(binary_bytes=10000, check_ms=10, release_build_ms=100)
        row = copy.deepcopy(ref)
        row["compiler_bytes"] = 10100
        row["targets"]["shop"].update(binary_bytes=10100, check_ms=10.2, release_build_ms=102)
        self.assertEqual(perf.compare_release(row, ref), [])
        row["compiler_bytes"] += 1
        row["targets"]["shop"].update(binary_bytes=10101, check_ms=10.21, release_build_ms=102.01)
        self.assertEqual(perf.compare_against_baseline(row, ref, 15, 25), [])
        errors = perf.compare_release(row, ref)
        self.assertEqual({error.split(":")[0] for error in errors},
                         {"compiler_bytes", "shop.binary_bytes", "shop.check_ms", "shop.release_build_ms"})
        del row["targets"]["hello"]
        self.assertTrue(perf.compare_release(row, ref))

    def test_shop_threshold(self):
        ref = json.loads((TOOLS / "ci_perf_baseline.json").read_bytes())
        new = copy.deepcopy(ref)
        new["targets"]["shop"]["cache_bytes"] = 113022
        self.assertFalse(perf.compare_against_baseline(new, ref, 15, 25))
        new["targets"]["shop"]["cache_bytes"] += 1
        self.assertTrue(perf.compare_against_baseline(new, ref, 15, 25))

    def test_paired_timing_keeps_frozen_size_reference(self):
        frozen = json.loads((TOOLS / "ci_perf_baseline.json").read_bytes())
        audit = [copy.deepcopy(frozen) for _ in range(10)]
        for sample in audit:
            sample["targets"]["shop"]["check_ms"] = 30.0
        reference = perf_pairs.paired_reference(frozen, audit)
        self.assertEqual(reference["targets"]["shop"]["check_ms"], 30.0)
        self.assertEqual(reference["targets"]["shop"]["binary_bytes"],
                         frozen["targets"]["shop"]["binary_bytes"])
        self.assertEqual(reference["targets"]["shop"]["cache_bytes"],
                         frozen["targets"]["shop"]["cache_bytes"])
        self.assertEqual(reference["compiler_bytes"], frozen["compiler_bytes"])
        candidate = copy.deepcopy(reference)
        candidate["targets"]["shop"]["check_ms"] = 30.6
        self.assertEqual(perf.compare_release(candidate, reference), [])
        self.assertTrue(perf.compare_release(candidate, frozen))
        candidate["targets"]["shop"]["check_ms"] = 30.601
        self.assertTrue(perf.compare_release(candidate, reference))
        candidate = copy.deepcopy(reference)
        candidate["targets"]["shop"]["binary_bytes"] = (
            frozen["targets"]["shop"]["binary_bytes"] * 101 // 100 + 1
        )
        self.assertTrue(perf.compare_release(candidate, reference))


class Everyday(unittest.TestCase):
    def setUp(self):
        import ci_everyday
        self.guard = ci_everyday
        self.cases = ci_everyday.load_cases()
        self.results = []
        for key, case in self.cases.items():
            passed = case["status"] == "PASS"
            attempt = {
                "check": {"returncode": 0, "timed_out": False},
                "runs": {b: {"returncode": 0, "timed_out": False, "stdout": case["expected_stdout"]}
                         for b in ("vm", "jit", "native")},
            }
            first = copy.deepcopy(attempt)
            if not passed:
                first["check"]["returncode"] = 1
            self.results.append({"id": key, "sha256": case["sha256"], "source": case["source"],
                                 "first_try": first, "one_fix": None if passed else attempt})

    def test_changed_answer_and_hash(self):
        score = self.guard.score(self.cases, self.results, repairs=True)
        self.assertEqual(score["first_try_all3"], 30)
        self.assertEqual(score["one_fix_all3"], 40)
        for backend in ("vm", "jit", "native"):
            changed = copy.deepcopy(self.results)
            changed[0]["first_try"]["runs"][backend]["stdout"] += " "
            with self.assertRaisesRegex(ValueError, "01_calculator"):
                self.guard.score(self.cases, changed, repairs=True)
        self.results[0]["sha256"] = "0" * 64
        with self.assertRaisesRegex(ValueError, "01_calculator"):
            self.guard.score(self.cases, self.results, repairs=True)

    def test_distinguishes_skips_from_repair_regressions(self):
        for row in self.results:
            row["one_fix"] = None
        result = self.guard.score(self.cases, self.results, repairs=False)
        self.assertIsNone(result["one_fix_all3"])
        with self.assertRaisesRegex(ValueError, "03_dates"):
            self.guard.score(self.cases, self.results, repairs=True)
        with self.assertRaises(ValueError):
            self.guard.score(self.cases, self.results[:-1], repairs=False)
        with self.assertRaises(ValueError):
            self.guard.score(self.cases, self.results + self.results[:1], repairs=False)


if __name__ == "__main__":
    unittest.main()
