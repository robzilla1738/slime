#!/bin/sh
set -eu
# Usage:
#   sh apps/ledger_ui/android/build.sh --host-jni <out-dir>
#   sh apps/ledger_ui/android/build.sh                       (full Android APK build; needs Android SDK/NDK/Gradle)
here=$(CDPATH='' cd -- "$(dirname "$0")" && pwd)
repo=$(CDPATH='' cd -- "$here/../../.." && pwd)
slime_bin="${SLIME:-slime}"

if [ "${1:-}" = "--host-jni" ]; then
    out="${2:-$repo/target/y03/android-host}"
    mkdir -p "$out/c" "$out/classes"
    "$slime_bin" build "$repo/packages/ui_kit" --lib --target c --release --locked --out "$out/c"
    java_home="${JAVA_HOME:-}"
    if [ -z "$java_home" ] && [ -d /opt/homebrew/opt/openjdk@21/libexec/openjdk.jdk/Contents/Home ]; then
        java_home=/opt/homebrew/opt/openjdk@21/libexec/openjdk.jdk/Contents/Home
    fi
    if [ -z "$java_home" ] || [ ! -x "$java_home/bin/javac" ]; then
        echo "BLOCKED: JDK with JNI headers not found (set JAVA_HOME)." >&2
        exit 1
    fi
    uname_s=$(uname -s)
    if [ "$uname_s" = "Darwin" ]; then
        jni_os=darwin
        lib_name=libslime_ui_kit_jni.dylib
        shared_flag=-dynamiclib
    else
        jni_os=linux
        lib_name=libslime_ui_kit_jni.so
        shared_flag=-shared
    fi
    cc -std=c11 -O2 -Wall -Wextra -Werror -fPIC "$shared_flag" \
        -I"$out/c" -I"$java_home/include" -I"$java_home/include/$jni_os" \
        "$here/app/src/main/cpp/ui_kit_jni.c" \
        "$out/c/libui_kit.a" -lm -o "$out/$lib_name"
    "$java_home/bin/javac" -Werror -Xlint:all -d "$out/classes" \
        "$here/app/src/main/java/org/slime/uikit/UiKitNative.java" \
        "$here/host_test/org/slime/uikit/UiKitHostCheck.java"
    "$java_home/bin/java" -Djava.library.path="$out" -cp "$out/classes" org.slime.uikit.UiKitHostCheck
    exit 0
fi

sdk="${ANDROID_SDK_ROOT:-${ANDROID_HOME:-}}"
if [ -z "$sdk" ] || [ ! -d "$sdk" ]; then
    echo "BLOCKED: Android SDK not installed (ANDROID_SDK_ROOT/ANDROID_HOME unset or missing)." >&2
    echo "Use '--host-jni <out-dir>' on desktop to compile and verify libui_kit.a -> JNI -> Java." >&2
    exit 1
fi
if ! command -v gradle >/dev/null 2>&1 && [ ! -x "$here/gradlew" ]; then
    echo "BLOCKED: neither gradle nor ./gradlew found." >&2
    exit 1
fi
gradle_cmd="gradle"
if [ -x "$here/gradlew" ]; then gradle_cmd="$here/gradlew"; fi
cd "$here"
"$gradle_cmd" assembleDebug testDebugUnitTest
