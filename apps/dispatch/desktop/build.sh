#!/bin/sh
set -eu
here=$(CDPATH='' cd -- "$(dirname "$0")" && pwd)
root=$(CDPATH='' cd -- "$here/../../.." && pwd)
out=$here/.build
bundle="$out/Dispatch.app/Contents"
mkdir -p "$bundle/MacOS"
"${SLIME_BIN:-$root/target/release/slime}" build "$root/packages/dispatch_score" \
    --lib --release --target c --locked --out "$out"
cp "$here/Info.plist" "$bundle/"
compile() {
    xcrun swiftc -module-name DispatchViewer -O -warnings-as-errors -parse-as-library -I "$out" \
        -import-objc-header "$here/Bridge.h" "$here/World.swift" "$here/Viewer.swift" "$here/$1.swift" \
        "$out/libdispatch_score.a" -o "$2"
}
compile Dispatch "$bundle/MacOS/Dispatch"
codesign --force --sign - "$out/Dispatch.app"
if [ "${1:-}" = --test ]; then
    compile Checks "$out/checks"
    "$out/checks" "$out"
fi
