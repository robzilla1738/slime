#!/usr/bin/env bash
set -euo pipefail
export PATH="/opt/homebrew/opt/rustup/bin:/opt/homebrew/opt/llvm/bin:$PATH"

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
STUDIO_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
REPO_ROOT="$(cd "$STUDIO_DIR/../.." && pwd)"
SLIME="${SLIME:-$REPO_ROOT/target/release/slime}"
BUILD_DIR="$SCRIPT_DIR/build"
SWIFT_OUT="$BUILD_DIR/swift"

if [[ ! -x "$SLIME" ]]; then
  echo "error: slime binary not found at $SLIME" >&2
  exit 1
fi

rm -rf "$BUILD_DIR"
mkdir -p "$SWIFT_OUT"

echo "=== [macOS] Building locked Slime Studio core (Swift .xcframework + MSL) ==="
"$SLIME" build "$STUDIO_DIR/core" --lib --target swift --release --locked --offline --out "$SWIFT_OUT"

OBJ_PATH="$SWIFT_OUT/libslime_studio_core.o"
OBJ_BYTES="$(stat -f%z "$OBJ_PATH")"
echo "  Swift cartridge object: ${OBJ_BYTES} B (budget < 250000 B)"
if (( OBJ_BYTES >= 250000 )); then
  echo "error: Swift cartridge exceeds 250,000 B budget: $OBJ_BYTES" >&2
  exit 1
fi

echo "=== [macOS] Verifying 0 B unassigned Mach-O byte ledger ==="
"$SLIME" size "$OBJ_PATH" --why --source "$STUDIO_DIR/core/src/main.slime" --target native --json > "$BUILD_DIR/swift_why.json"
python3 - "$BUILD_DIR/swift_why.json" <<'EOF'
import json, sys
r = json.load(open(sys.argv[1]))
u = r.get("categories", {}).get("unassigned", r.get("unassigned_bytes", -1))
assert u == 0, f"expected 0 B unassigned, got {u}"
print(f"  ledger swift_why.json: total={r.get('total_bytes', r.get('total_raw_bytes'))} B, unassigned={u} B")
EOF

echo "=== [macOS] Compiling native Swift + Metal 3 + CoreAudio host ==="
SLICE_DIR="$SWIFT_OUT/SlimeStudioCore.xcframework/macos-arm64"
swiftc -O \
  -parse-as-library \
  -Xcc -fmodules \
  -I "$SLICE_DIR/Headers" \
  -L "$SLICE_DIR" \
  -lslime_studio_core \
  -framework AppKit \
  -framework AudioToolbox \
  -framework CoreAudio \
  -framework CoreGraphics \
  -framework Foundation \
  -framework ImageIO \
  -framework Metal \
  -framework MetalKit \
  "$SWIFT_OUT/SlimeStudioCore.swift" \
  "$SCRIPT_DIR/SlimeStudioHost.swift" \
  -o "$BUILD_DIR/slime_studio_macos"

echo "Built $BUILD_DIR/slime_studio_macos"
