#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
OUT="${1:-out}"
SLIME_BIN="${SLIME:-../../../target/release/slime}"
if [[ ! -x "$SLIME_BIN" ]]; then
  SLIME_BIN="$(cd ../../.. && pwd)/target/release/slime"
fi
mkdir -p "$OUT"
"$SLIME_BIN" build src/main.slime --backend native --release -o "$OUT"
mv -f "$OUT/main" "$OUT/relay_server"
echo "Built $OUT/relay_server"
