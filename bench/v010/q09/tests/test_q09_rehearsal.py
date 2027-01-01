"""Focused passing and negative-control tests for Q09 release rehearsal."""

from __future__ import annotations

import pathlib
import sys
import tempfile
import unittest

Q09_DIR = pathlib.Path(__file__).resolve().parents[1]
REPO_ROOT = pathlib.Path(__file__).resolve().parents[4]
sys.path.insert(0, str(Q09_DIR))

import rehearse_release as rr  # noqa: E402


class Q09RehearsalTests(unittest.TestCase):
    def test_release_workflow_disabled_for_auto_publish(self) -> None:
        text = (REPO_ROOT / ".github/workflows/release.yml").read_text(encoding="utf-8")
        self.assertEqual(rr.check_release_workflow(text), [])

    def test_release_workflow_rejects_push_tags_and_missing_rehearsal_gate(self) -> None:
        text = (REPO_ROOT / ".github/workflows/release.yml").read_text(encoding="utf-8")
        with_push = text.replace(
            "  workflow_dispatch:\n",
            "  push:\n    tags:\n      - 'v*'\n  workflow_dispatch:\n",
            1,
        )
        self.assertTrue(any("push:" in e for e in rr.check_release_workflow(with_push)))

        without_default = text.replace("        default: true\n", "        default: false\n", 1)
        self.assertTrue(any("default to true" in e for e in rr.check_release_workflow(without_default)))

        without_draft = text.replace("--draft", "")
        self.assertTrue(any("--draft" in e for e in rr.check_release_workflow(without_draft)))

        without_gate = text.replace("        if: ${{ inputs.rehearsal == false }}\n", "")
        self.assertTrue(any("inputs.rehearsal == false" in e for e in rr.check_release_workflow(without_gate)))

    def test_sha256sums_pass_and_tamper_control(self) -> None:
        with tempfile.TemporaryDirectory(prefix="q09-sha-") as td:
            d = pathlib.Path(td)
            art = d / "sample.tar.gz"
            art.write_bytes(b"slime-release-payload-bytes")
            sha = rr.write_sha256sums(d, [art.name])
            self.assertEqual(rr.verify_sha256sums(sha), [])

            art.write_bytes(b"slime-release-payload-bytet")
            errs = rr.verify_sha256sums(sha)
            self.assertEqual(len(errs), 1)
            self.assertIn("checksum mismatch", errs[0])

    def test_ephemeral_signing_and_all_negative_controls(self) -> None:
        wf = (REPO_ROOT / ".github/workflows/release.yml").read_text(encoding="utf-8")
        with tempfile.TemporaryDirectory(prefix="q09-sign-") as td:
            stage = pathlib.Path(td)
            arch = stage / "slime-0.0.10-test.tar.gz"
            arch.write_bytes(b"immutable-candidate-archive")
            rr.write_sha256sums(stage, [arch.name])
            rr.run_cmd([
                sys.executable, "-B", str(REPO_ROOT / "tools/redteam/sign_release.py"), "manifest",
                "--tag", "v0.0.10-rehearsal",
                "--out", str(stage / "release-manifest.json"),
                str(stage / arch.name),
                str(stage / "SHA256SUMS"),
            ], cwd=REPO_ROOT)
            res = rr.exercise_signing_and_tamper_controls(REPO_ROOT, stage, "v0.0.10-rehearsal", wf, arch.name)
            self.assertTrue(res["ephemeral_sign_verify_ok"])
            self.assertTrue(res["private_key_deleted"])
            self.assertTrue(all(res["negative_controls"].values()), res["negative_controls"])

    def test_dependency_and_license_inventory_complete(self) -> None:
        inv = rr.build_dependency_license_inventory(REPO_ROOT)
        self.assertGreater(inv["rust_crates"]["count"], 50)
        self.assertEqual(inv["slime_packages"]["count"], 66)
        self.assertEqual(inv["slime_packages"]["missing_license_count"], 0)


if __name__ == "__main__":
    unittest.main()
