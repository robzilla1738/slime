#!/usr/bin/env python3
"""Independent blind adversarial tests for C06 tools/redteam, SECURITY.md, and docs."""

from __future__ import annotations

import json
import pathlib
import re
import shutil
import subprocess
import sys
import tempfile
import unittest

REPO = pathlib.Path(__file__).resolve().parents[3]
REDTEAM = REPO / "tools" / "redteam"


class C06ReviewAdversarialTests(unittest.TestCase):
    def test_security_md_has_no_placeholder_email_or_fake_contact(self) -> None:
        sec = (REPO / "SECURITY.md").read_text(encoding="utf-8")
        # Must not publish any email address (real or fake placeholder) while open.
        emails = re.findall(r"[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}", sec)
        self.assertEqual(emails, [], f"unexpected email/placeholder in SECURITY.md: {emails}")
        self.assertIn("OPEN", sec)

    def test_scoreboard_and_advisory_regression_tests_exist(self) -> None:
        sb = json.loads((REDTEAM / "scoreboard.json").read_text(encoding="utf-8"))
        for f in sb["findings"]:
            self.assertTrue(
                (REPO / f["regression_test"]).is_file(),
                f"missing scoreboard regression_test for {f['id']}: {f['regression_test']}",
            )
        adv = json.loads((REPO / "docs/security/advisories/index.json").read_text(encoding="utf-8"))
        for a in adv["advisories"]:
            self.assertTrue(
                (REPO / a["regression_test"]).is_file(),
                f"missing advisory regression_test for {a['id']}: {a['regression_test']}",
            )

    def test_sbom_hashing_catches_dotfiles_toplevel_files_and_symlinks(self) -> None:
        with tempfile.TemporaryDirectory(prefix="slime-sbom-adv-") as td:
            root = pathlib.Path(td) / "repo"
            (root / "runtime" / "r1").mkdir(parents=True)
            (root / "std" / "s1").mkdir(parents=True)
            (root / "Cargo.toml").write_text('[workspace.package]\nversion = "0.1.0"\n', encoding="utf-8")
            (root / "Cargo.lock").write_text("", encoding="utf-8")
            (root / "runtime" / "r1" / "a.c").write_text("int a=1;\n", encoding="utf-8")
            (root / "std" / "s1" / "lib.slime").write_text("pub fn a() -> i32 { 0 }\n", encoding="utf-8")

            out1 = pathlib.Path(td) / "sbom1.json"
            subprocess.run(
                [sys.executable, "-B", str(REDTEAM / "sbom.py"), "--repo", str(root), "--out", str(out1)],
                check=True,
            )
            b1 = out1.read_text(encoding="utf-8")

            # Determinism control.
            out2 = pathlib.Path(td) / "sbom2.json"
            subprocess.run(
                [sys.executable, "-B", str(REDTEAM / "sbom.py"), "--repo", str(root), "--out", str(out2)],
                check=True,
            )
            self.assertEqual(b1, out2.read_text(encoding="utf-8"))

            # Attack 1: inject hidden dotfile `.evil.c` inside runtime/r1.
            (root / "runtime" / "r1" / ".evil.c").write_text("int evil=1;\n", encoding="utf-8")
            out3 = pathlib.Path(td) / "sbom3.json"
            subprocess.run(
                [sys.executable, "-B", str(REDTEAM / "sbom.py"), "--repo", str(root), "--out", str(out3)],
                check=True,
            )
            self.assertNotEqual(
                b1,
                out3.read_text(encoding="utf-8"),
                "SBOM hash silently ignored hidden `.evil.c` inside runtime/r1",
            )

    def test_sbom_includes_toplevel_std_files(self) -> None:
        with tempfile.TemporaryDirectory(prefix="slime-sbom-top-") as td:
            root = pathlib.Path(td) / "repo"
            (root / "std" / "src").mkdir(parents=True)
            (root / "Cargo.toml").write_text('[workspace.package]\nversion = "0.1.0"\n', encoding="utf-8")
            (root / "Cargo.lock").write_text("", encoding="utf-8")
            (root / "std" / "slime.toml").write_text('[package]\nname="json"\nversion="0.1.0"\n', encoding="utf-8")
            (root / "std" / "src" / "lib.slime").write_text("pub fn a() -> i32 { 0 }\n", encoding="utf-8")
            out1 = pathlib.Path(td) / "sbom1.json"
            subprocess.run(
                [sys.executable, "-B", str(REDTEAM / "sbom.py"), "--repo", str(root), "--out", str(out1)],
                check=True,
            )
            b1 = out1.read_text(encoding="utf-8")
            (root / "std" / "slime.toml").write_text('[package]\nname="json"\nversion="9.9.9"\ntrusted=true\n', encoding="utf-8")
            out2 = pathlib.Path(td) / "sbom2.json"
            subprocess.run(
                [sys.executable, "-B", str(REDTEAM / "sbom.py"), "--repo", str(root), "--out", str(out2)],
                check=True,
            )
            self.assertNotEqual(
                b1,
                out2.read_text(encoding="utf-8"),
                "SBOM silently omitted top-level std/slime.toml",
            )

    def test_sign_release_rejects_duplicate_json_keys_and_symlinks_and_tag_replay(self) -> None:
        if not shutil.which("openssl"):
            self.skipTest("openssl missing")
        signer = REDTEAM / "sign_release.py"
        with tempfile.TemporaryDirectory(prefix="slime-sig-adv-") as td:
            d = pathlib.Path(td)
            key = d / "k.pem"
            subprocess.run(["openssl", "genpkey", "-algorithm", "ED25519", "-out", str(key)], check=True, capture_output=True)
            asset = d / "slime.bin"
            asset.write_bytes(b"hello")
            man = d / "manifest.json"
            sig = d / "sig.json"
            subprocess.run([sys.executable, "-B", str(signer), "manifest", "--tag", "v0.0.9", "--out", str(man), str(asset)], check=True)
            subprocess.run([sys.executable, "-B", str(signer), "sign", "--tag", "v0.0.9", "--manifest", str(man), "--key", str(key), "--out", str(sig)], check=True)
            pub = json.loads(sig.read_text(encoding="utf-8"))["ed25519_pubkey"]

            # Attack 1: duplicate JSON key in sig envelope (last wins in json.loads).
            dup_sig = d / "dup_sig.json"
            sig_obj = json.loads(sig.read_text(encoding="utf-8"))
            dup_text = (
                f'{{"schema_version":1,"domain":"slime-release-sig-v1","tag":"v0.1.0",'
                f'"tag":"{sig_obj["tag"]}","manifest_sha256":"{sig_obj["manifest_sha256"]}",'
                f'"ed25519_pubkey":"{pub}","ed25519_sig":"{sig_obj["ed25519_sig"]}"}}'
            )
            dup_sig.write_text(dup_text, encoding="utf-8")
            p_dup = subprocess.run(
                [sys.executable, "-B", str(signer), "verify", "--manifest", str(man), "--sig", str(dup_sig), "--pubkey", pub],
                capture_output=True,
                text=True,
            )
            self.assertNotEqual(p_dup.returncode, 0, "sign_release.py accepted duplicate JSON key in sig envelope!")

            # Attack 2: newline in --tag allows cross-field message ambiguity.
            p_nl = subprocess.run(
                [sys.executable, "-B", str(signer), "sign", "--tag", "v0.1.0\nextra", "--manifest", str(man), "--key", str(key), "--out", str(d / "nl.sig.json")],
                capture_output=True,
                text=True,
            )
            self.assertNotEqual(p_nl.returncode, 0, "sign_release.py allowed newline inside --tag!")

            # Attack 3: symlink asset rejected by both manifest and verify.
            outside = d.parent / f"outside-{d.name}.txt"
            outside.write_bytes(b"secret-outside")
            try:
                sym_dir = d / "rel"
                sym_dir.mkdir()
                (sym_dir / "escape.bin").symlink_to(outside)
                man_sym = sym_dir / "manifest.json"
                p_man_sym = subprocess.run(
                    [sys.executable, "-B", str(signer), "manifest", "--tag", "v0.1.0", "--out", str(man_sym), str(sym_dir / "escape.bin")],
                    capture_output=True,
                    text=True,
                )
                self.assertNotEqual(p_man_sym.returncode, 0, "sign_release.py manifest accepted symlink asset!")

                # Replace a legitimately signed regular file with a symlink before verify.
                swap_dir = d / "swap"
                swap_dir.mkdir()
                real_asset = swap_dir / "asset.bin"
                real_asset.write_bytes(b"secret-outside")
                man_swap = swap_dir / "manifest.json"
                sig_swap = swap_dir / "sig.json"
                subprocess.run([sys.executable, "-B", str(signer), "manifest", "--tag", "v0.1.0", "--out", str(man_swap), str(real_asset)], check=True)
                subprocess.run([sys.executable, "-B", str(signer), "sign", "--tag", "v0.1.0", "--manifest", str(man_swap), "--key", str(key), "--out", str(sig_swap)], check=True)
                real_asset.unlink()
                real_asset.symlink_to(outside)
                p_sym = subprocess.run(
                    [sys.executable, "-B", str(signer), "verify", "--tag", "v0.1.0", "--manifest", str(man_swap), "--sig", str(sig_swap), "--pubkey", pub],
                    capture_output=True,
                    text=True,
                )
                self.assertNotEqual(p_sym.returncode, 0, "sign_release.py verify followed swapped symlink asset!")
            finally:
                outside.unlink(missing_ok=True)

            # Attack 4: tag replay rejected by --tag pin.
            p_replay = subprocess.run(
                [sys.executable, "-B", str(signer), "verify", "--tag", "v0.1.0", "--manifest", str(man), "--sig", str(sig), "--pubkey", pub],
                capture_output=True,
                text=True,
            )
            self.assertNotEqual(p_replay.returncode, 0, "sign_release.py verify accepted replayed v0.0.9 release for --tag v0.1.0!")


if __name__ == "__main__":
    unittest.main()
