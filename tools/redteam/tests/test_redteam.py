#!/usr/bin/env python3
"""Unit and negative-control tests for tools/redteam (scoreboard, SBOM, Ed25519 signing)."""

from __future__ import annotations

import json
import pathlib
import subprocess
import sys
import tempfile
import unittest

REPO = pathlib.Path(__file__).resolve().parents[3]
REDTEAM = REPO / "tools" / "redteam"
sys.path.insert(0, str(REDTEAM))

import attack_runner  # noqa: E402
import sbom  # noqa: E402


class RedteamToolTests(unittest.TestCase):
    def test_shipped_scoreboard_passes_gate(self) -> None:
        errors = attack_runner.check_scoreboard(REPO, REDTEAM / "scoreboard.json")
        self.assertEqual(errors, [])

    def test_scoreboard_rejects_open_high_and_missing_test(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            p = pathlib.Path(td) / "sb.json"
            p.write_text(
                json.dumps({
                    "surfaces": ["compiler", "packages", "recorder", "server"],
                    "findings": [
                        {
                            "id": "BAD-1",
                            "severity": "high",
                            "status": "open",
                            "title": "open high",
                            "regression_test": "does/not/exist.rs",
                        }
                    ],
                }),
                encoding="utf-8",
            )
            errors = attack_runner.check_scoreboard(REPO, p)
            self.assertEqual(len(errors), 2)
            self.assertTrue(any("open high finding" in e for e in errors))
            self.assertTrue(any("missing regression test" in e for e in errors))

    def test_sbom_is_deterministic_and_lists_components(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            art = pathlib.Path(td) / "slime-test.tar.gz"
            art.write_bytes(b"deterministic-artifact-bytes")
            out1 = json.dumps(sbom.build_sbom(REPO, [art]), sort_keys=True)
            out2 = json.dumps(sbom.build_sbom(REPO, [art]), sort_keys=True)
            self.assertEqual(out1, out2)
            parsed = json.loads(out1)
            self.assertEqual(parsed["bomFormat"], "CycloneDX")
            self.assertEqual(parsed["specVersion"], "1.5")
            names = {c["name"] for c in parsed["components"]}
            self.assertIn("slime-pkg", names)
            self.assertIn("slime-runtime/slime-rt-c", names)
            self.assertIn("slime-std/crypto", names)

    def test_sign_release_roundtrip_and_tamper_controls(self) -> None:
        signer = REDTEAM / "sign_release.py"
        with tempfile.TemporaryDirectory() as td:
            d = pathlib.Path(td)
            asset = d / "slime-kit.tar.gz"
            asset.write_bytes(b"release-kit-content")
            manifest = d / "release-manifest.json"
            sig = d / "release-manifest.sig.json"
            key = d / "key.pem"
            wrong_key = d / "wrong.pem"

            subprocess.run(["openssl", "genpkey", "-algorithm", "ED25519", "-out", str(key)], check=True, capture_output=True)
            subprocess.run(["openssl", "genpkey", "-algorithm", "ED25519", "-out", str(wrong_key)], check=True, capture_output=True)
            subprocess.run([sys.executable, "-B", str(signer), "manifest", "--tag", "v0.1.0", "--out", str(manifest), str(asset)], check=True)
            subprocess.run([sys.executable, "-B", str(signer), "sign", "--tag", "v0.1.0", "--manifest", str(manifest), "--key", str(key), "--out", str(sig)], check=True)
            pub = json.loads(sig.read_text(encoding="utf-8"))["ed25519_pubkey"]

            ok = subprocess.run([sys.executable, "-B", str(signer), "verify", "--manifest", str(manifest), "--sig", str(sig), "--pubkey", pub], capture_output=True, text=True)
            self.assertEqual(ok.returncode, 0, ok.stderr)

            # Wrong key fails.
            wrong_sig = d / "wrong.sig.json"
            subprocess.run([sys.executable, "-B", str(signer), "sign", "--tag", "v0.1.0", "--manifest", str(manifest), "--key", str(wrong_key), "--out", str(wrong_sig)], check=True)
            wrong_pub = json.loads(wrong_sig.read_text(encoding="utf-8"))["ed25519_pubkey"]
            bad_pk = subprocess.run([sys.executable, "-B", str(signer), "verify", "--manifest", str(manifest), "--sig", str(sig), "--pubkey", wrong_pub], capture_output=True, text=True)
            self.assertNotEqual(bad_pk.returncode, 0)

            # Tampered asset fails.
            asset.write_bytes(b"TAMPERED")
            bad_asset = subprocess.run([sys.executable, "-B", str(signer), "verify", "--manifest", str(manifest), "--sig", str(sig), "--pubkey", pub], capture_output=True, text=True)
            self.assertNotEqual(bad_asset.returncode, 0)


if __name__ == "__main__":
    unittest.main()
