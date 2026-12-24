#!/usr/bin/env bash
# Build fresh release bindings without writing a package lock in the source tree.
set -euo pipefail
cd "$(dirname "$0")/.."
out=${W5_OUT:-target/w5/importer}
mkdir -p "$out"
work=$(mktemp -d "${TMPDIR:-/tmp}/slime-service.XXXXXXXX")
mkdir -p "$work/apps/slime_importer" "$work/packages/order_policy"
cp -R apps/slime_importer/{src,slime.toml} "$work/apps/slime_importer/"
cp -R packages/order_policy/{src,slime.toml} "$work/packages/order_policy/"
"${SLIME:-target/debug/slime}" build "$work/apps/slime_importer" --lib --target web --release --out "$out"
IMPORTER_WASM="$out/slime_importer.wasm" node --test apps/order_service/test/*.test.mjs
