#!/bin/sh
set -eu
here=$(CDPATH='' cd -- "$(dirname "$0")" && pwd)
root=$(CDPATH='' cd -- "$here/../../../.." && pwd)
cd "$here"
mkdir -p .build
slime_bin="${SLIME_BIN:-$root/target/release/slime}"
if [ ! -x "$slime_bin" ] && [ -x "$root/target/debug/slime" ]; then
    slime_bin="$root/target/debug/slime"
fi
"$slime_bin" build "$here" --release --locked --out "$here/.build"
if [ "${1:-}" = --test ]; then
    if [ -n "${SLIME_GRANT_DESKTOP:-}" ] || [ -n "${SLIME_DESKTOP_HEADLESS:-}" ] || [ -n "${SLIME_DESKTOP_REPLAY:-}" ]; then
        "$here/.build/dispatch_viewer" --window-test
    else
        SLIME_DESKTOP_HEADLESS=1 "$here/.build/dispatch_viewer" --window-test
    fi
fi
