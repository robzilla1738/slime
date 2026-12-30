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

    def test_round2_sign_release_and_sbom_hardening(self) -> None:
        signer = REDTEAM / "sign_release.py"
        with tempfile.TemporaryDirectory() as td:
            d = pathlib.Path(td)
            key = d / "key.pem"
            subprocess.run(["openssl", "genpkey", "-algorithm", "ED25519", "-out", str(key)], check=True, capture_output=True)
            rel = d / "rel"
            rel.mkdir()
            asset = rel / "a.bin"
            asset.write_bytes(b"ok")
            manifest = rel / "manifest.json"
            sig = rel / "sig.json"

            # Newline in --tag must fail.
            bad_tag = subprocess.run([sys.executable, "-B", str(signer), "manifest", "--tag", "v0.1.0\nextra", "--out", str(manifest), str(asset)], capture_output=True, text=True)
            self.assertNotEqual(bad_tag.returncode, 0)

            # Duplicate basenames must fail.
            d1, d2 = d / "d1", d / "d2"
            d1.mkdir(); d2.mkdir()
            f1, f2 = d1 / "dup.bin", d2 / "dup.bin"
            f1.write_bytes(b"1"); f2.write_bytes(b"2")
            dup_man = subprocess.run([sys.executable, "-B", str(signer), "manifest", "--tag", "v0.1.0", "--out", str(manifest), str(f1), str(f2)], capture_output=True, text=True)
            self.assertNotEqual(dup_man.returncode, 0)

            # Valid manifest + signature + --tag rollback pin check.
            subprocess.run([sys.executable, "-B", str(signer), "manifest", "--tag", "v0.0.9", "--out", str(manifest), str(asset)], check=True)
            subprocess.run([sys.executable, "-B", str(signer), "sign", "--tag", "v0.0.9", "--manifest", str(manifest), "--key", str(key), "--out", str(sig)], check=True)
            pub = json.loads(sig.read_text(encoding="utf-8"))["ed25519_pubkey"]
            rollback = subprocess.run([sys.executable, "-B", str(signer), "verify", "--tag", "v0.1.0", "--manifest", str(manifest), "--sig", str(sig), "--pubkey", pub], capture_output=True, text=True)
            self.assertNotEqual(rollback.returncode, 0)

            # Duplicate JSON key in signature envelope must fail.
            dup_sig = rel / "dup_sig.json"
            raw_sig = sig.read_text(encoding="utf-8")
            dup_sig.write_text(raw_sig[:-2] + ',\n  "seq": 1,\n  "seq": 2\n}\n', encoding="utf-8")
            bad_dup = subprocess.run([sys.executable, "-B", str(signer), "verify", "--tag", "v0.0.9", "--manifest", str(manifest), "--sig", str(dup_sig), "--pubkey", pub], capture_output=True, text=True)
            self.assertNotEqual(bad_dup.returncode, 0)

            # Symlink asset escaping release dir must fail.
            outside = d / "outside.bin"
            outside.write_bytes(b"ok")
            asset.unlink()
            asset.symlink_to(outside)
            bad_sym = subprocess.run([sys.executable, "-B", str(signer), "verify", "--tag", "v0.0.9", "--manifest", str(manifest), "--sig", str(sig), "--pubkey", pub], capture_output=True, text=True)
            self.assertNotEqual(bad_sym.returncode, 0)

            # Advisory signature must include and check `domain`.
            feed = d / "feed.json"
            feed.write_text(json.dumps({"schema_version": 1, "seq": 1, "generated_at": "2026-12-30T00:00:00Z", "advisories": []}), encoding="utf-8")
            adv_sig = d / "feed.sig.json"
            subprocess.run([sys.executable, "-B", str(signer), "sign-advisory", "--feed", str(feed), "--key", str(key), "--out", str(adv_sig)], check=True)
            adv_env = json.loads(adv_sig.read_text(encoding="utf-8"))
            self.assertEqual(adv_env["domain"], "slime-advisory-feed-v1")
            ok_adv = subprocess.run([sys.executable, "-B", str(signer), "verify-advisory", "--feed", str(feed), "--sig", str(adv_sig), "--pubkey", adv_env["ed25519_pubkey"]], capture_output=True, text=True)
            self.assertEqual(ok_adv.returncode, 0, ok_adv.stderr)

            # SBOM must include dotfiles, top-level std/_root, native/crypto_openssl, and reject symlinks.
            fake = d / "fake_repo"
            (fake / "runtime" / "r1").mkdir(parents=True)
            (fake / "runtime" / "r1" / ".dot.c").write_text("int x;", encoding="utf-8")
            (fake / "std").mkdir(parents=True)
            (fake / "std" / "slime.toml").write_text("[package]\nname='std'\n", encoding="utf-8")
            (fake / "native" / "crypto_openssl").mkdir(parents=True)
            (fake / "native" / "crypto_openssl" / "a.c").write_text("int y;", encoding="utf-8")
            (fake / "Cargo.toml").write_text('[workspace.package]\nversion = "0.1.0"\n', encoding="utf-8")
            s1 = sbom.build_sbom(fake, [])
            names = {c["name"] for c in s1["components"]}
            self.assertIn("slime-runtime/r1", names)
            self.assertIn("slime-std/_root", names)
            self.assertIn("slime-native/crypto_openssl", names)
            r1_before = next(c for c in s1["components"] if c["name"] == "slime-runtime/r1")
            (fake / "runtime" / "r1" / ".dot.c").write_text("int x = 1;", encoding="utf-8")
            s2 = sbom.build_sbom(fake, [])
            r1_after = next(c for c in s2["components"] if c["name"] == "slime-runtime/r1")
            self.assertNotEqual(r1_before["hashes"], r1_after["hashes"])
            (fake / "runtime" / "r1" / "link.c").symlink_to(outside)
            with self.assertRaises(ValueError):
                sbom.build_sbom(fake, [])


if __name__ == "__main__":
    unittest.main()
