#!/usr/bin/env python3
"""Smoke & negative-control test for X09 compiled native Slime batch=32 CNN probe."""
from __future__ import annotations

import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

import verify_x09

SCRIPT_DIR = Path(__file__).resolve().parent
REPO_ROOT = SCRIPT_DIR.parents[2]


class TestX09NativeCnnProbe(unittest.TestCase):
    def test_native_slime_b32_cnn_matches_oracle_and_rejects_tamper(self) -> None:
        slime_bin = Path(os.environ.get("SLIME_BIN") or str(REPO_ROOT / "target" / "release" / "slime"))
        self.assertTrue(slime_bin.is_file(), f"missing slime binary: {slime_bin}")
        man = json.loads((verify_x09.FIX_DIR / "manifest.json").read_text(encoding="utf-8"))
        cnn_ref, preds = verify_x09.python_cnn_oracle(man)
        labels = man["image_inference"]["labels"]
        self.assertEqual(sum(p == lbl for p, lbl in zip(preds, labels)), 32)

        with tempfile.TemporaryDirectory(prefix="x09-native-cnn-") as td:
            out_dir = Path(td)
            res = verify_x09.run_slime_native_cnn_probe(slime_bin, man, out_dir, cnn_ref, labels)
            self.assertEqual(res["batch"], 32)
            self.assertGreater(int(res["binary_bytes"]), 0)
            self.assertGreater(float(res["wall_ms"]), 0.0)
            self.assertEqual(res["error_vs_numpy_f64"]["accuracy"], "32/32")
            self.assertEqual(res["error_vs_numpy_f64"]["non_finite"], 0)
            self.assertLess(float(res["error_vs_numpy_f64"]["max_abs"]), 1.0e-5)

            # Negative control: missing/truncated fixture fails closed.
            bad_fix = out_dir / "bad_fix"
            bad_fix.mkdir()
            shutil.copy2(verify_x09.FIX_DIR / man["image_inference"]["weights_file"], bad_fix)
            (bad_fix / man["image_inference"]["file"]).write_bytes(b"\x00" * 16)
            env = os.environ.copy()
            env["SLIME_GRANT_FS_ROOT"] = str(bad_fix.resolve())
            env["SLIME_GRANT_FS_RO"] = "1"
            proc = subprocess.run(
                [str(out_dir / "x09_native_cnn_b32" / "main")],
                cwd=bad_fix,
                env=env,
                capture_output=True,
                text=True,
            )
            self.assertNotEqual(proc.returncode, 0, "truncated fixture must fail closed")


if __name__ == "__main__":
    unittest.main(verbosity=2)
