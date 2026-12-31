#!/usr/bin/env python3
"""Blind adversarial review tests for X04 mobile tooling & store checks."""

from __future__ import annotations

import json
import os
import plistlib
import shutil
import struct
import sys
import tempfile
import unittest
from pathlib import Path

TOOLS_DIR = Path(__file__).resolve().parent.parent
APP_ROOT = TOOLS_DIR.parent
sys.path.insert(0, str(TOOLS_DIR))
import slime_run_device  # noqa: E402
import store_check  # noqa: E402


class X04ReviewToolsAdversarial(unittest.TestCase):
    def test_store_check_detects_host_path_in_c_header_and_cmake_and_scripts(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            copy = Path(td) / "mobile_host"
            shutil.copytree(APP_ROOT / "ios", copy / "ios")
            shutil.copytree(APP_ROOT / "android", copy / "android")
            # Inject host path leaks into files store_check must inspect.
            (copy / "ios" / "Bridge.h").write_text(
                '// leaked /Users/alice/secret\n#include "mobile_bridge.h"\n',
                encoding="utf-8",
            )
            (copy / "android" / "app" / "src" / "main" / "cpp" / "mobile_jni.c").write_text(
                '// leaked /home/bob/secret\n',
                encoding="utf-8",
            )
            rules = {(f["platform"], f["rule"], f["msg"]) for f in store_check.run_checks(copy, "all")}
            ios_leaks = [r for r in rules if r[0] == "ios" and r[1] == "host_path_leak"]
            and_leaks = [r for r in rules if r[0] == "android" and r[1] == "host_path_leak"]
            self.assertTrue(ios_leaks, f"store_check missed /Users/ leak in ios/Bridge.h: {rules}")
            self.assertTrue(and_leaks, f"store_check missed /home/ leak in android mobile_jni.c: {rules}")

    def test_store_check_detects_android_cleartext_and_sdk23_internet(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            copy = Path(td) / "mobile_host"
            shutil.copytree(APP_ROOT / "android", copy / "android")
            manifest = copy / "android" / "app" / "src" / "main" / "AndroidManifest.xml"
            text = manifest.read_text(encoding="utf-8")
            text = text.replace(
                '<uses-permission android:name="android.permission.CAMERA" />',
                '<uses-permission-sdk-23 android:name="android.permission.INTERNET" />\n'
                '    <uses-permission android:name="android.permission.CAMERA" />',
            )
            text = text.replace(
                'android:allowBackup="true"',
                'android:allowBackup="true"\n        android:usesCleartextTraffic="true"',
            )
            manifest.write_text(text, encoding="utf-8")
            rules = {f["rule"] for f in store_check.check_android(copy)}
            self.assertIn("unexpected_internet", rules, f"missed uses-permission-sdk-23 INTERNET: {rules}")
            self.assertIn("insecure_cleartext", rules, f"missed usesCleartextTraffic=true: {rules}")

    def test_store_check_detects_empty_ios_privacy_reason_or_tracking_true(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            copy = Path(td) / "mobile_host"
            shutil.copytree(APP_ROOT / "ios", copy / "ios")
            priv = copy / "ios" / "PrivacyInfo.xcprivacy"
            with priv.open("rb") as f:
                data = plistlib.load(f)
            data["NSPrivacyTracking"] = True
            with priv.open("wb") as f:
                plistlib.dump(data, f)
            rules = {f["rule"] for f in store_check.check_ios(copy)}
            self.assertIn("tracking_enabled", rules)

    def test_android_replay_pull_command_actually_writes_destination_file(self) -> None:
        dest = "out/crash_latest.slimerun"
        plan = slime_run_device.build_plan("android", APP_ROOT, "emulator-5554", dest)
        cmds = plan["commands"]
        pull_idx = next(i for i, c in enumerate(cmds) if "exec-out" in c or "pull" in c)
        pull_cmd = cmds[pull_idx]
        redirects = plan.get("stdout_redirects", {})
        self.assertTrue(
            any(dest in tok for tok in pull_cmd) or redirects.get(str(pull_idx)) == dest,
            f"android replay-pull command never writes to `{dest}` before `slime open`: {pull_cmd} redirects={redirects}",
        )

    def test_ios_compute_canvas_does_not_hardcode_320pt_width(self) -> None:
        src = (APP_ROOT / "ios" / "SlimeMobileHost" / "ComputeCanvasView.swift").read_text(encoding="utf-8")
        self.assertNotIn(
            "/ 320.0",
            src,
            "ComputeCanvasView.swift hardcodes 320.0pt width for touch normalization",
        )

    def test_ios_content_view_wires_keyboard_inset_and_wraps_action_bar(self) -> None:
        src = (APP_ROOT / "ios" / "SlimeMobileHost" / "ContentView.swift").read_text(encoding="utf-8")
        self.assertNotIn(
            "keyboardInset: 0",
            src,
            "ContentView.swift hardcodes keyboardInset: 0 instead of reading keyboard height",
        )
        # Must wrap the 6 buttons onto 2 rows (either LazyVGrid or explicit VStack of two HStacks).
        self.assertTrue(
            "LazyVGrid" in src or ("VStack(spacing: 6)" in src and "runButton" in src),
            "ContentView.swift actionBar does not wrap into a 2x3 grid on narrow/Dynamic Type widths",
        )

    def test_android_battery_saver_is_dynamic_and_not_stale_readme_claim(self) -> None:
        kt = (
            APP_ROOT
            / "android"
            / "app"
            / "src"
            / "main"
            / "java"
            / "com"
            / "slime"
            / "mobilehost"
            / "MainActivity.kt"
        ).read_text(encoding="utf-8")
        self.assertIn(
            "ACTION_POWER_SAVE_MODE_CHANGED",
            kt,
            "MainActivity.kt claims a battery-saver listener in README but never registers ACTION_POWER_SAVE_MODE_CHANGED",
        )


if __name__ == "__main__":
    unittest.main()
