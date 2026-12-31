#!/bin/sh
set -eu
here=$(CDPATH='' cd -- "$(dirname "$0")" && pwd)
root=$(CDPATH='' cd -- "$here/../../.." && pwd)
out="$here/.build"
mkdir -p "$out"

slime_bin="${SLIME_BIN:-$root/target/release/slime}"
mode="${1:---host-checks}"

echo "Building pure-Slime mobile_core C library..."
if [ -f "$root/packages/mobile_core/slime.lock" ]; then
    "$slime_bin" build "$root/packages/mobile_core" \
        --lib --release --target c --locked --out "$out"
else
    "$slime_bin" build "$root/packages/mobile_core" \
        --lib --release --target c --out "$out"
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
    echo "NOTE: Recompile mobile_core object for arm64-apple-ios17.0-simulator via target triple or XcodeGen."
    xcrun clang -std=c11 -O2 -target arm64-apple-ios17.0-simulator -isysroot "$sdk" \
        -I "$out" -I "$here/../shared" \
        -c "$here/../shared/mobile_bridge.c" -o "$out/mobile_bridge_sim.o"
    if [ -f "$out/libmobile_core_sim.a" ]; then
        xcrun swiftc -target arm64-apple-ios17.0-simulator -sdk "$sdk" -O \
            -parse-as-library -I "$out" -I "$here/../shared" \
            -import-objc-header "$here/Bridge.h" \
            "$here/SlimeMobileHost/"*.swift \
            "$out/mobile_bridge_sim.o" "$out/libmobile_core_sim.a" \
            -o "$app/SlimeMobileHost"
        cp "$here/Info.plist" "$app/Info.plist"
        cp "$here/PrivacyInfo.xcprivacy" "$app/PrivacyInfo.xcprivacy"
        codesign --force --sign - "$app"
        echo "Built simulator app: $app"
    else
        xcrun swiftc -typecheck -target arm64-apple-ios17.0-simulator -sdk "$sdk" \
            -parse-as-library -I "$out" -I "$here/../shared" \
            -import-objc-header "$here/Bridge.h" \
            "$here/SlimeMobileHost/"*.swift
        echo "Typechecked all iOS SwiftUI/UIKit sources against iphonesimulator SDK."
        echo "To link a runnable .app, supply $out/libmobile_core_sim.a (built for arm64-apple-ios17.0-simulator)."
    fi
    ;;
*)
    echo "usage: $0 [--host-checks|--ios-sim]" >&2
    exit 2
    ;;
esac
