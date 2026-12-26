#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
out="${LENS_OUT:-target/lens-native}"
mkdir -p "$out"
host_driver=(python3 -B tools/native_host.py)
if [[ "${SLIME_HOST_LINKS:-0}" == 1 ]]; then
  host_driver+=(--reuse-link)
fi
native_flags=(--locked --offline --lib --target native --release)
if [[ "${SLIME_NATIVE_REUSE:-0}" == 1 ]]; then
  native_flags+=(--reuse)
fi
"${SLIME:-target/debug/slime}" build packages/lens_core "${native_flags[@]}" -o "$out"
build() {
  local src=$1 dest=$2
  shift 2
  "${CXX:-c++}" -std=c++17 -O2 -Wall -Wextra -Werror -I"$out" \
    "apps/lens/native/$src.cpp" "$out/liblens_core.a" "$@" -o "$out/$dest"
}
if [[ "${SLIME_HOST_OBJECTS:-0}" == 1 || "${SLIME_HOST_LINKS:-0}" == 1 ]]; then
  "${host_driver[@]}" lens "$out"
else
  build cli lens
fi
if [[ "${1:-}" != --cli-only ]]; then
  pkg-config --exists gtk+-3.0
  build desktop lens-x11 $(pkg-config --cflags --libs gtk+-3.0)
  strip "$out/lens-x11"
  wc -c "$out/lens-x11"
  [[ $(wc -c < "$out/lens-x11") -lt 1000000 ]]
fi
