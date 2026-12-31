#!/usr/bin/env python3
"""Static store-readiness checker for iOS and Android Slime mobile hosts."""

from __future__ import annotations

import argparse
import json
import plistlib
import re
import sys
import xml.etree.ElementTree as ET
from pathlib import Path

ANDROID_NS = "{http://schemas.android.com/apk/res/android}"
HOST_PATH_PATTERNS = ("/Users/", "/home/")


def _scan_host_paths(root: Path, platform: str, globs: tuple[str, ...]) -> list[dict]:
    findings: list[dict] = []
    seen: set[Path] = set()
    for pat in globs:
        for path in root.rglob(pat):
            if not path.is_file() or path in seen or ".build" in path.parts or "build" in path.parts:
                continue
            seen.add(path)
            text = path.read_text(encoding="utf-8", errors="replace")
            if any(p in text for p in HOST_PATH_PATTERNS):
                findings.append(
                    {
                        "platform": platform,
                        "severity": "error",
                        "rule": "host_path_leak",
                        "msg": f"Host path leaked in {path.relative_to(root)}",
                    }
                )
    return findings


def check_ios(app_root: Path) -> list[dict]:
    findings: list[dict] = []
    ios_dir = app_root / "ios"
    plist_path = ios_dir / "Info.plist"
    privacy_path = ios_dir / "PrivacyInfo.xcprivacy"
    if not plist_path.is_file():
        return [{"platform": "ios", "severity": "error", "rule": "missing_info_plist", "msg": str(plist_path)}]
    with plist_path.open("rb") as f:
        info = plistlib.load(f)

    for key in [
        "CFBundleIdentifier",
        "CFBundleShortVersionString",
        "CFBundleVersion",
        "UILaunchScreen",
        "NSCameraUsageDescription",
        "NSLocationWhenInUseUsageDescription",
        "BGTaskSchedulerPermittedIdentifiers",
        "UISupportedInterfaceOrientations",
    ]:
        if key not in info or (not info[key] and key != "UILaunchScreen"):
            findings.append({"platform": "ios", "severity": "error", "rule": f"missing_{key}", "msg": f"Info.plist missing {key}"})

    orientations = info.get("UISupportedInterfaceOrientations", [])
    if "UIInterfaceOrientationPortrait" not in orientations or not any("Landscape" in o for o in orientations):
        findings.append({"platform": "ios", "severity": "error", "rule": "missing_orientations", "msg": "Must declare portrait and landscape orientations"})

    ats = info.get("NSAppTransportSecurity", {})
    if ats.get("NSAllowsArbitraryLoads") is True:
        findings.append({"platform": "ios", "severity": "error", "rule": "insecure_ats", "msg": "NSAllowsArbitraryLoads must be false"})

    if not privacy_path.is_file():
        findings.append({"platform": "ios", "severity": "error", "rule": "missing_privacy_manifest", "msg": "Missing PrivacyInfo.xcprivacy"})
    else:
        with privacy_path.open("rb") as f:
            priv = plistlib.load(f)
        if priv.get("NSPrivacyTracking") is not False:
            findings.append({"platform": "ios", "severity": "error", "rule": "tracking_enabled", "msg": "NSPrivacyTracking must be false"})
        if not priv.get("NSPrivacyAccessedAPITypes"):
            findings.append({"platform": "ios", "severity": "error", "rule": "missing_required_reason_api", "msg": "PrivacyInfo.xcprivacy missing NSPrivacyAccessedAPITypes"})

    findings.extend(
        _scan_host_paths(
            ios_dir,
            "ios",
            ("*.swift", "*.c", "*.h", "*.yml", "*.sh", "*.plist", "*.xcprivacy"),
        )
    )
    shared_dir = app_root / "shared"
    if shared_dir.is_dir():
        findings.extend(_scan_host_paths(shared_dir, "ios", ("*.c", "*.h")))
    return findings


