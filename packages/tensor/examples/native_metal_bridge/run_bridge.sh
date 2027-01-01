#!/usr/bin/env bash
set -euo pipefail

if [[ $# -lt 1 || $# -gt 2 ]]; then
  echo "usage: run_bridge.sh <slime_bin> [out_dir]" >&2
  exit 2
fi

SLIME_BIN="$1"
SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
OUT_DIR="${2:-$(mktemp -d -t slime-metal-bridge-XXXXXX)}"
mkdir -p "$OUT_DIR"

"$SLIME_BIN" build "$SCRIPT_DIR/bridge.slime" \
  --lib --target native --release --out "$OUT_DIR"

LIB_A="$(find "$OUT_DIR" -maxdepth 2 -name '*.a' | head -n 1)"
if [[ -z "$LIB_A" ]]; then
  echo "error: no static library (.a) emitted in $OUT_DIR" >&2
  ls -la "$OUT_DIR" >&2
  exit 1
fi

/usr/bin/clang -fobjc-arc -O3 -Wall -Wextra -Werror \
  "$SCRIPT_DIR/metal_bridge.m" "$LIB_A" \
  -framework Foundation -framework Metal -lm \
  -o "$OUT_DIR/metal_bridge"

"$OUT_DIR/metal_bridge"
