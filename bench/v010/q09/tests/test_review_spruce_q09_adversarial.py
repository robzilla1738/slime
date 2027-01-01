"""Blind adversarial review tests for PR #587 (order Q09 local release rehearsal)."""

from __future__ import annotations

import json
import os
import pathlib
import shutil
import subprocess
import sys
import tempfile
import unittest

REPO = pathlib.Path(__file__).resolve().parents[4]
sys.path.insert(0, str(REPO / "bench/v010/q09"))
import rehearse_release as q09  # noqa: E402


class ReviewSpruceQ09AdversarialTests(unittest.TestCase):
    def setUp(self) -> None:
        self.wf_text = (REPO / ".github/workflows/release.yml").read_text(encoding="utf-8")

    def test_real_workflow_disabled_and_tampered_variants_rejected(self) -> None:
        self.assertEqual(q09.check_release_workflow(self.wf_text), [])
        self.assertNotIn("push:", "\n".join(ln for ln in self.wf_text.splitlines()[:20]))
        self.assertIn("default: true", self.wf_text)
        self.assertIn("if: ${{ inputs.rehearsal == false }}", self.wf_text)

        # Re-adding push.tags must fail.
        with_push = self.wf_text.replace(
            "  workflow_dispatch:\n",
            "  push:\n    tags:\n      - 'v*'\n  workflow_dispatch:\n",
            1,
        )
        self.assertTrue(q09.check_release_workflow(with_push), "push.tags must be rejected")

        # Flipping rehearsal default to false must fail.
        default_false = self.wf_text.replace("default: true", "default: false", 1)
        self.assertTrue(q09.check_release_workflow(default_false), "default: false must be rejected")

        # Dropping the rehearsal==false gate must fail.
        no_gate = self.wf_text.replace("if: ${{ inputs.rehearsal == false }}", "if: always()", 1)
        self.assertTrue(q09.check_release_workflow(no_gate), "missing rehearsal gate must be rejected")

        # Dropping --draft must fail.
        no_draft = self.wf_text.replace("--draft", "", 1)
        self.assertTrue(q09.check_release_workflow(no_draft), "missing --draft must be rejected")

        # Dropping non-draft overwrite refusal must fail.
        no_guard = self.wf_text.replace('is_draft" != "true"', 'is_draft" != "false"', 1)
        self.assertTrue(q09.check_release_workflow(no_guard), "missing non-draft guard must be rejected")

        # Also check flow-style `on: [push]` and alternative auto-triggers (`schedule:`, `release:`).
        for variant_name, bad_yaml in [
            ("flow_push", self.wf_text.replace("on:\n", "on: [push]\n", 1)),
            ("schedule", self.wf_text.replace("  workflow_dispatch:\n", "  schedule:\n    - cron: '0 0 * * *'\n  workflow_dispatch:\n", 1)),
            ("release_event", self.wf_text.replace("  workflow_dispatch:\n", "  release:\n    types: [published]\n  workflow_dispatch:\n", 1)),
        ]:
            errs = q09.check_release_workflow(bad_yaml)
            self.assertTrue(errs, f"check_release_workflow missed auto-trigger variant: {variant_name}")

    def test_verify_sha256sums_rejects_tamper_missing_malformed_and_traversal(self) -> None:
        with tempfile.TemporaryDirectory(prefix="slime-q09-spruce-sha-") as td:
            base = pathlib.Path(td)
            good = base / "artifact.bin"
            good.write_bytes(b"slime-release-bytes")
            sha_file = q09.write_sha256sums(base, ["artifact.bin"])
            self.assertEqual(q09.verify_sha256sums(sha_file), [])

            # Flip 1 byte.
            good.write_bytes(b"slime-release-byteS")
            self.assertTrue(q09.verify_sha256sums(sha_file))

            # Missing file.
            good.unlink()
            self.assertTrue(q09.verify_sha256sums(sha_file))

            # Malformed line.
            sha_file.write_text("not-a-valid-checksum-line\n", encoding="utf-8")
            self.assertTrue(q09.verify_sha256sums(sha_file))

            # Path traversal outside staging dir must be rejected.
            outside = base / f"q09-outside-{os.getpid()}.txt"
            try:
                outside.write_bytes(b"outside-secret")
                sub = base / "stage"
                (sub / "nested").mkdir(parents=True)
                outside_sha = q09.sha256_file(outside)
                trav = sub / "SHA256SUMS"
                trav.write_text(f"{outside_sha}  nested/../../{outside.name}\n", encoding="utf-8")
                self.assertTrue(
                    q09.verify_sha256sums(trav),
                    "verify_sha256sums must reject path traversal escaping staging directory",
                )
            finally:
                outside.unlink(missing_ok=True)

    def test_signing_rejects_tampered_manifest_wrong_tag_and_wrong_pubkey(self) -> None:
        sign_py = REPO / "tools/redteam/sign_release.py"
        with tempfile.TemporaryDirectory(prefix="slime-q09-spruce-sig-") as td:
            base = pathlib.Path(td)
            payload = base / "asset.txt"
            payload.write_text("hello-q09\n", encoding="utf-8")
            sums = q09.write_sha256sums(base, ["asset.txt"])
            manifest = base / "release-manifest.json"
            sig = base / "release-manifest.sig.json"
            key = base / "ephemeral.pem"
            other_key = base / "other.pem"
            other_sig = base / "other.sig.json"

            subprocess.run(
                [sys.executable, "-B", str(sign_py), "manifest", "--tag", "v0.0.10-rehearsal", "--out", str(manifest), str(payload), str(sums)],
                check=True,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
            )
            for k in (key, other_key):
                subprocess.run(["openssl", "genpkey", "-algorithm", "ED25519", "-out", str(k)], check=True)
                os.chmod(k, 0o600)
            subprocess.run(
                [sys.executable, "-B", str(sign_py), "sign", "--tag", "v0.0.10-rehearsal", "--manifest", str(manifest), "--key", str(key), "--out", str(sig)],
                check=True,
            )
            subprocess.run(
                [sys.executable, "-B", str(sign_py), "sign", "--tag", "v0.0.10-rehearsal", "--manifest", str(manifest), "--key", str(other_key), "--out", str(other_sig)],
                check=True,
            )
            pub = json.loads(sig.read_text(encoding="utf-8"))["ed25519_pubkey"]
            other_pub = json.loads(other_sig.read_text(encoding="utf-8"))["ed25519_pubkey"]

            ok = subprocess.run(
                [sys.executable, "-B", str(sign_py), "verify", "--tag", "v0.0.10-rehearsal", "--manifest", str(manifest), "--sig", str(sig), "--pubkey", pub],
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                check=False,
            )
            self.assertEqual(ok.returncode, 0, ok.stderr.decode())

            # Wrong tag.
            bad_tag = subprocess.run(
                [sys.executable, "-B", str(sign_py), "verify", "--tag", "v0.1.0", "--manifest", str(manifest), "--sig", str(sig), "--pubkey", pub],
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                check=False,
            )
            self.assertNotEqual(bad_tag.returncode, 0)

            # Wrong pubkey.
            bad_pub = subprocess.run(
                [sys.executable, "-B", str(sign_py), "verify", "--tag", "v0.0.10-rehearsal", "--manifest", str(manifest), "--sig", str(sig), "--pubkey", other_pub],
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                check=False,
            )
            self.assertNotEqual(bad_pub.returncode, 0)

            # Tampered asset on disk.
            payload.write_text("tampered\n", encoding="utf-8")
            bad_asset = subprocess.run(
                [sys.executable, "-B", str(sign_py), "verify", "--tag", "v0.0.10-rehearsal", "--manifest", str(manifest), "--sig", str(sig), "--pubkey", pub],
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                check=False,
            )
            self.assertNotEqual(bad_asset.returncode, 0)

    def test_inventory_accuracy_and_no_personal_paths(self) -> None:
        inv = q09.build_dependency_license_inventory(REPO)
        # Q06 added ten imaging packages after the 101-manifest data structure batch.
        discovered = sorted(
            m.parent.relative_to(REPO).as_posix()
            for m in (REPO / "packages").rglob("slime.toml")
            if "/tests/" not in m.relative_to(REPO).as_posix()
        )
        self.assertEqual(inv["workspace_version"], "0.0.10")
        self.assertGreaterEqual(inv["rust_crates"]["count"], 140)
        self.assertEqual(len(discovered), 111)
        self.assertEqual(inv["slime_packages"]["count"], len(discovered))
        self.assertEqual(inv["slime_packages"]["missing_license_count"], 0)
        raw = json.dumps(inv)
        self.assertNotIn(str(pathlib.Path.home()), raw)
        self.assertNotIn("/Users/", raw)

    def test_docs_contain_no_personal_paths_and_keep_hold_status(self) -> None:
        for rel in ("docs/v0.1.0/release-notes-v0.1.0-draft.md", "docs/v0.1.0/evidence/orders/Q09/README.md"):
            text = (REPO / rel).read_text(encoding="utf-8")
            self.assertNotIn(str(pathlib.Path.home()), text)
            self.assertNotIn("/Users/", text)
            self.assertIn("publication_authorized: false", text)
            self.assertIn("0.0.10", text)


if __name__ == "__main__":
    unittest.main()
