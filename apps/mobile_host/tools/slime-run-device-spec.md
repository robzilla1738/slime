# `slime run --device` CLI Integration Spec (X04)

This document specifies how `crates/slime-cli/src/commands/run/mod.rs` wires phone deployment without altering existing CLI goldens during parallel X04 work.

## Proposed CLI Surface

```sh
slime run --device list [--json]
slime run --device ios-sim [--app apps/mobile_host] [--replay-pull crash.slimerun] [--dry-run] [--json]
slime run --device ios [--udid <UDID>] [--app apps/mobile_host] [--replay-pull crash.slimerun] [--dry-run] [--json]
slime run --device android [--serial <SERIAL>] [--app apps/mobile_host] [--replay-pull crash.slimerun] [--dry-run] [--json]
```

## Behavior & Contract

1. **Pre-flight store validation:** Always runs `store_check.py` against the target platform manifest (`Info.plist` + `PrivacyInfo.xcprivacy` for iOS; `AndroidManifest.xml` for Android) before deploying. Hard-fails on missing privacy strings, missing `android:exported`, or unexpected `INTERNET` permission.
2. **Device discovery:**
   - iOS Simulator: `xcrun simctl list devices available -j`
   - Physical iOS: `xcrun devicectl list devices` (requires Apple Developer signing identity & provisioning profile)
   - Android: `adb devices -l` (requires Android SDK / platform-tools)
3. **Deploy & launch:**
   - `ios-sim`: `xcrun simctl install booted <SlimeMobileHost.app>` -> `xcrun simctl launch --console booted com.slime.mobilehost`
   - `ios`: `xcrun devicectl device install app --device <UDID> <SlimeMobileHost.app>` -> `xcrun devicectl device process launch --device <UDID> com.slime.mobilehost`
   - `android`: `adb -s <SERIAL> install -r app-debug.apk` -> `adb -s <SERIAL> shell am start -W -n com.slime.mobilehost/.MainActivity`
4. **Crash-to-replay desk integration (`--replay-pull`):**
   - Pulls `crash_latest.slimerun` (`SLMRUN02`) from the app sandbox container (`xcrun simctl get_app_container ... data` or `adb shell run-as com.slime.mobilehost cat files/slime_mobile/crash_latest.slimerun`).
   - Validates `SLMRUN02` magic & checksums and forwards to `slime open <path> --json` on the desk.
5. **CLI Golden Impact:** When wired into `crates/slime-cli/src/commands/run/mod.rs`, regenerate `crates/slime-cli/tests/golden/commands/run/help.txt` and add `--device` tests alongside `cli_registry_contract.rs`.

The standalone executable prototype lives at `apps/mobile_host/tools/slime_run_device.py`.
