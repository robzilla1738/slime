"""Unit and small-host tests for the H06 speed lab (stdlib only)."""
from __future__ import annotations

import json
import sys
import tempfile
import unittest
from pathlib import Path

LAB = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(LAB))

from speedlab import build as build_mod, measure, oracle, plant, stats  # noqa: E402
from speedlab.manifest import load_manifest  # noqa: E402


class StatsTests(unittest.TestCase):
    def test_median_and_summary(self):
        self.assertEqual(stats.median([3, 1, 2]), 2)
        self.assertEqual(stats.median([4, 1, 2, 3]), 2.5)
        s = stats.summarize([0.9, 1.0, 1.2])
        self.assertEqual(s["n"], 3)
        self.assertEqual(s["min"], 0.9)
        self.assertEqual(s["max"], 1.2)
        self.assertEqual(s["median"], 1.0)

    def test_paired_ratio_ci_is_bounded_and_range_reported(self):
        old = [100, 101, 99, 102, 98]
        new = [102, 103, 101, 104, 100]
        summary = stats.paired_summary(old, new, resamples=500)
        ratio = summary["paired_ratio"]
        self.assertEqual(ratio["n"], 5)
        self.assertAlmostEqual(ratio["median"], 1.02, places=2)
        self.assertLessEqual(ratio["ci95"][0], ratio["median"])
        self.assertGreaterEqual(ratio["ci95"][1], ratio["median"])
        self.assertGreaterEqual(ratio["min"], 1.0)
        self.assertLessEqual(ratio["max"], 1.03)
        self.assertIsNone(stats.paired_summary(old, new, resamples=None)["paired_ratio"]["ci95"])

    def test_growth_fit_distinguishes_linear_and_quadratic(self):
        sizes = [1000, 2000, 4000]
        linear = {s: [s * 2.0] for s in sizes}
        quad = {s: [s * s * 1e-6] for s in sizes}
        fit_lin = stats.growth_fit(sizes, linear)
        fit_quad = stats.growth_fit(sizes, quad)
        self.assertLess(fit_lin["slope"], 1.05)
        self.assertGreater(fit_quad["slope"], 1.7)
        self.assertGreater(fit_quad["scaling_4x"], fit_lin["scaling_4x"])

    def test_growth_fit_min_aggregate(self):
        sizes = [1, 2, 4]
        values = {1: [10, 20], 2: [20, 40], 4: [40, 80]}
        fit = stats.growth_fit(sizes, values, aggregate="min")
        self.assertAlmostEqual(fit["scaling_4x"], 4.0, places=6)


class OracleAndManifestTests(unittest.TestCase):
    def test_oracle_known_values_match_workloads(self):
        self.assertEqual(oracle.checksum_loop(10), 750945947)
        self.assertEqual(oracle.unique_filter(5), 1774845957)
        self.assertEqual(oracle.sort_values(10), 546692421)
        self.assertEqual(oracle.expected_line("checksum_loop", 10), "750945947")

    def test_oracle_cache_roundtrip(self):
        with tempfile.TemporaryDirectory() as tmp:
            cache = Path(tmp)
            v1 = oracle.expected("unique_filter", 5, cache)
            self.assertEqual(v1, 1774845957)
            files = list(cache.glob("*.json"))
            self.assertEqual(len(files), 1)
            record = json.loads(files[0].read_text())
            self.assertEqual(record["oracle_sha256"], oracle.source_sha256())
            v2 = oracle.expected("unique_filter", 5, cache)
            self.assertEqual(v1, v2)

    def test_manifest_selects_required_limits_and_rows(self):
        manifest = load_manifest(LAB)
        limits = manifest["limits"]
        self.assertEqual(limits["runtime_regression_pct"], 2.0)
        self.assertEqual(limits["binary_growth_pct"], 1.0)
        self.assertEqual(limits["compile_growth_pct"], 15.0)
        self.assertEqual(limits["compile_growth_min_ms"], 25.0)
        self.assertEqual(limits["compiler_resident_bytes"], 2 * 1024**3)
        self.assertEqual(limits["scaling_4x_max"], 5.0)
        self.assertEqual(manifest["workloads"]["sort_values"]["rust_ratio_target"], 1.2)
        self.assertEqual(manifest["proof"]["slowdown_trials"], 20)
        self.assertEqual(manifest["proof"]["quadratic_trials"], 20)
        self.assertEqual(manifest["proof"]["unchanged_trials"], 100)

    def test_pinned_expected_covers_manifest_and_matches_oracle(self):
        manifest = load_manifest(LAB)
        pinned_path = LAB / "expected.json"
        self.assertTrue(pinned_path.is_file(), "expected.json is missing")
        pinned = json.loads(pinned_path.read_text())
        self.assertEqual(pinned["oracle_sha256"], oracle.source_sha256())
        for name, cfg in manifest["workloads"].items():
            sizes = {int(cfg["runtime_args"])} | {int(s) for s in cfg["growth_sizes"]}
            for n in sizes:
                self.assertIn(str(n), pinned["values"][name])
        # Check a small sample through the independent Python oracle.
        self.assertEqual(
            pinned["values"]["checksum_loop"]["1000000"],
            str(oracle.checksum_loop(1_000_000)),
        )
        self.assertEqual(
            pinned["values"]["unique_filter"]["2000"],
            str(oracle.unique_filter(2000)),
        )
        self.assertEqual(
            pinned["values"]["sort_values"]["10000"],
            str(oracle.sort_values(10000)),
        )


