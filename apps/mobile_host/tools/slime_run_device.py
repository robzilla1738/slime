#!/usr/bin/env python3
"""Standalone prototype for `slime run --device` (X04).

Discovers iOS simulators, physical iOS devices, and Android devices, validates
store-readiness checks first, emits explicit deployment plans (`--dry-run`),
and pulls `SLMRUN02` crash replays for inspection with `slime open`.
"""

from __future__ import annotations

import argparse
import json
import shutil
import subprocess
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
APP_ROOT = HERE.parent
sys.path.insert(0, str(HERE))
import store_check  # noqa: E402


def discover_devices() -> dict:
    devices: dict[str, list[dict]] = {"ios_sim": [], "ios_device": [], "android": []}
    tools: dict[str, bool] = {
        "xcrun": shutil.which("xcrun") is not None,
        "adb": shutil.which("adb") is not None,
    }
    if tools["xcrun"]:
        proc = subprocess.run(
            ["xcrun", "simctl", "list", "devices", "available", "-j"],
            capture_output=True,
            text=True,
            check=False,
        )
        if proc.returncode == 0 and proc.stdout.strip():
            data = json.loads(proc.stdout)
            for runtime, rows in data.get("devices", {}).items():
                if "iOS" not in runtime:
                    continue
                for row in rows:
                    devices["ios_sim"].append(
                        {
                            "udid": row.get("udid"),
                            "name": row.get("name"),
                            "state": row.get("state"),
                            "runtime": runtime.rsplit(".", 1)[-1],
                        }
                    )
    if tools["adb"]:
        proc = subprocess.run(
            ["adb", "devices", "-l"],
            capture_output=True,
            text=True,
            check=False,
        )
        if proc.returncode == 0:
            for line in proc.stdout.splitlines()[1:]:
                line = line.strip()
                if not line or line.startswith("*"):
                    continue
                parts = line.split()
                if len(parts) >= 2:
                    devices["android"].append({"serial": parts[0], "state": parts[1]})
    return {"tools": tools, "devices": devices}


def build_plan(target: str, app_root: Path, udid: str | None, replay_pull: str | None) -> dict:
    if target not in {"ios-sim", "ios", "android"}:
        raise ValueError(f"unsupported device target `{target}` (expected list, ios-sim, ios, android)")
    platform = "android" if target == "android" else "ios"
    checks = store_check.run_checks(app_root, platform=platform)
    errors = [f for f in checks if f["severity"] == "error"]
    if errors:
        raise RuntimeError(f"store_check failed for {platform}: {errors}")

    bundle_id = "com.slime.mobilehost"
    if target == "ios-sim":
        dev = udid or "booted"
        commands = [
            ["sh", str(app_root / "ios" / "build_ios.sh"), "--ios-sim"],
            ["xcrun", "simctl", "install", dev, str(app_root / "ios" / ".build" / "SlimeMobileHost.app")],
            ["xcrun", "simctl", "launch", "--console", dev, bundle_id],
        ]
        if replay_pull:
            commands.append(["xcrun", "simctl", "get_app_container", dev, bundle_id, "data"])
            commands.append(["slime", "open", replay_pull, "--json"])
    elif target == "ios":
        dev = udid or "<PHYSICAL_IOS_UDID>"
        commands = [
            ["xcodebuild", "-project", str(app_root / "ios" / "SlimeMobileHost.xcodeproj"), "-scheme", "SlimeMobileHost", "-destination", f"id={dev}", "build"],
            ["xcrun", "devicectl", "device", "install", "app", "--device", dev, "<SlimeMobileHost.app>"],
            ["xcrun", "devicectl", "device", "process", "launch", "--device", dev, bundle_id],
        ]
        if replay_pull:
            commands.append(["xcrun", "devicectl", "device", "copy", "from", "--device", dev, "--domain-type", "appDataContainer", "--domain-identifier", bundle_id, "--source", "Library/Application Support/SlimeMobileHost/crash_latest.slimerun", "--destination", replay_pull])
            commands.append(["slime", "open", replay_pull, "--json"])
    else:
        dev = udid or "<ANDROID_SERIAL>"
        commands = [
            ["sh", str(app_root / "android" / "build_android.sh")],
            ["adb", "-s", dev, "install", "-r", str(app_root / "android" / "app" / "build" / "outputs" / "apk" / "debug" / "app-debug.apk")],
            ["adb", "-s", dev, "shell", "am", "start", "-W", "-n", f"{bundle_id}/.MainActivity"],
        ]
        if replay_pull:
            commands.append(["adb", "-s", dev, "exec-out", "run-as", bundle_id, "cat", "files/slime_mobile/crash_latest.slimerun"])
            commands.append(["slime", "open", replay_pull, "--json"])

    plan: dict = {
        "target": target,
        "platform": platform,
        "bundle_id": bundle_id,
        "store_check_ok": True,
        "commands": commands,
    }
    if replay_pull and target == "android":
        plan["stdout_redirects"] = {"3": replay_pull}
    return plan


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Slime mobile device runner prototype")
    parser.add_argument("--device", required=True, help="list | ios-sim | ios | android")
    parser.add_argument("--app", default=str(APP_ROOT), help="Path to apps/mobile_host")
    parser.add_argument("--udid", help="Specific device UDID or adb serial")
    parser.add_argument("--replay-pull", help="Pull crash_latest.slimerun to this path and open via `slime open`")
    parser.add_argument("--dry-run", action="store_true", help="Print plan without executing")
    parser.add_argument("--json", action="store_true", help="Emit JSON output")
    args = parser.parse_args(argv)

    if args.device == "list":
        info = discover_devices()
        if args.json:
            print(json.dumps(info, indent=2))
        else:
            print(f"Tools: xcrun={info['tools']['xcrun']} adb={info['tools']['adb']}")
            print(f"iOS Simulators: {len(info['devices']['ios_sim'])}")
            print(f"Android Devices: {len(info['devices']['android'])}")
        return 0

    try:
        plan = build_plan(args.device, Path(args.app).resolve(), args.udid, args.replay_pull)
    except (ValueError, RuntimeError) as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 2

    if args.dry_run:
        if args.json:
            print(json.dumps(plan, indent=2))
        else:
            for cmd in plan["commands"]:
                print(" ".join(cmd))
        return 0

    if args.device == "android" and shutil.which("adb") is None:
        print("BLOCKED: Android SDK / adb not installed on this host.", file=sys.stderr)
        return 1
    if args.device == "ios":
        print("BLOCKED: physical iOS deploy requires an iPhone and Apple Developer signing identity.", file=sys.stderr)
        return 1
    print("Use --dry-run to inspect plan, or pass built .app via apps/mobile_host/ios/build_ios.sh --ios-sim.", file=sys.stderr)
    return 1


if __name__ == "__main__":
    raise SystemExit(main())
