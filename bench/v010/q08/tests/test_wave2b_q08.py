#!/usr/bin/env python3
"""Focused Wave 2B verification tests for Q08 per-child RSS and dev --watch 95k harness."""
from __future__ import annotations

import os
from pathlib import Path
import sys
import tempfile
import unittest

Q08_DIR = Path(__file__).resolve().parent.parent
REPO_ROOT = Q08_DIR.parents[2]
sys.path.insert(0, str(Q08_DIR))

import run_q08  # noqa: E402
import verify_dev_watch  # noqa: E402


class TestQ08Wave2B(unittest.TestCase):
    def test_run_timed_isolates_per_child_peak_rss(self) -> None:
        with tempfile.TemporaryDirectory(prefix="q08-rss-") as td:
            cwd = Path(td)
            env = os.environ.copy()
            _, _, _, _, big_rss = run_q08.run_timed(
                [sys.executable, "-c", "b = bytearray(80 * 1024 * 1024); b[-1] = 1"],
                cwd,
                env,
            )
            _, _, _, _, small_rss = run_q08.run_timed(
                [sys.executable, "-c", "b = bytearray(1024 * 1024); b[-1] = 1"],
                cwd,
                env,
            )
            self.assertGreaterEqual(big_rss, 80 * 1024 * 1024)
            # Cumulative RUSAGE_CHILDREN would have reported >= big_rss for the small child.
            self.assertLess(small_rss, 40 * 1024 * 1024, f"RSS leaked from prior child: big={big_rss} small={small_rss}")

    def test_parse_peak_rss_bytes_darwin_and_linux(self) -> None:
        orig_plat = sys.platform
        try:
            sys.platform = "darwin"
            self.assertEqual(
                run_q08._parse_peak_rss_bytes("  46841856  maximum resident set size\n"),
                46841856,
            )
            sys.platform = "linux"
            self.assertEqual(
                run_q08._parse_peak_rss_bytes("\tMaximum resident set size (kbytes): 12345\n"),
                12345 * 1024,
            )
            self.assertIsNone(run_q08._parse_peak_rss_bytes("no stats here\n"))
        finally:
            sys.platform = orig_plat

    def test_dev_watch_small_and_95k_budget_enforcement(self) -> None:
        slime_bin = Path(os.environ.get("SLIME_BIN") or str(REPO_ROOT / "target" / "release" / "slime"))
        self.assertTrue(slime_bin.is_file(), f"missing slime binary: {slime_bin}")

        small, ok_small = verify_dev_watch.run_watch_probe(slime_bin, scale_95k=False)
        self.assertTrue(ok_small)
        self.assertEqual(small["results"], ["100", "105", "100"])
        self.assertEqual(small["swapped"], [1, 1])

        # Verify 95k-line generator executes live 100 -> 105 -> 100 reloads and fails closed when over budget.
        big, within = verify_dev_watch.run_watch_probe(slime_bin, scale_95k=True, max_reload_ms=0.001, timeout_s=45.0)
        self.assertGreaterEqual(big["lines"], 95_000)
        self.assertEqual(big["results"], ["100", "105", "100"])
        self.assertFalse(within, "impossible 0.001 ms budget must fail closed")
        self.assertEqual(big["status"], "Q08_DEV_WATCH_OVER_BUDGET")
        self.assertGreater(big["worst_reload_ms"], 0.0)


if __name__ == "__main__":
    unittest.main(verbosity=2)
