#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
out="${IMPORTER_OUT:-target/importer}"
mkdir -p "$out"
"${SLIME:-target/debug/slime}" build apps/slime_importer --locked --offline --lib --target native --release -o "$out"
build() {
  "${CXX:-c++}" -std=c++17 -O3 -pthread -Wall -Wextra -Werror \
    -Iruntime/slime-rt-native -I"$out" "apps/slime_importer/native/$1.cpp" \
    "$out/libslime_importer.a" -lsqlite3 -o "$out/$2"
}
build main slime-import
if [[ "${1:-}" == "--test" ]]; then
  build test_workers test-workers
  python3 apps/slime_importer/native/test_importer.py "$out/slime-import"
fi
