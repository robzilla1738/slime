#!/bin/sh
set -eu
# Run from the repository root with SLIME pointing to a built compiler.
out=${1:-target/ui-kit}
src=apps/ledger_ui/apple
"${SLIME:-slime}" build packages/ui_kit --lib --target swift --release --locked --out "$out/apple"
lib="$out/apple/UiKit.xcframework"
compile() {
    slice="$1"
    main="$2"
    bin="$3"
    shift 3
    xcrun swiftc -parse-as-library -warnings-as-errors -import-objc-header "$out/apple/ui_kit.h" \
        "$src/Ledger.swift" "$src/UiKitCore.swift" "$src/$main.swift" "$lib/$slice/libui_kit.a" "$@" -o "$out/$bin"
}
compile macos-arm64 tests/Host Host
"$out/Host"
compile macos-arm64 Fieldwork Fieldwork
for platform in iphonesimulator iphoneos; do
    suffix=
    if [ "$platform" = iphonesimulator ]; then suffix=-simulator; fi
    app="$out/$platform/Fieldwork.app"
    mkdir -p "$app"
    SDKROOT="$(xcrun --sdk "$platform" --show-sdk-path)" compile "ios-arm64$suffix" Fieldwork "$platform/Fieldwork.app/Fieldwork" \
        -sdk "$(xcrun --sdk "$platform" --show-sdk-path)" -target "arm64-apple-ios17.0$suffix"
    cp "$src/Info.plist" "$app/Info.plist"
done
