#!/usr/bin/env python3
"""Unit and fail-closed negative-control tests for apps/slime_asteroids first-run manifest."""

from __future__ import annotations

import json
from pathlib import Path
import shutil
import sys
import tempfile
import unittest

APP_DIR = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(APP_DIR))

import verify_manifest as vm  # noqa: E402


class AsteroidsManifestTests(unittest.TestCase):
    def test_shipped_manifest_verifies_cleanly(self) -> None:
        res = vm.verify_manifest(APP_DIR, APP_DIR / "manifest.download.json")
        self.assertTrue(res["ok"])
        self.assertGreaterEqual(res["asset_count"], 2)
        self.assertGreater(res["total_download_bytes"], 0)

    def _copy_app(self, tmp: str) -> Path:
        dst = Path(tmp) / "slime_asteroids"
        shutil.copytree(APP_DIR / "assets", dst / "assets")
        shutil.copy2(APP_DIR / "manifest.download.json", dst / "manifest.download.json")
        return dst

    def test_rejects_tampered_missing_wrong_size_negative_traversal_symlink_dup_and_stray(self) -> None:
        # 1. 1-byte tamper in asset.
        with tempfile.TemporaryDirectory() as tmp:
            dst = self._copy_app(tmp)
            p = dst / "assets/neon_theme.json"
            data = bytearray(p.read_bytes())
            data[0] ^= 0x01
            p.write_bytes(bytes(data))
            with self.assertRaisesRegex(ValueError, "SHA-256 mismatch"):
                vm.verify_manifest(dst, dst / "manifest.download.json")

        # 2. Missing asset file.
        with tempfile.TemporaryDirectory() as tmp:
            dst = self._copy_app(tmp)
            (dst / "assets/audio_banks.json").unlink()
            with self.assertRaisesRegex(ValueError, "missing asset file"):
                vm.verify_manifest(dst, dst / "manifest.download.json")

        # 3. Wrong byte size.
        with tempfile.TemporaryDirectory() as tmp:
            dst = self._copy_app(tmp)
            mpath = dst / "manifest.download.json"
            m = json.loads(mpath.read_text(encoding="utf-8"))
            m["first_run_downloads"][0]["bytes"] += 1
            m["total_download_bytes"] += 1
            mpath.write_text(json.dumps(m), encoding="utf-8")
            with self.assertRaisesRegex(ValueError, "byte size mismatch"):
                vm.verify_manifest(dst, mpath)

        # 4. Negative byte count.
        with tempfile.TemporaryDirectory() as tmp:
            dst = self._copy_app(tmp)
            mpath = dst / "manifest.download.json"
            m = json.loads(mpath.read_text(encoding="utf-8"))
            m["first_run_downloads"][0]["bytes"] = -1
            mpath.write_text(json.dumps(m), encoding="utf-8")
            with self.assertRaisesRegex(ValueError, "invalid bytes"):
                vm.verify_manifest(dst, mpath)

        # 5. Path traversal `../`.
        with tempfile.TemporaryDirectory() as tmp:
            dst = self._copy_app(tmp)
            mpath = dst / "manifest.download.json"
            m = json.loads(mpath.read_text(encoding="utf-8"))
            m["first_run_downloads"][0]["path"] = "assets/../secret.json"
            mpath.write_text(json.dumps(m), encoding="utf-8")
            with self.assertRaisesRegex(ValueError, "unsafe relative asset path"):
                vm.verify_manifest(dst, mpath)

        # 6. Symlinked asset file.
        with tempfile.TemporaryDirectory() as tmp:
            dst = self._copy_app(tmp)
            outside = Path(tmp) / "outside.json"
            target = dst / "assets/neon_theme.json"
            outside.write_bytes(target.read_bytes())
            target.unlink()
            target.symlink_to(outside)
            with self.assertRaisesRegex(ValueError, "non-symlink"):
                vm.verify_manifest(dst, dst / "manifest.download.json")

        # 7. Duplicate JSON key.
        with tempfile.TemporaryDirectory() as tmp:
            dst = self._copy_app(tmp)
            mpath = dst / "manifest.download.json"
            raw = mpath.read_text(encoding="utf-8").rstrip()
            mpath.write_text(raw[:-1] + ', "app": "slime_asteroids"}', encoding="utf-8")
            with self.assertRaisesRegex(ValueError, "duplicate JSON key"):
                vm.verify_manifest(dst, mpath)

        # 8. Unmanifested stray file under assets/.
        with tempfile.TemporaryDirectory() as tmp:
            dst = self._copy_app(tmp)
            (dst / "assets/stray.bin").write_bytes(b"oops")
            with self.assertRaisesRegex(ValueError, "unmanifested"):
                vm.verify_manifest(dst, dst / "manifest.download.json")

        # 9. Non-standard JSON constants (NaN / Infinity / -Infinity).
        for bad_const in ("NaN", "Infinity", "-Infinity"):
            with tempfile.TemporaryDirectory() as tmp:
                dst = self._copy_app(tmp)
                mpath = dst / "manifest.download.json"
                raw = mpath.read_text(encoding="utf-8").rstrip()
                mpath.write_text(raw[:-1] + f', "extra": {bad_const}}}', encoding="utf-8")
                with self.assertRaisesRegex(ValueError, "non-standard JSON constant"):
                    vm.verify_manifest(dst, mpath)


if __name__ == "__main__":
    unittest.main()
