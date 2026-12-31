#!/bin/sh
set -eu
here=$(CDPATH='' cd -- "$(dirname "$0")" && pwd)

sdk="${ANDROID_SDK_ROOT:-${ANDROID_HOME:-}}"
if [ -z "$sdk" ] || [ ! -d "$sdk" ]; then
    echo "BLOCKED: Android SDK not installed (ANDROID_SDK_ROOT/ANDROID_HOME unset or missing)." >&2
    echo "Install Android SDK (API 35), NDK 27.2.12479018, CMake 3.22.1, and Gradle, then re-run." >&2
    exit 1
fi
if ! command -v gradle >/dev/null 2>&1 && [ ! -x "$here/gradlew" ]; then
    echo "BLOCKED: neither gradle nor ./gradlew found." >&2
    exit 1
fi
gradle_cmd="gradle"
if [ -x "$here/gradlew" ]; then
    gradle_cmd="$here/gradlew"
fi
cd "$here"
"$gradle_cmd" assembleDebug testDebugUnitTest
