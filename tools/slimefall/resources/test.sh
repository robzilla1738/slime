#!/bin/sh
# Focused readback, independent of the full Slimefall Metal suite.
set -eu
here=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
root=$here/../../..
out=$root/target/typed-resource-readback
mkdir -p "$out"
"${SLIME:-$root/target/debug/slime}" build "$here/typed.slime" --lib --target web --release --emit-shaders --out "$out"
if [ "$(uname -s)" = Darwin ]; then
  xcrun swift "$here/readback.swift" "$out"
elif [ -z "${WEBGPU:-}" ]; then
  echo "Metal needs macOS. Supply WEBGPU to run the Dawn readback." >&2
  exit 1
fi
if [ -n "${WEBGPU:-}" ]; then
  node "$here/readback.mjs" "$out"
fi
