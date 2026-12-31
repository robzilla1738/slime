# X04 Evidence · Use the same core on phones

## Status & Scope

- **Branch:** `v0.1.0/work/X04-use-the-same-core-on-phones` (base `9ca44dc88732ee92f0d00d4e6673e3b24ae87098`, frozen integration tip `aefd1c005f5229a96f7e0a4e490e9ee014c87a7c` — do not merge during freeze)
- **Claimed write scope:** `packages/mobile_core`, `apps/mobile_host`, `docs/v0.1.0/evidence/orders/X04` (zero edits to `Cargo.*`, `tools/ci_perf_baseline.json`, `runtime/contracts/check_contracts.py`, `crates/`, `runtime/`, or existing `apps/`)
- **Open external checks (`--open`):** `hardware: one iPhone and one Android phone; people: a developer account for each phone platform`
- **Additional unrun items (`--missed`):**
  - Android SDK / Gradle / NDK / emulator build and execution (not installed on this Mac host; `ANDROID_SDK_ROOT`, `gradle`, `sdkmanager`, `adb`, and `ndk-build` absent)
  - Physical iPhone and Android execution (sleep, calls, battery-domain energy, rotation, low memory, `< 300 ms` physical phone cold launch, VoiceOver/TalkBack traversal, Apple App Store / Google Play Console review submission)
  - In-tree `slime run --device` CLI wiring in `crates/slime-cli/src/commands/run/mod.rs` (kept outside X04 scope to stay disjoint from active orders & CLI goldens; shipped as spec + standalone `apps/mobile_host/tools/slime_run_device.py`)
  - iOS `.app` full simulator linking against an `arm64-apple-ios17.0-simulator` build of `libmobile_core.a` (host Swift/C checks + `iphonesimulator` SDK SwiftUI/UIKit typecheck tracked in macOS verification below)
  - Note on `mobile_host_export_crash_replay` signal handler: `open`/`write`/`close` are POSIX async-signal-safe, while `snprintf` is best-effort in this demo crash hook and should be replaced with a pre-formatted / signal-safe encoder before production store shipping.

## Deliverables

1. **Shared pure-Slime core (`packages/mobile_core/`):**
   - `capabilities = []`, `@no_alloc`, reuses `packages/dispatch_score` (reproducible `packages/mobile_core/slime.lock` checked in).
   - UTF-8-safe document processor (1 KiB buffer, 7+1 circular undo/redo ring, search, dirty tracking, FNV-1a64 checksum using `wrapping_mul`, atomic write-journal state machine).
   - Chunked spatial compute job reusing `dispatch_score` (`score`/`best`), preserving logical progress, winner, and focus across rotation, GPU device-loss CPU fallback, and battery/thermal/low-memory throttling.
   - Deterministic 2D paddle/orb mini-game tick sharing pause/resume/rotation/low-memory lifecycle.
   - Safe-area, orientation, Dynamic Type, and keyboard-aware layout (`>= 44pt` touch targets, wrapping 6-button bar into 2x3 grid on narrow/large-text screens), touch hit-testing, accessibility roles & focus persistence, 6-capability state machine (`files`, `keyboard`, `camera`, `location`, `notifications`, `background_work`), and `SLMMOB01` binary snapshot encode/decode with FNV-1a64 integrity check.
2. **Portable C11 host boundary (`apps/mobile_host/shared/`):**
   - `mobile_bridge.h` / `mobile_bridge.c` (`_POSIX_C_SOURCE 200809L`): shared verbatim by iOS and Android. Includes temp+`fsync`+`rename`+dir-`fsync` atomic persistence with fault-injection stages 1/2/3 (`MOBILE_FAULT_MID_TEMP`, `MOBILE_FAULT_PRE_RENAME`, `MOBILE_FAULT_POST_RENAME`) and a `SLMRUN02` crash-to-replay ring writer matching `crates/slime-replay/src/request_run.rs`.
   - `test_mobile_host.c`: end-to-end C11 harness exercising real compiled `libmobile_core.a` plus 100-run host-core initialization timing probe.
3. **iOS host (`apps/mobile_host/ios/`):**
   - SwiftUI + UIKit host (`SlimeMobileHost`): `project.yml`, `Info.plist`, `PrivacyInfo.xcprivacy`, `Entitlements.plist`, `Bridge.h`, `build_ios.sh`, `SlimeMobileApp.swift`, `MobileHostModel.swift` (`NSLock`-guarded job stepping), `ContentView.swift`, `EditorRepresentable.swift` (`UITextView` IME), `ComputeCanvasView.swift`, `CapabilitySheet.swift`, `IosHostChecks.swift`.
