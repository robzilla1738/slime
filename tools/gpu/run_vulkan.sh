#!/usr/bin/env bash
set -euo pipefail

export PATH="/opt/homebrew/opt/rustup/bin:/opt/homebrew/opt/llvm/bin:$PATH"
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
FIXTURES="${1:-$ROOT/target/gpu-fixtures}"
BIN="$FIXTURES/vulkan_readback"

mkdir -p "$FIXTURES"
if [[ ! -f "$FIXTURES/tiled_reduce.spv" ]]; then
  cargo --offline run -p slime-gpu --example emit_fixtures -- "$FIXTURES"
fi

if ! command -v cc >/dev/null 2>&1; then
  echo "error: C compiler 'cc' not found" >&2
  exit 1
fi

cc -std=c11 -O2 -Wall -Wextra -Werror "$ROOT/tools/gpu/vulkan_readback.c" -lvulkan -lm -o "$BIN"
"$BIN" "$FIXTURES"
