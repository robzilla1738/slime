#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
out="${IMPORTER_OUT:-target/importer}"
mkdir -p "$out"
work=$(mktemp -d "${TMPDIR:-/tmp}/slime-import.XXXXXXXX")
mkdir -p "$work/apps/slime_importer" "$work/packages/order_policy"
cp -R apps/slime_importer/{src,slime.toml} "$work/apps/slime_importer/"
cp -R packages/order_policy/{src,slime.toml} "$work/packages/order_policy/"
"${SLIME:-target/debug/slime}" build "$work/apps/slime_importer" --lib --target native --release -o "$out"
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
