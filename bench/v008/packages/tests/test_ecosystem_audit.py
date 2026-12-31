"""Unit & negative-control tests for bench/v008/packages/ecosystem_audit.py."""

from __future__ import annotations

import json
import os
from pathlib import Path
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import ecosystem_audit as ea  # noqa: E402


def _find_slime_bin() -> Path:
    env_bin = os.environ.get("SLIME_BIN")
    if env_bin:
        return Path(env_bin).resolve(strict=True)
    repo = Path(__file__).resolve().parents[3]
    for cand in (repo / "target/release/slime", repo / "target/debug/slime"):
        if cand.is_file():
            return cand
    raise unittest.SkipTest("SLIME_BIN not set and no built slime binary found")


def _write_pkg(root: Path, name: str, manifest: str, lib_src: str) -> Path:
    p = root / "packages" / name
    (p / "src").mkdir(parents=True, exist_ok=True)
    (p / "slime.toml").write_text(manifest, encoding="utf-8")
    (p / "src" / "lib.slime").write_text(lib_src, encoding="utf-8")
    return p


class EcosystemAuditTests(unittest.TestCase):
    def setUp(self) -> None:
        self.slime = _find_slime_bin()

    def test_clean_grant_free_package_passes_and_is_deterministic(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            repo = Path(td)
            _write_pkg(
                repo,
                "alpha",
                '[package]\nname = "alpha"\nversion = "0.1.0"\nedition = "0.5"\n'
                'license = "MIT"\nslime = ">=0.0.10"\n\n[lib]\npath = "src/lib.slime"\n',
                'pub fn add1(x: u32) -> u32 { x + 1u32 }\n'
                'test "adds one" { assert add1(4u32) == 5u32 }\n',
            )
            _write_pkg(
                repo,
                "alpha/tests/invalid",
                '[package]\nname = "bad_fixture"\nversion = "0.0.1"\n',
                "this is not valid slime",
            )
            r1, c1 = ea.run_audit(repo, self.slime, strict_trusted=True)
            r2, c2 = ea.run_audit(repo, self.slime, strict_trusted=True)
            self.assertEqual(c1, 0)
            self.assertEqual(c2, 0)
            self.assertEqual(json.dumps(r1, sort_keys=True), json.dumps(r2, sort_keys=True))
            self.assertEqual(r1["summary"]["total_packages"], 1)
            self.assertEqual(r1["summary"]["excluded_fixtures"], 1)
            self.assertEqual(r1["summary"]["grant_free_packages"], 1)
            self.assertEqual(r1["summary"]["consumer_passed"], 1)
            self.assertEqual(r1["summary"]["tests_passed_packages"], 1)

    def test_trusted_package_without_tests_or_obligations_fails_strict(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            repo = Path(td)
            _write_pkg(
                repo,
                "unverified_ffi",
                '[package]\nname = "unverified_ffi"\nversion = "0.1.0"\nedition = "0.5"\n'
                'trusted = true\n\n[lib]\npath = "src/lib.slime"\n',
                'extern "c" {\n    fn ext_ping() -> u32\n}\npub fn ping() -> u32 { ext_ping() }\n',
            )
            report, code = ea.run_audit(repo, self.slime, strict_trusted=True)
            self.assertEqual(code, 1)
            self.assertEqual(report["summary"]["trusted_packages"], 1)
            self.assertEqual(report["summary"]["grant_free_packages"], 0)
            self.assertTrue(report["packages"][0]["escalation_blocked"])
            self.assertTrue(report["packages"][0]["consumer_ok"])
            self.assertEqual(report["failures"]["trusted_unverified_self"], ["packages/unverified_ffi"])

    def test_missing_metadata_is_not_fabricated(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            repo = Path(td)
            _write_pkg(
                repo,
                "bare",
                '[package]\nname = "bare"\nversion = "0.1.0"\nedition = "0.5"\n\n[lib]\npath = "src/lib.slime"\n',
                "pub fn zero() -> u32 { 0u32 }\n",
            )
            report, code = ea.run_audit(repo, self.slime, strict_trusted=True)
            self.assertEqual(code, 0)
            pkg = report["packages"][0]
            self.assertIsNone(pkg["license"])
            self.assertIsNone(pkg["slime_requirement"])
            self.assertFalse(pkg["has_readme"])
            self.assertEqual(report["summary"]["with_license"], 0)
            self.assertEqual(report["summary"]["with_slime_compat"], 0)

    def test_broken_package_fails_check_and_consumer_audit(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            repo = Path(td)
            _write_pkg(
                repo,
                "broken",
                '[package]\nname = "broken"\nversion = "0.1.0"\nedition = "0.5"\n\n[lib]\npath = "src/lib.slime"\n',
                "pub fn bad() -> u32 { \"nope\" }\n",
            )
            report, code = ea.run_audit(repo, self.slime, strict_trusted=True)
            self.assertEqual(code, 1)
            self.assertEqual(report["failures"]["check"], ["packages/broken"])
            self.assertEqual(report["failures"]["consumer"], ["packages/broken"])

    def test_fail_closed_verify_test_json_comment_obligation_and_caps_list(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            repo = Path(td)
            _write_pkg(
                repo,
                "list_caps",
                '[package]\nname = "list_caps"\nversion = "0.1.0"\nedition = "0.5"\n'
                'capabilities = ["Net"]\n\n[lib]\npath = "src/lib.slime"\n',
                "pub fn ok() -> u32 { 1u32 }\n",
            )
            _write_pkg(
                repo,
                "fake_trusted",
                '[package]\nname = "fake_trusted"\nversion = "0.1.0"\nedition = "0.5"\n'
                'trusted = true\n\n[lib]\npath = "src/lib.slime"\n',
                '// @slime-obligation(id="fake", kind="alignment", expr="true")\n'
                'pub fn bad() -> u32 { 1u32 }\n'
                'test "fails" { assert false }\n',
            )
            fake_cli = repo / "fake_slime.py"
            fake_cli.write_text(
                "#!/usr/bin/env python3\n"
                "import sys\n"
                "cmd = sys.argv[1]\n"
                "if cmd == 'verify':\n"
                "    print('NOT-JSON')\n"
                "    sys.exit(2)\n"
                "if cmd == 'test':\n"
                "    print('TRUNCATED')\n"
                "    sys.exit(0)\n"
                "sys.exit(0)\n",
                encoding="utf-8",
            )
            os.chmod(fake_cli, 0o755)
            report, code = ea.run_audit(repo, fake_cli, strict_trusted=True)
            self.assertEqual(code, 1)
            by_name = {p["name"]: p for p in report["packages"]}
            self.assertFalse(by_name["list_caps"]["grant_free"])
            self.assertEqual(by_name["list_caps"]["grants"], ["Net"])
            self.assertFalse(by_name["list_caps"]["verify_ok"])
            self.assertIn("packages/list_caps", report["failures"]["verify"])
            self.assertFalse(by_name["fake_trusted"]["test_ok"])
            self.assertFalse(by_name["fake_trusted"]["trusted_self_verified"])
            self.assertIn("packages/fake_trusted", report["failures"]["test"])
            self.assertIn("packages/fake_trusted", report["failures"]["trusted_unverified_self"])


if __name__ == "__main__":
    unittest.main()
