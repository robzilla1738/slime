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


class TestZ04DdcValidation(unittest.TestCase):
    """Fail-closed CLI validation tests (do not require SLIME to run)."""

    def test_work_traversal_dot_and_symlink_rejected_for_both_subcommands(self) -> None:
        fake_slime = Path(sys.executable)
        symlink_name = ".z04_test_symlink"
        symlink_path = ROOT / symlink_name
        escape_path = ROOT.parent / "__z04_escape_probe__"
        try:
            if symlink_path.is_symlink() or symlink_path.exists():
                symlink_path.unlink()
            symlink_path.symlink_to(ROOT / "compiler")
            for sub in ("verify", "trojan-test"):
                for bad_work in ("", ".", "..", "../__z04_escape_probe__", "sub/../../__z04_escape_probe__", symlink_name, "/tmp/z04_abs"):
                    r = subprocess.run(
                        [sys.executable, str(DDC), sub, "--slime", str(fake_slime), "--work", bad_work],
                        cwd=ROOT,
                        capture_output=True,
                        text=True,
                    )
                    self.assertEqual(r.returncode, 2, msg=f"{sub} --work {bad_work!r}: rc={r.returncode} stderr={r.stderr}")
                    self.assertFalse(escape_path.exists(), msg=f"{sub} created path outside ROOT for {bad_work!r}")
                    self.assertTrue((ROOT / "compiler").exists(), msg=f"{sub} touched symlink target")
        finally:
            if symlink_path.is_symlink():
                symlink_path.unlink()
            if escape_path.exists():
                shutil.rmtree(escape_path)

    def test_missing_or_duplicate_cc_rejected_for_both_subcommands(self) -> None:
        fake_slime = Path(sys.executable)
        cc_existing = "/usr/bin/clang" if os.access("/usr/bin/clang", os.X_OK) else shutil.which("cc")
        self.assertIsNotNone(cc_existing, "expected at least one host C compiler")
        assert cc_existing is not None
        for sub in ("verify", "trojan-test"):
            for cc_args in (
                ["--cc", "/nonexistent/slime-z04-missing-clang"],
                ["--cc", cc_existing, "--cc", "/nonexistent/slime-z04-missing-clang"],
                ["--cc", cc_existing, "--cc", cc_existing],
            ):
                r = subprocess.run(
                    [sys.executable, str(DDC), sub, "--slime", str(fake_slime), *cc_args, "--work", ".z04_test_cc"],
                    cwd=ROOT,
                    capture_output=True,
                    text=True,
                )
                self.assertEqual(r.returncode, 2, msg=f"{sub} {cc_args}: rc={r.returncode} stderr={r.stderr}")
                self.assertFalse((ROOT / ".z04_test_cc").exists())


if __name__ == "__main__":
    unittest.main()
