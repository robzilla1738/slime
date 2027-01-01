#!/usr/bin/env python3
"""Blind adversarial review tests for Wave 4F PR #591 (X04 mobile, helium-maple)."""

from __future__ import annotations

import os
import subprocess
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[4]
ANDROID_SCRIPT = ROOT / "apps/mobile_host/android/build_android.sh"
IOS_SCRIPT = ROOT / "apps/mobile_host/ios/build_ios.sh"
IOS_PLIST = ROOT / "apps/mobile_host/ios/Info.plist"
IOS_APP_SWIFT = ROOT / "apps/mobile_host/ios/SlimeMobileHost/SlimeMobileApp.swift"
STORE_CHECK = ROOT / "apps/mobile_host/tools/store_check.py"


class TestReviewMapleW4FAdversarial(unittest.TestCase):
    def test_android_default_mode_fails_closed_without_sdk(self) -> None:
        env = dict(os.environ)
        env.pop("ANDROID_SDK_ROOT", None)
        env.pop("ANDROID_HOME", None)
        res = subprocess.run(["bash", str(ANDROID_SCRIPT)], env=env, text=True, capture_output=True)
        self.assertNotEqual(res.returncode, 0)
        self.assertIn("BLOCKED", res.stdout + res.stderr)

    def test_android_unknown_flag_and_missing_slime_fail_closed(self) -> None:
        res_bad = subprocess.run(["bash", str(ANDROID_SCRIPT), "--bogus-flag"], text=True, capture_output=True)
        self.assertEqual(res_bad.returncode, 2)
        self.assertIn("usage:", res_bad.stderr)

        env = dict(os.environ)
        env["SLIME_BIN"] = "/nonexistent/slime-missing"
        res_slime = subprocess.run(["bash", str(ANDROID_SCRIPT), "--host-jni"], env=env, text=True, capture_output=True)
        self.assertNotEqual(res_slime.returncode, 0)
        self.assertIn("not found", res_slime.stderr)

    def test_ios_plist_unexpanded_and_self_check_gated(self) -> None:
        plist_text = IOS_PLIST.read_text(encoding="utf-8")
        self.assertIn("$(EXECUTABLE_NAME)", plist_text)
        script_text = IOS_SCRIPT.read_text(encoding="utf-8")
        self.assertIn('"$here/Info.plist" > "$app/Info.plist"', script_text)

        swift_text = IOS_APP_SWIFT.read_text(encoding="utf-8")
        self.assertIn('environment["SLIME_MOBILE_SELF_CHECK"] == "1"', swift_text)
        self.assertIn("else { return }", swift_text)

        res_bad = subprocess.run(["bash", str(IOS_SCRIPT), "--bogus-flag"], text=True, capture_output=True)
        self.assertNotEqual(res_bad.returncode, 0)

    def test_store_check_both_platforms_clean(self) -> None:
        for plat in ("ios", "android"):
            res = subprocess.run(
                ["python3", "-B", str(STORE_CHECK), "--platform", plat],
                text=True,
                capture_output=True,
            )
            self.assertEqual(res.returncode, 0, f"{plat}: {res.stdout}\n{res.stderr}")


    def test_android_bad_java_home_and_extra_args_fail_closed(self) -> None:
        res_extra = subprocess.run(["bash", str(ANDROID_SCRIPT), "--host-jni", "--bogus"], text=True, capture_output=True)
        self.assertEqual(res_extra.returncode, 2)
        env = dict(os.environ)
        env["SLIME_BIN"] = os.environ.get("SLIME_BIN", "/bin/sh")
        env["JAVA_HOME"] = "/nonexistent/jdk"
        res_jh = subprocess.run(["bash", str(ANDROID_SCRIPT), "--host-jni"], env=env, text=True, capture_output=True)
        self.assertEqual(res_jh.returncode, 1)
        self.assertIn("BLOCKED", res_jh.stderr)


if __name__ == "__main__":
    unittest.main()