class PinnedExpectedTests(unittest.TestCase):
    def test_pinned_expected_fails_closed_on_missing_corrupt_or_stale(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            with self.assertRaises(FileNotFoundError):
                build_mod._pinned_expected(root)
            (root / "expected.json").write_text("{ not valid json", encoding="utf-8")
            with self.assertRaises(ValueError):
                build_mod._pinned_expected(root)
            stale = {"oracle_sha256": "0" * 64, "values": {}}
            (root / "expected.json").write_text(json.dumps(stale), encoding="utf-8")
            with self.assertRaises(ValueError):
                build_mod._pinned_expected(root)
            valid = {
                "oracle_sha256": oracle.source_sha256(),
                "values": {"checksum_loop": {"20000000": "457922353"}},
            }
            (root / "expected.json").write_text(json.dumps(valid), encoding="utf-8")
            self.assertEqual(build_mod._pinned_expected(root), valid["values"])


class PlantTests(unittest.TestCase):
    def test_slowdown_preserves_source_shape_and_only_replaces_once(self):
        source = (LAB / "workloads" / "checksum_loop.slime").read_text()
        mutated = plant.plant_slowdown_source(source, 2.0)
        self.assertNotEqual(source, mutated)
        self.assertEqual(mutated.count("// Planted slowdown control"), 1)
        self.assertIn("extra_acc", mutated)
        with self.assertRaises(ValueError):
            plant.plant_slowdown_source("pub fn main() -> i32 { 0 }\n", 2.0)

    def test_quadratic_replaces_set_with_nested_scan_once(self):
        source = (LAB / "workloads" / "unique_filter.slime").read_text()
        mutated = plant.plant_quadratic_source(source)
        self.assertNotIn("Set.with_capacity", mutated)
        self.assertIn("let mut values: Vec<u32>", mutated)
        self.assertIn("while j < values.len()", mutated)
        duplicated = source + "\n    let mut seen: Set<u32> = Set.with_capacity(n.to_usize())\n"
        with self.assertRaises(ValueError):
            plant.plant_quadratic_source(duplicated)

    def test_copy_tree_preserves_relative_files(self):
        with tempfile.TemporaryDirectory() as tmp:
            dst = Path(tmp) / "tree"
            plant.copy_workloads_tree(LAB / "workloads", dst)
            for expected in (
                "checksum_loop.slime",
                "checksum_loop.rs",
                "unique_filter.slime",
                "unique_filter.rs",
                "sort_values.slime",
                "sort_values.rs",
                "compile_probe.slime",
            ):
                self.assertTrue((dst / expected).is_file(), expected)


class MeasureTests(unittest.TestCase):
    def test_process_measurement_captures_output_and_counters(self):
        res = measure.run_process([sys.executable, "-c", "print(12345)"], timeout=10)
        self.assertEqual(res["exit_code"], 0)
        self.assertFalse(res["timed_out"])
        self.assertEqual(res["stdout"].strip(), "12345")
        self.assertGreater(res["wall_ns"], 0)
        self.assertGreater(res["cpu_ns"], 0)
        self.assertGreater(res["peak_bytes"], 0)
        if sys.platform == "darwin":
            self.assertGreater(res["instructions"], 0)
            self.assertGreater(res["cycles"], 0)
            self.assertIsNotNone(res["energy_nj"])
            self.assertIn("ri_energy_nj", res["energy_source"])

    def test_timeout_is_recorded(self):
        res = measure.run_process([sys.executable, "-c", "import time; time.sleep(5)"], timeout=0.2)
        self.assertTrue(res["timed_out"])

    def test_nonzero_exit_is_not_success(self):
        res = measure.run_process([sys.executable, "-c", "raise SystemExit(7)"], timeout=10)
        self.assertFalse(res["timed_out"])
        self.assertEqual(res["exit_code"], 7)


if __name__ == "__main__":
    unittest.main()
