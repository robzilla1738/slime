#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
OUT="${1:-out}"
REPO_ROOT="$(cd ../.. && pwd)"
SLIME_BIN="${SLIME:-$REPO_ROOT/target/release/slime}"
if [[ ! -x "$SLIME_BIN" ]]; then
  if [[ -x "$REPO_ROOT/target/debug/slime" ]]; then
    SLIME_BIN="$REPO_ROOT/target/debug/slime"
  elif command -v slime >/dev/null 2>&1; then
    SLIME_BIN="$(command -v slime)"
  else
    echo "error: slime binary not found (set SLIME=/path/to/slime)" >&2
    exit 1
  fi
fi
mkdir -p "$OUT"
"$SLIME_BIN" build relay.slime --lib --target web --release --out "$OUT"
echo "Built $OUT/relay.wasm"
