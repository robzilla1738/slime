#!/bin/sh
set -eu
here=$(CDPATH='' cd -- "$(dirname "$0")" && pwd)
root=$(CDPATH='' cd -- "$here/../../.." && pwd)
if [ "$#" -gt 1 ]; then
    echo "usage: $0 [--apk|--host-jni]" >&2
    exit 2
fi
mode="${1:-apk}"

if [ "$mode" = "--host-jni" ]; then
    out="$here/.build/jni"
    rm -rf "$out"
    mkdir -p "$out/jni_classes"
    slime_bin="${SLIME_BIN:-$root/target/release/slime}"
    if [ ! -x "$slime_bin" ]; then
        echo "error: slime binary not found at $slime_bin (set SLIME_BIN)" >&2
        exit 1
    fi
    if [ -n "${JAVA_HOME:-}" ]; then
        jh="$JAVA_HOME"
        if [ ! -f "$jh/include/jni.h" ]; then
            echo "BLOCKED: JAVA_HOME does not contain include/jni.h: $jh" >&2
            exit 1
        fi
    else
        jh=""
        if [ -d "/opt/homebrew/opt/openjdk@21/libexec/openjdk.jdk/Contents/Home" ]; then
            jh="/opt/homebrew/opt/openjdk@21/libexec/openjdk.jdk/Contents/Home"
        elif [ -d "/opt/homebrew/opt/openjdk/libexec/openjdk.jdk/Contents/Home" ]; then
            jh="/opt/homebrew/opt/openjdk/libexec/openjdk.jdk/Contents/Home"
        elif [ -x /usr/libexec/java_home ]; then
            jh="$(/usr/libexec/java_home 2>/dev/null || true)"
        fi
    fi
    if [ -z "$jh" ] || [ ! -f "$jh/include/jni.h" ]; then
        echo "BLOCKED: JDK with include/jni.h not found (set JAVA_HOME)." >&2
        exit 1
    fi
    uname_s="$(uname -s)"
    if [ "$uname_s" = "Darwin" ]; then
        jni_plat="darwin"
        lib_name="libslime_mobile_host.dylib"
        shared_flag="-dynamiclib"
    else
        jni_plat="linux"
        lib_name="libslime_mobile_host.so"
        shared_flag="-shared"
    fi
    echo "Building pure-Slime mobile_core C library for host JNI..."
    if [ -f "$root/packages/mobile_core/slime.lock" ]; then
        "$slime_bin" build "$root/packages/mobile_core" --lib --release --target c --locked --out "$out"
    else
        "$slime_bin" build "$root/packages/mobile_core" --lib --release --target c --out "$out"
    fi
    cc_bin="${CC:-clang}"
    "$cc_bin" -std=c11 -O2 -fPIC -Wall -Wextra -Werror \
        -I "$out" -I "$here/../shared" \
        -c "$here/../shared/mobile_bridge.c" -o "$out/mobile_bridge.o"
    "$cc_bin" -std=c11 -O2 -fPIC -Wall -Wextra -Werror \
        -I "$out" -I "$here/../shared" -I "$jh/include" -I "$jh/include/$jni_plat" \
        "$shared_flag" \
        "$here/app/src/main/cpp/mobile_jni.c" \
        "$out/mobile_bridge.o" \
        "$out/libmobile_core.a" -lm -o "$out/$lib_name"
    "$jh/bin/javac" -d "$out/jni_classes" \
        "$here/tests/jni_host_check/com/slime/mobilehost/"*.java
    echo "Running live JVM -> JNI -> mobile_core verification..."
    "$jh/bin/java" -Djava.library.path="$out" -cp "$out/jni_classes" \
        com.slime.mobilehost.MobileJniHostCheck
    exit 0
fi

if [ "$mode" != "apk" ] && [ "$mode" != "--apk" ]; then
    echo "usage: $0 [--apk|--host-jni]" >&2
    exit 2
fi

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
