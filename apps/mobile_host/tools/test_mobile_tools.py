#!/usr/bin/env python3
"""Unit tests & failing controls for X04 mobile tools and SLMRUN02 framing."""

from __future__ import annotations

import json
import plistlib
import shutil
import struct
import sys
import tempfile
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
APP_ROOT = HERE.parent
sys.path.insert(0, str(HERE))
import slime_run_device  # noqa: E402
import store_check  # noqa: E402


def fnv1a64(data: bytes) -> int:
    h = 0xCBF29CE484222325
    for b in data:
        h ^= b
        h = (h * 0x00000100000001B3) & 0xFFFFFFFFFFFFFFFF
    return h


class MobileToolsTests(unittest.TestCase):
    def test_store_check_passes_real_hosts(self) -> None:
        findings = store_check.run_checks(APP_ROOT, "all")
        self.assertEqual(findings, [])

    def test_store_check_rejects_missing_camera_description(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            copy = Path(td) / "mobile_host"
            shutil.copytree(APP_ROOT / "ios", copy / "ios")
            plist = copy / "ios" / "Info.plist"
            with plist.open("rb") as f:
                data = plistlib.load(f)
            del data["NSCameraUsageDescription"]
            with plist.open("wb") as f:
                plistlib.dump(data, f)
            rules = {f["rule"] for f in store_check.check_ios(copy)}
            self.assertIn("missing_NSCameraUsageDescription", rules)

    def test_store_check_rejects_internet_and_missing_exported(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            copy = Path(td) / "mobile_host"
            shutil.copytree(APP_ROOT / "android", copy / "android")
            manifest = copy / "android" / "app" / "src" / "main" / "AndroidManifest.xml"
            text = manifest.read_text(encoding="utf-8")
            text = text.replace(
                "<uses-permission android:name=\"android.permission.CAMERA\" />",
                "<uses-permission android:name=\"android.permission.INTERNET\" />\n    <uses-permission android:name=\"android.permission.CAMERA\" />",
            )
            text = text.replace('android:exported="true"', "")
            manifest.write_text(text, encoding="utf-8")
            rules = {f["rule"] for f in store_check.check_android(copy)}
            self.assertIn("unexpected_internet", rules)
            self.assertIn("missing_exported", rules)

    def test_slime_run_device_dry_run_plans(self) -> None:
        for target in ("ios-sim", "ios", "android"):
            plan = slime_run_device.build_plan(target, APP_ROOT, None, "crash.slimerun")
            self.assertTrue(plan["store_check_ok"])
            self.assertTrue(any("slime" in c for c in plan["commands"]))
            if target == "android":
                self.assertEqual(plan.get("stdout_redirects"), {"3": "crash.slimerun"})
        with self.assertRaises(ValueError):
            slime_run_device.build_plan("blackberry", APP_ROOT, None, None)

    def test_store_check_rejects_sdk23_internet_cleartext_and_non_swift_host_path(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            copy = Path(td) / "mobile_host"
            shutil.copytree(APP_ROOT / "android", copy / "android")
            shutil.copytree(APP_ROOT / "ios", copy / "ios")
            manifest = copy / "android" / "app" / "src" / "main" / "AndroidManifest.xml"
            text = manifest.read_text(encoding="utf-8")
            text = text.replace(
                "<uses-permission android:name=\"android.permission.CAMERA\" />",
                "<uses-permission-sdk-23 android:name=\"android.permission.INTERNET\" />\n    <uses-permission android:name=\"android.permission.CAMERA\" />",
            )
            text = text.replace('android:allowBackup="true"', 'android:allowBackup="true"\n        android:usesCleartextTraffic="true"')
            manifest.write_text(text, encoding="utf-8")
            fake_host = "/" + "Users/leak/foo.h"
            (copy / "ios" / "Bridge.h").write_text(f'// "{fake_host}"\n', encoding="utf-8")
            arules = {f["rule"] for f in store_check.check_android(copy)}
            irules = {f["rule"] for f in store_check.check_ios(copy)}
            self.assertIn("unexpected_internet", arules)
            self.assertIn("insecure_cleartext", arules)
            self.assertIn("host_path_leak", irules)

    def test_slimerun02_codec_round_trip(self) -> None:
        hdr = json.dumps(
            {
                "format_version": 2,
                "schema_id": "mobile_host_v1",
                "schema_version": 1,
                "complete": False,
                "incomplete_reason": "test",
            },
            separators=(",", ":"),
        ).encode("utf-8")
        ev = json.dumps({"seq": 1, "kind": 4, "kind_name": "request_start"}, separators=(",", ":")).encode("utf-8")
        frame_csum = fnv1a64(struct.pack("<QH", 1, 4) + ev)
        blob = (
            b"SLMRUN02"
            + struct.pack("<IQ", len(hdr), fnv1a64(hdr))
            + hdr
            + struct.pack("<IQHQ", len(ev), 1, 4, frame_csum)
            + ev
        )
        self.assertTrue(blob.startswith(b"SLMRUN02"))
        hdr_len, hdr_csum = struct.unpack_from("<IQ", blob, 8)
        self.assertEqual(fnv1a64(blob[20 : 20 + hdr_len]), hdr_csum)


if __name__ == "__main__":
    unittest.main()
