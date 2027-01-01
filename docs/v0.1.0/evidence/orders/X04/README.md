# X04 Evidence · Use the same core on phones

## Status & Scope

- **Branch:** `v0.1.0/work/X04-use-the-same-core-on-phones` (PR #193; base `9ca44dc88732ee92f0d00d4e6673e3b24ae87098`, frozen integration tip `aefd1c005f5229a96f7e0a4e490e9ee014c87a7c` — do not merge during freeze)
- **Claimed write scope:** `packages/mobile_core`, `apps/mobile_host`, `docs/v0.1.0/evidence/orders/X04` (zero edits to `Cargo.*`, `tools/ci_perf_baseline.json`, `runtime/contracts/check_contracts.py`, `crates/`, `runtime/`, or existing `apps/`)
- **Open external checks (`--open`):** `hardware: one iPhone and one Android phone; people: a developer account for each phone platform`
- **Additional unrun / disclosed items (`--missed`):**
  - Android SDK / Gradle / NDK / emulator build and execution (not installed on this Mac host; `ANDROID_SDK_ROOT`, `gradle`, `sdkmanager`, `adb`, and `ndk-build` absent)
  - Physical iPhone and Android execution (sleep, calls, battery-domain energy, rotation, low memory, `< 300 ms` physical phone cold launch, VoiceOver/TalkBack traversal, Apple App Store / Google Play Console review submission)
  - In-tree `slime run --device` CLI wiring in `crates/slime-cli/src/commands/run/mod.rs` (kept outside X04 scope to stay disjoint from active orders & CLI goldens; shipped as spec + standalone `apps/mobile_host/tools/slime_run_device.py`; non-dry-run `--device ios-sim` exits `1` until `libmobile_core_sim.a` is built)
  - iOS `.app` full simulator linking against an `arm64-apple-ios17.0-simulator` build of `libmobile_core.a` (host Swift/C checks + `iphonesimulator` SDK SwiftUI/UIKit typecheck pass; 1 non-blocking Swift 6.4 `#SendableClosureCaptures` warning on `OpaquePointer` at `MobileHostModel.swift:379`)
  - Android JNI currently wires document, cursor, undo/redo, atomic save/recovery, snapshot restore/reopen, lifecycle, tab, battery pressure, rotation, device loss, focus, `jobStart`/`jobStep`/`jobCancel`/`jobSummary`, `capSet`/`capGet`, `gameStep`, and signal-safe `exportCrashReplay`; `gameSummary`/`computeLayout`/`hitTest`/`a11yRole`/`capRequest` JNI bindings remain deferred until Android SDK/emulator exists

## Deliverables

1. **Shared pure-Slime core (`packages/mobile_core/`):**
   - `capabilities = []`, `@no_alloc`, reuses `packages/dispatch_score` (reproducible `packages/mobile_core/slime.lock`: `mobile_core` `sha256:0c031c0bde4653115eaaa91413196ad158f4f553277bfc9bc1a5d0c97e980e6b`, identical on macOS ARM64 and Linux x86-64).
   - UTF-8-safe document processor (1 KiB buffer, `CAP_KEYBOARD` guard on both insert and backspace, `mobile_doc_set_cursor`, 7+1 circular undo/redo ring, search, dirty tracking, FNV-1a64 checksum using `wrapping_mul`, atomic write-journal state machine exporting `mobile_write_abort`).
   - Chunked spatial compute job reusing `dispatch_score` (`score`/`best`), preserving logical progress, winner, and focus across rotation, GPU device-loss CPU fallback, and battery/thermal/low-memory throttling.
   - Deterministic 2D paddle/orb mini-game tick sharing pause/resume/rotation/low-memory lifecycle.
   - Safe-area, orientation, Dynamic Type, and keyboard-aware layout (`>= 44pt` touch targets, extreme narrow safe-area bounds clamped cleanly, wrapping 6-button bar into 2x3 grid on narrow/large-text screens), touch hit-testing, accessibility roles & focus persistence, 6-capability state machine (`files`, `keyboard`, `camera`, `location`, `notifications`, `background_work`), and `SLMMOB01` v2 binary snapshot encode/decode (`SNAPSHOT_HEADER_BYTES = 272`, `SNAPSHOT_MAX_BYTES = 12288`) preserving job query/chunks/counters, full undo ring, caps, game float bits/lives/flags, and online/offline flag with FNV-1a64 integrity check.
2. **Portable C11 host boundary (`apps/mobile_host/shared/`):**
   - `mobile_bridge.h` / `mobile_bridge.c` (`_POSIX_C_SOURCE 200809L`): shared verbatim by iOS and Android. Clear error contract (`uint32_t` Slime status codes vs negative POSIX errnos via `map_slime_err_to_errno`). `join_path` rejects truncation (`-ENAMETOOLONG`), `read_entire_file` rejects oversize files (`-EFBIG`), `save_atomic` aborts journal on I/O errors, `recover_write` validates `staged_len` and refuses to promote 0-byte orphan `note.txt.tmp`, `mobile_host_restore_snapshot` preserves saved `offline` flag (`mobile_host_reopen_offline` forces `offline = 1`), and `mobile_host_export_crash_replay_signal_safe` uses async-signal-safe `StrBuf` (zero `snprintf`/heap), atomic `<out>.tmp` + `fsync` + `rename` + dir-`fsync`, `atomic_compare_exchange_strong` re-entrancy guard, and `uncovered_head` JSON metadata on ring wrap.
   - `test_mobile_host.c`: end-to-end C11 harness exercising real compiled `libmobile_core.a` (including R2 regressions: ring-wrap `uncovered_head`, long-dir rejection, NULL guards, empty-doc orphan tmp, oversize `-EFBIG`, full `SLMMOB01` v2 round-trip incl. restored job query `(123, 456, r=78)`, tight safe-area bounds) plus 100-run host-core initialization timing probe.
3. **iOS host (`apps/mobile_host/ios/`):**
   - SwiftUI + UIKit host (`SlimeMobileHost`): all `host` calls guarded by `hostLock` (`withHost`), `restoreSnapshot` on init, background saves atomic document before snapshot, live `keyboardWillChangeFrameNotification`/`keyboardWillHideNotification` + 2x3 action-button wrapping, `GeometryReader`-normalized `ComputeCanvasView` paddle touch, `locationManagerDidChangeAuthorization` delegate, UTF-8 scalar-aligned prefix/suffix diffing via `mobile_host_doc_set_cursor`, `nonisolated` `runJobWorker`, pre-allocated `strdup` crash buffers + `mobile_host_export_crash_replay_signal_safe` + `SIG_DFL` restore, `build_ios.sh` explicit `--locked` branching, `Info.plist`, `PrivacyInfo.xcprivacy`, `Entitlements.plist`, `project.yml`, and `IosHostChecks.swift`.
4. **Android host (`apps/mobile_host/android/`):**
   - Kotlin + NDK/JNI Gradle/CMake project (`com.slime.mobilehost`, `minSdk = 26`, `targetSdk = 35`, no `INTERNET` permission, `FileProvider`, backup/data-extraction rules): checked JNI `mobile_jni.c` (with `docSetCursor`, `restoreSnapshot`, `setTab`, `jobStart`/`jobStep`/`jobCancel`/`jobSummary`, `capGet`, heap-allocated `MOBILE_SNAP_MAX` encode, signal-safe crash export), `MobileViewModel` (`AtomicLong` `activeHandle` preventing crash-handler UAF, `restoreSnapshot` preserving online mode), `MainActivity` (live `ACTION_POWER_SAVE_MODE_CHANGED` receiver, previous uncaught handler restored in `onDestroy`, 11 real distinct views mapped 1:1 in `restoreAccessibleFocus`, UTF-8 scalar-aligned diff checking error codes), `ComputeSurfaceView`, `SyncWorker`, XML resources, and honest `build_android.sh`.
5. **Tooling (`apps/mobile_host/tools/`):**
   - `store_check.py`: scans `*.swift`, `*.c`, `*.h`, `*.yml`, `*.sh`, `*.plist`, `*.xcprivacy`, `*.kt`, `*.kts`, `*.java`, `*.xml`, `CMakeLists.txt` (including `shared/`) for host-path leaks; rejects `uses-permission-sdk-23` `INTERNET` and `android:usesCleartextTraffic="true"`.
   - `slime_run_device.py` + `slime-run-device-spec.md`: device discovery (`xcrun simctl` / `adb`), pre-flight store check, `--dry-run` deploy plans (including Android `"stdout_redirects": {"3": replay_pull}` for `--replay-pull`), and desk integration spec.
   - `test_mobile_tools.py`: 6 unit tests including failing controls (missing `NSCameraUsageDescription`, `uses-permission-sdk-23` `INTERNET`, `usesCleartextTraffic`, non-Swift host-path leak, unsupported device target, Android `stdout_redirects`, `SLMRUN02` framing round-trip).

## R2 Fixes for Review `#1729`

| # | Area | Fix |
| --- | --- | --- |
| 1 | `ComputeCanvasView.swift` | Normalized paddle touch via `GeometryReader` `geo.size.width` (guards `> 0`) instead of `/ 320.0`. |
| 2 | `ContentView.swift` + `MobileHostModel.swift` | Wired live keyboard inset notifications and 2x3 action-button wrapping when narrow or accessibility Dynamic Type. |
| 3 | `store_check.py` | Scans C/header/YAML/shell/Kotlin/Java/XML/CMake (incl. `shared/`) for `/Users/` and `/home/`; blocks `uses-permission-sdk-23` `INTERNET` and `usesCleartextTraffic="true"`. |
| 4 | `slime_run_device.py` | Android `--replay-pull` plan includes `"stdout_redirects": {"3": replay_pull}` pointing to the `adb exec-out` command. |
| 5 | `MainActivity.kt` | Registers/unregisters live `PowerManager.ACTION_POWER_SAVE_MODE_CHANGED` `BroadcastReceiver` in `onResume`/`onPause`. |
| 6 | `packages/mobile_core/src/lib.slime` | Upgraded `SLMMOB01` to v2 (`272 B` header, `12,288 B` max) preserving job query/chunks/counters, full 8 KiB undo ring, `caps[0..6]`, and exact game float bits/lives/flags. |
| 7 | `mobile_bridge.c` | `join_path` returns `-ENAMETOOLONG` on truncation; `mobile_host_create` rejects `strlen(storage_dir) >= MOBILE_PATH_MAX - 1`. |
| 8 | `mobile_bridge.c` | Journal `mobile_write_abort` on save errors, `staged_len` check + 0-byte orphan tmp rejection, `-EFBIG` on oversize files, unified Slime vs POSIX errno contract, NULL guards, atomic `StrBuf` signal-safe `SLMRUN02` writer with `atomic_compare_exchange_strong` and `uncovered_head`. |
| 9 | `MobileHostModel.swift` | `hostLock` guards all `host` calls incl. `deinit`/observers; removed deprecated `OSAtomicCompareAndSwap32Barrier` in favor of C11 atomic guard + pre-allocated `strdup` buffers + `SIG_DFL` restore; `restoreSnapshot` preserves online mode; background flushes `save_atomic` before `save_snapshot`; scalar-by-scalar UTF-8 diff via `oldBytes` continuation-byte walk + `mobile_host_doc_set_cursor`; `locationManagerDidChangeAuthorization` delegate; `nonisolated runJobWorker` clears `#ActorIsolatedCall`. |
| 10 | Android `mobile_jni.c` / `MobileViewModel.kt` / `MainActivity.kt` | `AtomicLong` `activeHandle.getAndSet(0L)` prevents crash-handler UAF; `restoreSnapshot` preserves online mode; restores `prevUncaught` in `onDestroy`; 11 real distinct views mapped 1:1 in `restoreAccessibleFocus`; scalar-by-scalar UTF-8 diff checks `docInsert` rc; added `docSetCursor`, `restoreSnapshot`, `setTab`, `jobStart`/`jobStep`/`jobCancel`/`jobSummary`, `capGet`. |
| 11 | `packages/mobile_core/src/lib.slime` | Clamps narrow safe-area layout (`inner_w = max(0.0, x1 - x0)`) and guards button widths (`min_target_pt = min(btn_w, min_target)`). |
| Minor | `lib.slime` / `build_ios.sh` / `mobile_bridge.c` | Added `CAP_KEYBOARD` guard on `mobile_doc_backspace`, explicit `if/else` `--locked` branch in `build_ios.sh`, and `uncovered_head` JSON on ring wrap. (`slime_run_device.py --device ios-sim` non-dry-run exit 1 disclosed above.) |

## Verification Results (R2) — Linux x86-64 (E2B `slime-linux-x64-v2`, `ilmcbusv8g86herejcvj2`, `E2B_EXIT=0`)

- **Environment:** `Linux e2b.local 6.1.190+ x86_64`, `rustc 1.101.0`, `cargo 1.101.0`, `Ubuntu clang 23.1.8`, `Python 3.12.3`, `slime` release binary `38,998,640 B`.

```sh
cargo build -q --release --locked -p slime-cli --bin slime
target/release/slime build packages/mobile_core --lib --release --target c --locked --out /tmp/x04_build
target/release/slime check packages/mobile_core --offline
target/release/slime test packages/mobile_core
clang -std=c11 -O2 -Wall -Wextra -Werror -I /tmp/x04_build -I apps/mobile_host/shared apps/mobile_host/shared/mobile_bridge.c apps/mobile_host/shared/test_mobile_host.c /tmp/x04_build/libmobile_core.a -lm -o /tmp/x04_build/test_mobile_host
/tmp/x04_build/test_mobile_host /tmp/x04_host_data /tmp/x04_crash.slimerun
# Rebuilt with -O1 -g -fsanitize=address,undefined -fno-omit-frame-pointer
ASAN_OPTIONS=detect_leaks=1:halt_on_error=1 UBSAN_OPTIONS=print_stacktrace=1:halt_on_error=1 /tmp/x04_build/test_mobile_host_asan /tmp/x04_host_data_asan /tmp/x04_crash.slimerun.asan
target/release/slime open /tmp/x04_crash.slimerun --json
target/release/slime open /tmp/x04_crash_trunc.slimerun --json
python3 -u apps/mobile_host/tools/store_check.py --json
python3 -u apps/mobile_host/tools/test_mobile_tools.py
python3 -u apps/mobile_host/tools/slime_run_device.py --device android --dry-run --replay-pull /tmp/x04_crash.slimerun --json
SLIME_BIN_PREBUILT=1 SLIME_BIN="$PWD/target/release/slime" bash tools/check_docs_codeblocks.sh
```

- `slime check packages/mobile_core --offline`: **`ok: package mobile_core (2 package(s) checked, 0 errors)`**
- `slime test packages/mobile_core`: **`4 passed; 0 failed (193.98 ms)`**
- `libmobile_core.o` (ELF x86-64 release, verified with `--locked`): **`335,640 B`** raw (`327.77 KiB`), `.text` **`312,466 B`**, `.text.unlikely.` `122 B` (`Code size: 312,588 B`), `.rodata` `2,878 B`.
- `mobile_core.h` exports confirmed: `mobile_doc_set_cursor` (`:432`), `mobile_write_abort` (`:442`).
- `test_mobile_host` (`-O2 -Wall -Wextra -Werror`): **PASS** (`64` ring events / `13,565 B` `SLMRUN02`; incl. ring-wrap `uncovered_head`, long-dir rejection, NULL guards, empty-doc orphan tmp, oversize `-EFBIG`, full `SLMMOB01` v2 round-trip + job query `(123, 456, r=78)`, tight safe-area bounds).
  - Host-core init probe (`n=100`, desktop-core-only; physical phone launch remains `--open`): `p50=0.0008 ms`, `p95=0.0009 ms`, `max=0.0023 ms`.
- `test_mobile_host` (**ASan+LSan+UBSan**, `detect_leaks=1`): **PASS** (0 leaks, 0 ASan/UBSan findings; `n=100 p50=0.0123 ms p95=0.0338 ms max=0.0423 ms`).
- **Desk replay (`slime open crash.slimerun --json`):**
  - Full (`13,565 B`): `format="SLMRUN02"`, `schema="mobile_host_v1"`, `provider="mobile_host-c11_v1"`, `recorded_abi="1.0.0"`, `dropped_events=57`, `gap_count=4`, `complete=false`, `truncated=false`, `64` events (`seq 58..121`), `recording_sha256="58a9b4ce9ce29d3e9daa38d1ebb2a1804623646962a517e9cc5f3206e2ad0b40"`.
  - Truncated mid-frame (`13,565 -> 13,558 B`, trailing 7 bytes removed): `truncated=true`, `dropped_events=57`, `gap_count=5`, recovered **`63/64`** intact events (`seq 58..120`), `recording_sha256="e96b0208e0d28b8b53e711ec7f6dfe4d3b26e4192749277a0e17b2c66c840e92"`.
- `store_check.py --json`: `{"ok": true, "findings": []}`.
- `test_mobile_tools.py`: **`6/6 OK` (`0.032s`)**.
- `slime_run_device.py --device android --dry-run --replay-pull /tmp/x04_crash.slimerun --json`: emits `"stdout_redirects": {"3": "/tmp/x04_crash.slimerun"}` pointing to `adb exec-out`.
- `android/build_android.sh`: honestly exits `1` with `BLOCKED: Android SDK not installed`.
- `tools/check_docs_codeblocks.sh`: **`OK: verified 95 slime code blocks (check=11, run=47, compile_fail=37, ignore=0, legacy_spec_fragments=0)`**.

## Verification Results (R2) — macOS / iOS SDK (`task-451`, `CLEANED_MAC_X04 rc=0`)

- **Environment:** macOS ARM64 (`Apple Swift 6.4.4`, `iphonesimulator27.3` SDK, `CARGO_BUILD_JOBS=2 nice -n 10`). Build outputs (`target/`, `.slime/`, `apps/mobile_host/ios/.build/`, `/tmp/x04_mac_*`) deleted immediately after verification.

```sh
cargo build -q --locked --offline -p slime-cli --bin slime
SLIME_BIN="$PWD/target/debug/slime" sh apps/mobile_host/ios/build_ios.sh --host-checks
apps/mobile_host/ios/.build/test_mobile_host /tmp/x04_mac_data /tmp/x04_mac_crash.slimerun
apps/mobile_host/ios/.build/ios_host_checks
target/debug/slime open /tmp/x04_mac_crash.slimerun --json
SLIME_BIN="$PWD/target/debug/slime" sh apps/mobile_host/ios/build_ios.sh --ios-sim
```

- `packages/mobile_core/slime.lock`: updated cleanly (`mobile_core` `sha256:0c031c0bde4653115eaaa91413196ad158f4f553277bfc9bc1a5d0c97e980e6b`, identical to Linux E2B).
- `slime check packages/mobile_core --offline`: **`ok: package mobile_core (2 package(s) checked, 0 errors)`**.
- `slime test packages/mobile_core`: **`4 passed; 0 failed (439.05 ms)`**.
- `libmobile_core.o` (Mach-O ARM64 release): **`193,800 B`** raw (`189.26 KiB`), `__TEXT,__text` **`173,104 B`** (`169.05 KiB`), `__TEXT,__const` `2,959 B`.
- `test_mobile_host` (`-O2 -Wall -Wextra -Werror`, Apple clang): **PASS** (`64` events; `CORE_INIT_MS n=100 p50=0.0010 p95=0.0010 max=0.0010`).
- `ios_host_checks` (Swift 6.4.4 `-O -warnings-as-errors -parse-as-library`): **`PASS ios_host_checks: Swift<->C bridge, UTF-8, pre-rename recovery, rotation focus, layout >=44pt, caps, offline reopen, SLMRUN02 export (1465 B)`**.
- Desk replay (`target/debug/slime open /tmp/x04_mac_crash.slimerun --json`): **PASS** (`format="SLMRUN02"`, `dropped_events=57`, `gap_count=4`, `truncated=false`, `64` events `seq 58..121`, `recording_sha256="602458b723d1aaa553f4f3f14b2730f0d960ca761f8ac0fa6fad6a39c4528b2b"`).
- `plutil -lint` on `Entitlements.plist`, `Info.plist`, `PrivacyInfo.xcprivacy`: **all OK**.
- `build_ios.sh --ios-sim` (`arm64-apple-ios17.0-simulator`, `iphonesimulator27.3` SDK): **PASS** (`Typechecked all iOS SwiftUI/UIKit sources against iphonesimulator SDK`). Old `#ActorIsolatedCall` warning and `OSAtomicCompareAndSwap32Barrier` cleared; 1 non-blocking Swift 6.4 warning remains at `MobileHostModel.swift:379` (`#SendableClosureCaptures` on `OpaquePointer` passed to `runJobWorker`).

## Scorecard Mapping

| Row | Status |
| --- | --- |
| A01 | Pure-Slime unit tests (`4/4`), C11 host harness (Linux ASan+LSan+UBSan clean + macOS ARM64), Swift `ios_host_checks`, `SLMMOB01` v2 full round-trip + tamper rejection, oversize `-EFBIG`, orphan-tmp rejection, and 3-stage fault-injection recovery pass. |
| A09 | Signal-safe `SLMRUN02` crash export opens cleanly on the desk on both Linux x86-64 and macOS ARM64 (`slime open --json`), including `uncovered_head` ring-wrap metadata and mid-frame truncation recovery (`63/64` events intact). |
| A13 / A15 / A16 | Core stays `@no_alloc` with `capabilities = []`; `libmobile_core.o` is `335,640 B` ELF / `193,800 B` Mach-O raw (`312,588 B` / `173,104 B` code); full mobile payload & memory on physical phones stay `--open`. |
| A21 / A24 | Shared core verified on Linux x86-64 (E2B `slime-linux-x64-v2`) and macOS ARM64 + `iphonesimulator27.3` SDK typecheck; physical iPhone, physical Android phone, Android SDK/NDK/emulator, and developer accounts remain `--open` / `--missed`. |

## Wave 4F addendum — Live iOS 27.0 Simulator & Android Host JNI Execution

- **Branch:** `v0.1.0/feat/w4f-x04-mobile` (base `origin/v0.1.0/integration` `eb366bff`)
- **Files modified (4 files, zero edits to `crates/` or `packages/mobile_core/`):**
  - `apps/mobile_host/ios/build_ios.sh` — expands `$(EXECUTABLE_NAME)` → `SlimeMobileHost` when packaging `SlimeMobileHost.app/Info.plist` (fixes real `xcrun simctl install` failure: `missing its bundle executable "SlimeMobileHost.app/$(EXECUTABLE_NAME)"`)
  - `apps/mobile_host/ios/SlimeMobileHost/SlimeMobileApp.swift` — adds optional `SLIME_MOBILE_SELF_CHECK=1` `.task` exercising `insertText`, `saveDocument`, `undo`, `redo`, viewport rotation (`844x390`), `stepGame`, `.background` → `.active` lifecycle, and `exportCrashReplaySample`, printing `SLIME_MOBILE_IOS_SIM_SELF_CHECK_OK`
  - `apps/mobile_host/android/build_android.sh` — adds `--host-jni` mode auto-detecting JDK (`JAVA_HOME`, Homebrew `openjdk@21`, `java_home`), compiling pure-Slime `packages/mobile_core` (`--lib --release --target c --locked`) + `shared/mobile_bridge.c` + `android/app/src/main/cpp/mobile_jni.c` into `libslime_mobile_host.{dylib,so}`, compiling `android/tests/jni_host_check/com/slime/mobilehost/*.java`, and running `com.slime.mobilehost.MobileJniHostCheck` live (keeps Gradle APK mode as default failing closed when `ANDROID_SDK_ROOT` is unset)
  - `docs/v0.1.0/evidence/orders/X04/README.md` — this addendum

### Live results (macOS `arm64`, OpenJDK `21.0.13.1`, iOS `27.0` Simulator `iPhone 18 Pro`)

```sh
bash apps/mobile_host/android/build_android.sh --host-jni
env -u ANDROID_SDK_ROOT -u ANDROID_HOME bash apps/mobile_host/android/build_android.sh
bash apps/mobile_host/ios/build_ios.sh --host-checks
bash apps/mobile_host/ios/build_ios.sh --ios-sim
xcrun simctl boot <IOS27_SIM_UDID> && xcrun simctl bootstatus <IOS27_SIM_UDID> -b
xcrun simctl install <IOS27_SIM_UDID> apps/mobile_host/ios/.build/SlimeMobileHost.app
SIMCTL_CHILD_SLIME_MOBILE_SELF_CHECK=1 xcrun simctl launch --console <IOS27_SIM_UDID> com.slime.mobilehost
xcrun simctl shutdown <IOS27_SIM_UDID>
python3 -B apps/mobile_host/tools/store_check.py --platform ios
python3 -B apps/mobile_host/tools/store_check.py --platform android
python3 -B -m unittest apps/mobile_host/tools/test_mobile_tools.py apps/mobile_host/tools/tests/test_x04_review_adversarial.py
python3 -B bench/v008/packages/ecosystem_audit.py --slime "$SLIME" --strict-trusted
```

- **Live iOS 27.0 Simulator (`iPhone 18 Pro`, booted & shut down cleanly):**
  - `SIM_INSTALL_OK`
  - `SLIME_MOBILE_IOS_SIM_SELF_CHECK_OK doc=13 status=Exported crash_latest.slimerun`
  - Exported `crash_latest.slimerun` (`2,872 B`, `11 events`, magic bytes `SLMRUN02`, `SIM_SLMRUN02_OK`)
- **Live Android Host JNI (`OpenJDK 21.0.13.1`):**
  - `JNI_HOST_CHECK_OK layout=51 ticks=1 replay_bytes=1209`
  - `mobile_jni.c` compiles cleanly with `-std=c11 -O2 -Wall -Wextra -Werror` (`JNI_WALL_WERROR_OK`)
  - Default APK mode fails closed when `ANDROID_SDK_ROOT`/`ANDROID_HOME` unset (`ANDROID_APK_FAIL_CLOSED_OK`)
- **Host / C / Tool suites:**
  - `test_mobile_host`: `PASS` (`CORE_INIT_MS n=100 p50=0.0010 p95=0.0010 max=0.0020`, `SLMRUN02` 64 events)
  - `ios_host_checks`: `PASS` (`SLMRUN02` export `1,465 B`)
  - `test_x04_review_adversarial.c`: `X04_ADV_C_DONE failures=0`
  - `store_check.py`: iOS `0 errors`, Android `0 errors`
  - `test_mobile_tools.py` + `test_x04_review_adversarial.py`: **13/13 OK** (`0.457s`)
  - `slime check --offline --locked packages/mobile_core`: `ok: package mobile_core (2 package(s) checked, 0 errors)`
  - `ecosystem_audit.py --strict-trusted`: **66/66** (`verify_passed: 66, trusted_unverified_self: []`)

### Honest remaining open items

- Physical iPhone and Android devices, Android SDK/NDK/Gradle APK assembly, App Store / Play Store developer accounts, and `aarch64-linux-android` NDK sysroot cross-link remain open.
- `crates/slime-cli/src/commands/run/device.rs` was not modified (uses pre-existing `ios-sim` flow; prebuilt `review-cedar/release/slime` predates `--device`, so `cargo test -p slime-cli --test x04_mobile_device_e2e` was not re-run in this shell-only change).
