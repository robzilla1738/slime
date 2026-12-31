# Slime Mobile Host (X04)

Shared iOS (SwiftUI/UIKit) and Android (Kotlin/NDK/JNI) hosts over one pure-Slime core: [`packages/mobile_core`](../../packages/mobile_core).

## Architecture

- **`packages/mobile_core/`** — zero-capability (`capabilities = []`), `@no_alloc` Slime library re-using `packages/dispatch_score`. Implements UTF-8 editing, undo/redo, search, dirty tracking, atomic write journal recovery, chunked spatial compute jobs with GPU device-loss CPU fallback, rotation preservation, battery/thermal throttling, a deterministic 2D paddle/orb mini-game, safe-area + keyboard + Dynamic Type layout (`>= 44pt` touch targets), hit-testing, accessibility focus preservation, capability broker, and `SLMMOB01` binary snapshot framing with FNV-1a64 checksums.
- **`apps/mobile_host/shared/`** — portable C11 boundary (`mobile_bridge.h` / `mobile_bridge.c`) shared verbatim by both iOS and Android. Includes crash-safe atomic temp+`fsync`+`rename`+dir-`fsync` writes (with fault-injection stages 1/2/3), a `SLMRUN02` crash-to-replay flight recorder readable directly by `slime open <file.slimerun>` on the desk, and the C11 verification harness (`test_mobile_host.c`).
- **`apps/mobile_host/ios/`** — SwiftUI + UIKit iOS host (`SlimeMobileHost`): `UITextView` IME editor, `UIAccessibility` / `@AccessibilityFocusState`, `AVCaptureDevice`, `CLLocationManager`, `UNUserNotificationCenter`, `BGTaskScheduler`, thermal/Low Power Mode/memory warning observers, `NSSetUncaughtExceptionHandler` + signal crash-replay hook, `Info.plist`, `PrivacyInfo.xcprivacy`, `Entitlements.plist`, XcodeGen `project.yml`, `build_ios.sh`, and `IosHostChecks.swift`.
- **`apps/mobile_host/android/`** — Kotlin + NDK/JNI Android host (`com.slime.mobilehost`): Gradle/CMake project (`minSdk=26`, `targetSdk=35`, no `INTERNET` permission), checked JNI bridge (`mobile_jni.c`), `ViewModel` + `SavedStateHandle` rotation/process-death snapshot restoration, `EditText` IME, TalkBack focus restoration, `ComputeSurfaceView` EGL-loss CPU fallback, `WorkManager` `SyncWorker`, `PowerManager` battery-saver throttling, `onTrimMemory`, `UncaughtExceptionHandler` crash-replay hook, JVM contract test, and `build_android.sh`.
- **`apps/mobile_host/tools/`** — `store_check.py` (iOS + Android store-readiness validator), `slime_run_device.py` + `slime-run-device-spec.md` (`slime run --device` prototype & CLI wiring spec), and `test_mobile_tools.py`.

## Commands

```sh
# 1. Store checks & tooling tests (zero native build required)
python3 apps/mobile_host/tools/store_check.py
python3 apps/mobile_host/tools/test_mobile_tools.py
python3 apps/mobile_host/tools/slime_run_device.py --device list --json

# 2. Build & run Slime core tests + C11 + Swift host checks (macOS)
slime check packages/mobile_core --offline
slime test packages/mobile_core
sh apps/mobile_host/ios/build_ios.sh --host-checks
apps/mobile_host/ios/.build/test_mobile_host /tmp/slime_mobile_test /tmp/crash_latest.slimerun
apps/mobile_host/ios/.build/ios_host_checks
slime open /tmp/crash_latest.slimerun --json

# 3. iOS Simulator typecheck / build
sh apps/mobile_host/ios/build_ios.sh --ios-sim

# 4. Android build (requires Android SDK API 35, NDK 27.2.12479018, Gradle)
sh apps/mobile_host/android/build_android.sh
```

## Remaining Physical Hardware / External Requirements

- One physical iPhone and one physical Android phone (`--open`).
- One Apple Developer account and one Google Play Console account (`--open`).
- Physical cold-start `< 300 ms`, battery-domain energy, real calls/sleep/low-memory, VoiceOver/TalkBack traversal, and store review submissions stay open until run on hardware.