4. **Android host (`apps/mobile_host/android/`):**
   - Kotlin + NDK/JNI Gradle/CMake project (`com.slime.mobilehost`, `minSdk = 26`, `targetSdk = 35`, no `INTERNET` permission, `FileProvider`, backup/data-extraction rules): `CMakeLists.txt`, checked JNI `mobile_jni.c` (`GetDirectBufferAddress`), `SlimeNative.kt`, `MobileViewModel.kt` (`SavedStateHandle` `SLMMOB01` restoration), `MainActivity.kt` (`EditText` IME, TalkBack focus restoration, `WorkManager`, battery-saver listener, `onTrimMemory`, `UncaughtExceptionHandler`), `ComputeSurfaceView.kt` (EGL-loss CPU fallback), `SyncWorker.kt`, XML resources, JVM contract test, and honest `build_android.sh`.
5. **Tooling (`apps/mobile_host/tools/`):**
   - `store_check.py`: static validator for iOS (`Info.plist`, `PrivacyInfo.xcprivacy`, ATS, orientations, host-path leaks) and Android (`AndroidManifest.xml`, no `INTERNET`, explicit `android:exported`, backup rules, `minSdk >= 26`, `targetSdk >= 35`, host-path leaks).
   - `slime_run_device.py` + `slime-run-device-spec.md`: device discovery (`xcrun simctl` / `adb`), pre-flight store check, `--dry-run` deploy plans, and `--replay-pull` desk integration spec.
   - `test_mobile_tools.py`: 5 unit tests including failing controls (missing `NSCameraUsageDescription`, unexpected `INTERNET` + missing `android:exported`, unsupported device target, `SLMRUN02` framing round-trip).

## Verification Results — Linux x86-64 (E2B `slime-linux-x64-v2`, `E2B_EXIT=0`)

- **Environment:** `Linux e2b.local 6.1.190+ x86_64`, `rustc 1.101.0`, `cargo 1.101.0`, `Ubuntu clang 23.1.8`, `Python 3.12.3`, `slime` release binary `38,998,640 B`.

```sh
cargo build -q --release --locked -p slime-cli --bin slime
target/release/slime check packages/mobile_core --offline
target/release/slime test packages/mobile_core
target/release/slime build packages/mobile_core --lib --release --target c --locked --out /tmp/x04_build
clang -std=c11 -O2 -Wall -Wextra -Werror -I /tmp/x04_build -I apps/mobile_host/shared apps/mobile_host/shared/mobile_bridge.c apps/mobile_host/shared/test_mobile_host.c /tmp/x04_build/libmobile_core.a -lm -o /tmp/x04_build/test_mobile_host
/tmp/x04_build/test_mobile_host /tmp/x04_host_data /tmp/x04_crash.slimerun
# Same test rebuilt with -O1 -g -fsanitize=address,undefined -fno-omit-frame-pointer
ASAN_OPTIONS=detect_leaks=1:halt_on_error=1 UBSAN_OPTIONS=print_stacktrace=1:halt_on_error=1 /tmp/x04_build/test_mobile_host_asan /tmp/x04_host_data_asan /tmp/x04_crash.slimerun.asan
target/release/slime open /tmp/x04_crash.slimerun --json
target/release/slime open /tmp/x04_crash_trunc.slimerun --json
python3 -u apps/mobile_host/tools/store_check.py --json
python3 -u apps/mobile_host/tools/test_mobile_tools.py
SLIME_BIN_PREBUILT=1 SLIME_BIN="$PWD/target/release/slime" bash tools/check_docs_codeblocks.sh
```

- `slime check packages/mobile_core --offline`: **`ok: package mobile_core (2 package(s) checked, 0 errors)`**
- `slime test packages/mobile_core`: **`4 passed; 0 failed (89.17 ms)`**
- `libmobile_core.o` (ELF x86-64 release, re-verified with `--locked`): **`331,904 B`** raw (`324.12 KiB`), `.text` **`309,442 B`**, `.rodata` `2,818 B`, `.text.unlikely.` `122 B` (`Code size: 309,564 B`).
- `test_mobile_host` (`-O2 -Wall -Wextra -Werror`): **PASS** (UTF-8/undo/redo, 3-stage atomic write recovery, device-loss/rotation/battery job parity, layout/a11y/focus, 6 caps, deterministic mini-game replay, offline snapshot + tamper rejection, `SLMRUN02` export `41` events / `9,088 B`).
  - Host-core init probe (`n=100`, desktop-core-only; physical phone launch remains `--open`): `p50=0.0004 ms`, `p95=0.0004 ms`, `max=0.0111 ms`.
- `test_mobile_host` (**ASan+LSan+UBSan**, `detect_leaks=1`): **PASS** (0 leaks, 0 ASan/UBSan findings; `n=100 p50=0.0104 ms p95=0.0285 ms max=0.0641 ms`).
- **Desk replay (`slime open crash.slimerun --json`):**
  - Full (`9,088 B`): `format="SLMRUN02"`, `schema="mobile_host_v1"`, `provider="mobile_host-c11_v1"`, `recorded_abi="1.0.0"`, `dropped_events=0`, `gap_count=8`, `truncated=false`, `41/41` events (`seq 1..41`), `recording_sha256="acb08f6609cb9b271e6beb90bddc4d6459d0ee56879273edc68c09eb7324dfba"`.
  - Truncated mid-frame (`9,088 -> 9,081 B`, trailing 7 bytes removed): `truncated=true`, recovered **`40/41`** intact events (`seq 1..40`), `recording_sha256="f422a4a54d91e4c10bb43bc764513d074bc04dfd338c2a0e881a5474c8ac39bf"`.