def check_android(app_root: Path) -> list[dict]:
    findings: list[dict] = []
    android_dir = app_root / "android"
    manifest = android_dir / "app" / "src" / "main" / "AndroidManifest.xml"
    gradle = android_dir / "app" / "build.gradle.kts"
    if not manifest.is_file():
        return [{"platform": "android", "severity": "error", "rule": "missing_manifest", "msg": str(manifest)}]
    root = ET.parse(manifest).getroot()

    perm_tags = root.findall("uses-permission") + root.findall("uses-permission-sdk-23")
    perms = [el.attrib.get(f"{ANDROID_NS}name", "") for el in perm_tags]
    if "android.permission.INTERNET" in perms:
        findings.append({"platform": "android", "severity": "error", "rule": "unexpected_internet", "msg": "Offline-first core must not declare android.permission.INTERNET"})

    app_el = root.find("application")
    if app_el is None:
        return [{"platform": "android", "severity": "error", "rule": "missing_application", "msg": "Manifest missing <application>"}]

    if app_el.attrib.get(f"{ANDROID_NS}usesCleartextTraffic") == "true":
        findings.append({"platform": "android", "severity": "error", "rule": "insecure_cleartext", "msg": "android:usesCleartextTraffic must not be true"})

    for tag in ("activity", "service", "receiver", "provider"):
        for el in app_el.findall(tag):
            if f"{ANDROID_NS}exported" not in el.attrib:
                findings.append({"platform": "android", "severity": "error", "rule": "missing_exported", "msg": f"<{tag}> missing explicit android:exported"})

    if app_el.attrib.get(f"{ANDROID_NS}allowBackup") == "true":
        if not app_el.attrib.get(f"{ANDROID_NS}fullBackupContent") or not app_el.attrib.get(f"{ANDROID_NS}dataExtractionRules"):
            findings.append({"platform": "android", "severity": "error", "rule": "unrestricted_backup", "msg": "allowBackup=true requires backup_rules and data_extraction_rules"})

    if not gradle.is_file():
        findings.append({"platform": "android", "severity": "error", "rule": "missing_gradle", "msg": str(gradle)})
    else:
        gtext = gradle.read_text(encoding="utf-8")
        m_min = re.search(r"minSdk\s*=\s*(\d+)", gtext)
        m_tgt = re.search(r"targetSdk\s*=\s*(\d+)", gtext)
        if not m_min or int(m_min.group(1)) < 26:
            findings.append({"platform": "android", "severity": "error", "rule": "min_sdk_too_low", "msg": "minSdk must be >= 26"})
        if not m_tgt or int(m_tgt.group(1)) < 35:
            findings.append({"platform": "android", "severity": "error", "rule": "target_sdk_outdated", "msg": "targetSdk must be >= 35 for Play Store readiness"})

    findings.extend(
        _scan_host_paths(
            android_dir,
            "android",
            ("*.kt", "*.kts", "*.java", "*.c", "*.h", "*.xml", "*.sh", "CMakeLists.txt"),
        )
    )
    shared_dir = app_root / "shared"
    if shared_dir.is_dir():
        findings.extend(_scan_host_paths(shared_dir, "android", ("*.c", "*.h")))
    return findings


def run_checks(app_root: Path, platform: str = "all") -> list[dict]:
    out: list[dict] = []
    if platform in ("all", "ios"):
        out.extend(check_ios(app_root))
    if platform in ("all", "android"):
        out.extend(check_android(app_root))
    return out


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Validate iOS and Android store-readiness rules")
    parser.add_argument("--app", default=str(Path(__file__).resolve().parent.parent))
    parser.add_argument("--platform", choices=["all", "ios", "android"], default="all")
    parser.add_argument("--json", action="store_true")
    args = parser.parse_args(argv)

    findings = run_checks(Path(args.app).resolve(), platform=args.platform)
    errors = [f for f in findings if f["severity"] == "error"]
    if args.json:
        print(json.dumps({"ok": not errors, "findings": findings}, indent=2))
    else:
        if not errors:
            print(f"PASS store_check ({args.platform}): 0 errors")
        for f in findings:
            print(f"{f['severity'].upper()} [{f['platform']}:{f['rule']}] {f['msg']}")
    return 0 if not errors else 1


if __name__ == "__main__":
    raise SystemExit(main())
