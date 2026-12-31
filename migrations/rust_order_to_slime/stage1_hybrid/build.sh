#!/usr/bin/env bash
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
policy_pkg="${1:?usage: build.sh <policy_pkg_dir> <out_dir>}"
out="${2:?usage: build.sh <policy_pkg_dir> <out_dir>}"
slime_bin="${SLIME:-$here/../../../target/release/slime}"
mkdir -p "$out/policy"
"$slime_bin" build "$policy_pkg" --lib --target c --release --offline --out "$out/policy"
rm -f "$policy_pkg/slime.lock"
"${RUSTC:-rustc}" --edition 2021 -O -C panic=abort -D warnings -C strip=none \
  "$here/src/main.rs" -L "native=$out/policy" -l static=z05_policy -l sqlite3 -o "$out/rust_order_hybrid"
strip_bin="${STRIP:-/usr/bin/strip}"
if [[ ! -x "$strip_bin" ]]; then
  strip_bin="$(command -v strip)"
fi
if [[ "$(uname -s)" == "Darwin" ]]; then
  "$strip_bin" -x "$out/rust_order_hybrid"
else
  "$strip_bin" "$out/rust_order_hybrid"
fi
echo "built $out/rust_order_hybrid (policy=$policy_pkg)"
