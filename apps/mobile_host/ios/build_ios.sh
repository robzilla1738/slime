#!/bin/sh
set -eu
here=$(CDPATH='' cd -- "$(dirname "$0")" && pwd)
root=$(CDPATH='' cd -- "$here/../../.." && pwd)
out="$here/.build"
mkdir -p "$out"

slime_bin="${SLIME_BIN:-$root/target/release/slime}"
mode="${1:---host-checks}"

emit_flags=""
if [ "$mode" = "--ios-sim" ]; then
    emit_flags="--emit-llvm"
fi
echo "Building pure-Slime mobile_core C library..."
if [ -f "$root/packages/mobile_core/slime.lock" ]; then
    # shellcheck disable=SC2086
    "$slime_bin" build "$root/packages/mobile_core" \
        --lib --release --target c --locked $emit_flags --out "$out"
else
    # shellcheck disable=SC2086
    "$slime_bin" build "$root/packages/mobile_core" \
        --lib --release --target c $emit_flags --out "$out"
fi

case "$mode" in
--host-checks)
    xcrun clang -std=c11 -O2 -Wall -Wextra -Werror \
        -I "$out" -I "$here/../shared" \
        -c "$here/../shared/mobile_bridge.c" -o "$out/mobile_bridge.o"
    xcrun clang -std=c11 -O2 -Wall -Wextra -Werror \
        -I "$out" -I "$here/../shared" \
        "$here/../shared/test_mobile_host.c" \
        "$out/mobile_bridge.o" \
        "$out/libmobile_core.a" -lm -o "$out/test_mobile_host"
    xcrun swiftc -module-name SlimeMobileChecks -O -warnings-as-errors -parse-as-library \
        -I "$out" -I "$here/../shared" \
        -import-objc-header "$here/Bridge.h" \
        "$here/IosHostChecks.swift" \
        "$out/mobile_bridge.o" \
        "$out/libmobile_core.a" -o "$out/ios_host_checks"
    ;;
--ios-sim)
    sdk=$(xcrun --sdk iphonesimulator --show-sdk-path)
    app="$out/SlimeMobileHost.app"
    mkdir -p "$app"
    ir_cc="${LLVM_CLANG:-}"
    if [ -z "$ir_cc" ] && [ -x /opt/homebrew/opt/llvm/bin/clang ]; then
        ir_cc="/opt/homebrew/opt/llvm/bin/clang"
    elif [ -z "$ir_cc" ] && command -v clang >/dev/null 2>&1; then
        ir_cc="$(command -v clang)"
    fi
    if [ -n "$ir_cc" ] && [ -f "$out/mobile_core.ll" ]; then
        sed 's/target triple = "[^"]*"/target triple = "arm64-apple-ios17.0-simulator"/' \
            "$out/mobile_core.ll" > "$out/mobile_core_sim.ll"
        "$ir_cc" -c -O2 -Wno-override-module -target arm64-apple-ios17.0-simulator -isysroot "$sdk" \
            "$out/mobile_core_sim.ll" -o "$out/mobile_core_sim.o"
        ar rcs "$out/libmobile_core_sim.a" "$out/mobile_core_sim.o"
    elif [ ! -f "$out/libmobile_core_sim.a" ]; then
        echo "error: failed to build libmobile_core_sim.a (missing mobile_core.ll or LLVM clang)" >&2
        exit 1
    fi
    xcrun clang -std=c11 -O2 -target arm64-apple-ios17.0-simulator -isysroot "$sdk" \
        -I "$out" -I "$here/../shared" \
        -c "$here/../shared/mobile_bridge.c" -o "$out/mobile_bridge_sim.o"
    xcrun swiftc -target arm64-apple-ios17.0-simulator -sdk "$sdk" -O \
        -parse-as-library -I "$out" -I "$here/../shared" \
        -import-objc-header "$here/Bridge.h" \
        "$here/SlimeMobileHost/"*.swift \
        "$out/mobile_bridge_sim.o" "$out/libmobile_core_sim.a" \
        -o "$app/SlimeMobileHost"
    sed 's/\$(EXECUTABLE_NAME)/SlimeMobileHost/g' "$here/Info.plist" > "$app/Info.plist"
    cp "$here/PrivacyInfo.xcprivacy" "$app/PrivacyInfo.xcprivacy"
    codesign --force --sign - "$app"
    echo "Built simulator app: $app"
    ;;
*)
    echo "usage: $0 [--host-checks|--ios-sim]" >&2
    exit 2
    ;;
esac