- `store_check.py --json`: `{"ok": true, "findings": []}` (`plutil -lint` passed on all 3 Apple plists on macOS).
- `test_mobile_tools.py`: **`5/5 OK` (`0.008s`)**.
- `android/build_android.sh`: honestly exits `1` with `BLOCKED: Android SDK not installed`.
- `tools/check_docs_codeblocks.sh`: **`OK: verified 95 slime code blocks (check=11, run=47, compile_fail=37, ignore=0, legacy_spec_fragments=0)`**.

## Verification Results — macOS / iOS SDK

- **Environment:** macOS ARM64 (`rustc 1.100.1 (20ddd0171 2026-11-25)`, `Apple Swift 6.4.4 (swiftlang-6.4.4.3.6 clang-2100.5.3.3)`, `iphonesimulator27.3` SDK, `CARGO_BUILD_JOBS=2 nice -n 10`). Build outputs (`target/`, `.slime/`, `apps/mobile_host/ios/.build/`, `/tmp/x04_mac_*`) deleted immediately after verification.

```sh
cargo build -q --locked --offline -p slime-cli --bin slime
SLIME_BIN="$PWD/target/debug/slime" sh apps/mobile_host/ios/build_ios.sh --host-checks
apps/mobile_host/ios/.build/test_mobile_host /tmp/x04_mac_data /tmp/x04_mac_crash.slimerun
apps/mobile_host/ios/.build/ios_host_checks
target/debug/slime open /tmp/x04_mac_crash.slimerun --json
SLIME_BIN="$PWD/target/debug/slime" sh apps/mobile_host/ios/build_ios.sh --ios-sim
```

- `libmobile_core.o` (Mach-O ARM64 release): **`190,800 B`** raw (`186.33 KiB`), `__TEXT,__text` **`170,880 B`** (`166.88 KiB`), `__TEXT,__const` `2,844 B`.
- `test_mobile_host` (`-O2 -Wall -Wextra -Werror`, Apple clang): **PASS** (`41` events; `CORE_INIT_MS n=100 p50=0.0010 p95=0.0010 max=0.0110`).
- `ios_host_checks` (Swift 6.4.4 `-O -warnings-as-errors -parse-as-library`): **`PASS ios_host_checks: Swift<->C bridge, UTF-8, pre-rename recovery, rotation focus, layout >=44pt, caps, offline reopen, SLMRUN02 export (1251 B)`**.
- Desk replay (`target/debug/slime open /tmp/x04_mac_crash.slimerun --json`): **PASS** (`format="SLMRUN02"`, `dropped_events=0`, `gap_count=8`, `truncated=false`, `41/41` events, `recording_sha256="93040de2f1e30c749d1f15bb3575cf2863c4e8937853da878e47be530fca3cbd"`).
- `build_ios.sh --ios-sim` (`arm64-apple-ios17.0-simulator`, `iphonesimulator27.3` SDK): **PASS** (`Typechecked all iOS SwiftUI/UIKit sources against iphonesimulator SDK`). Non-blocking Swift 6.4 warning noted: `MobileHostModel.swift:323` `stepJobLoop()` `#ActorIsolatedCall` (clean follow-up: extract a `nonisolated` worker helper taking `(host, hostLock, points)`). Full `.app` linking awaits an `arm64-apple-ios17.0-simulator` `libmobile_core_sim.a` archive.

## Scorecard Mapping

| Row | Status |
| --- | --- |
| A01 | Pure-Slime unit tests (`4/4`), C11 host harness (Linux ASan+LSan+UBSan clean + macOS ARM64), Swift `ios_host_checks`, snapshot tamper rejection, and 3-stage fault-injection recovery pass. |
| A09 | `SLMRUN02` crash export opens cleanly on the desk on both Linux x86-64 and macOS ARM64 (`slime open --json`), including mid-frame truncation recovery (`40/41` events intact). |
| A13 / A15 / A16 | Core stays `@no_alloc` with `capabilities = []`; `libmobile_core.o` is `331,904 B` ELF / `190,800 B` Mach-O raw (`309,564 B` / `170,880 B` code); full mobile payload & memory on physical phones stay `--open`. |
| A21 / A24 | Shared core verified on Linux x86-64 (E2B `slime-linux-x64-v2`) and macOS ARM64 + `iphonesimulator27.3` SDK typecheck; physical iPhone, physical Android phone, Android SDK/NDK/emulator, and developer accounts remain `--open` / `--missed`. |
