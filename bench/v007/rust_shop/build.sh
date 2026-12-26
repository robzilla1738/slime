#!/usr/bin/env bash
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
out="${1:-$here/../../../target/rust_shop}"
mkdir -p "$out"
"${RUSTC:-rustc}" --edition 2021 -O -C panic=abort -C strip=none \
  "$here/src/main.rs" -l sqlite3 -o "$out/rust_shop"
echo "built $out/rust_shop"
