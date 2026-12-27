#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
OUT="${1:-out}"
SLIME_BIN="${SLIME:-../../../target/release/slime}"
if [[ ! -x "$SLIME_BIN" ]]; then
  SLIME_BIN="$(cd ../../.. && pwd)/target/release/slime"
fi
EXTRA_FLAGS=()
if [[ "${SLIME_ORDER_RECORD:-0}" == "1" ]]; then
  EXTRA_FLAGS+=(--record-runtime)
fi
if [[ "${SLIME_ORDER_FAULT_INJECT:-0}" == "1" ]]; then
  EXTRA_FLAGS+=(--fault-inject)
fi
mkdir -p "$OUT"
if ((${#EXTRA_FLAGS[@]} > 0)); then
  "$SLIME_BIN" build src/main.slime --backend native --release "${EXTRA_FLAGS[@]}" -o "$OUT"
else
  "$SLIME_BIN" build src/main.slime --backend native --release -o "$OUT"
fi
mv -f "$OUT/main" "$OUT/slime_order"
echo "Built $OUT/slime_order"
