#!/usr/bin/env bash
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
out="${1:-$here/../../../target/rust_order}"
mkdir -p "$out"
"${RUSTC:-rustc}" --edition 2021 -O -C panic=abort -D warnings -C strip=none \
  "$here/src/main.rs" -l sqlite3 -o "$out/rust_order"
strip_bin="${STRIP:-/usr/bin/strip}"
if [[ ! -x "$strip_bin" ]]; then
  strip_bin="$(command -v strip)"
fi
if [[ "$(uname -s)" == "Darwin" ]]; then
  "$strip_bin" -x "$out/rust_order"
else
  "$strip_bin" "$out/rust_order"
fi
echo "built $out/rust_order"
