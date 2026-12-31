"""Focused verification tests for Z04 Diverse Double-Compiling (`ddc_verify.py`)."""

from __future__ import annotations

import json
import os
import shutil
import subprocess
import sys
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
DDC = ROOT / "tools" / "bootstrap" / "ddc_verify.py"
SLIME = os.environ.get("SLIME", "")


@unittest.skipUnless(SLIME and os.access(SLIME, os.X_OK), "set SLIME=/path/to/slime")
class TestZ04Ddc(unittest.TestCase):
    def test_clean_ddc_and_env_reproducibility(self) -> None:
        r = subprocess.run(
            [sys.executable, str(DDC), "verify", "--slime", SLIME, "--work", ".z04_test_verify"],
            cwd=ROOT,
            capture_output=True,
            text=True,
        )
        self.assertEqual(r.returncode, 0, msg=r.stderr or r.stdout)
        data = json.loads(r.stdout)
        self.assertEqual(data["verdict"], "PASS")
        checks = data["checks"]
        self.assertTrue(checks["fixed_point_c"])
        self.assertTrue(checks["fixed_point_bin"])
        self.assertTrue(checks["diverse_seeds_differ"])
        self.assertTrue(checks["ddc_rust_seed_c_equal"])
        self.assertTrue(checks["ddc_rust_seed_bin_equal"])
        self.assertTrue(checks["env_perturb_c_equal"])
        self.assertTrue(checks["env_perturb_bin_equal"])
        self.assertTrue(checks["self_check_clean_all_paths"])

    def test_planted_thompson_trojan_fools_naive_but_caught_by_ddc(self) -> None:
        r = subprocess.run(
            [sys.executable, str(DDC), "trojan-test", "--slime", SLIME, "--work", ".z04_test_trojan"],
            cwd=ROOT,
            capture_output=True,
            text=True,
        )
        self.assertEqual(r.returncode, 0, msg=r.stderr or r.stdout)
        data = json.loads(r.stdout)
        self.assertEqual(data["verdict"], "PASS")
        self.assertTrue(data["naive_self_host_fooled"])
        self.assertTrue(data["user_output_infected"])
        self.assertTrue(data["ddc_caught_trojan"])
        self.assertEqual(data["trojan_s2_c_sha256"], data["trojan_s3_c_sha256"])
        self.assertEqual(data["trojan_s2_bin_sha256"], data["trojan_s3_bin_sha256"])
        self.assertNotEqual(data["trojan_s2_c_sha256"], data["clean_s2_c_sha256"])
        self.assertNotEqual(data["trojan_s2_bin_sha256"], data["clean_s2_bin_sha256"])

    def test_missing_compiler_fails_closed(self) -> None:
        r = subprocess.run(
            [sys.executable, str(DDC), "verify", "--slime", SLIME, "--cc", "/nonexistent/cc"],
            cwd=ROOT,
            capture_output=True,
            text=True,
        )
        self.assertNotEqual(r.returncode, 0)

    def test_absolute_work_dir_rejected(self) -> None:
        r = subprocess.run(
            [sys.executable, str(DDC), "verify", "--slime", SLIME, "--work", "/tmp/z04_abs"],
            cwd=ROOT,
            capture_output=True,
            text=True,
        )
        self.assertNotEqual(r.returncode, 0)

    def tearDown(self) -> None:
        for name in (".z04_test_verify", ".z04_test_trojan"):
            p = ROOT / name
            if p.exists():
                shutil.rmtree(p)


if __name__ == "__main__":
    unittest.main()
