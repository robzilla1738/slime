#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
out="${LENS_OUT:-target/lens-native}"
mkdir -p "$out"
work=$(mktemp -d "${TMPDIR:-/tmp}/lens-native.XXXXXXXX")
cp -R packages/lens_core/{src,slime.toml} "$work/"
"${SLIME:-target/debug/slime}" build "$work" --lib --target native --release -o "$out"
build() {
  local src=$1 dest=$2
  shift 2
  "${CXX:-c++}" -std=c++17 -O2 -Wall -Wextra -Werror -I"$out" \
    "apps/lens/native/$src.cpp" "$out/liblens_core.a" "$@" -o "$out/$dest"
}
build cli lens
if [[ "${1:-}" != --cli-only ]]; then
  pkg-config --exists gtk+-3.0
  build desktop lens-x11 $(pkg-config --cflags --libs gtk+-3.0)
  strip "$out/lens-x11"
  wc -c "$out/lens-x11"
  [[ $(wc -c < "$out/lens-x11") -lt 1000000 ]]
fi
