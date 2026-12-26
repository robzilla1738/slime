#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
out="${IMPORTER_OUT:-target/importer}"
mkdir -p "$out"
host_driver=(python3 -B tools/native_host.py)
if [[ "${SLIME_HOST_LINKS:-0}" == 1 ]]; then
  host_driver+=(--reuse-link)
fi
native_flags=(--locked --offline --lib --target native --release)
if [[ "${SLIME_NATIVE_REUSE:-0}" == 1 ]]; then
  native_flags+=(--reuse)
fi
"${SLIME:-target/debug/slime}" build apps/slime_importer "${native_flags[@]}" -o "$out"
build() {
  if [[ "${SLIME_HOST_OBJECTS:-0}" == 1 || "${SLIME_HOST_LINKS:-0}" == 1 ]]; then
    "${host_driver[@]}" "$2" "$out"
    return
  fi
  "${CXX:-c++}" -std=c++17 -O3 -pthread -Wall -Wextra -Werror \
    -Iruntime/slime-rt-native -I"$out" "apps/slime_importer/native/$1.cpp" \
    "$out/libslime_importer.a" -lsqlite3 -o "$out/$2"
}
build main slime-import
if [[ "${1:-}" == "--test" ]]; then
  build test_workers test-workers
  python3 apps/slime_importer/native/test_importer.py "$out/slime-import"
fi
