#!/usr/bin/env bash
set -euo pipefail
export PATH="/opt/homebrew/opt/rustup/bin:/opt/homebrew/opt/llvm/bin:$PATH"

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
STUDIO_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
REPO_ROOT="$(cd "$STUDIO_DIR/../.." && pwd)"
SLIME="${SLIME:-$REPO_ROOT/target/release/slime}"
CLAP_VALIDATOR="${CLAP_VALIDATOR:-/tmp/clap-validator/clap-validator}"
BUILD_DIR="$SCRIPT_DIR/build"

if [[ ! -x "$SLIME" ]]; then
  echo "error: slime binary not found at $SLIME" >&2
  exit 1
fi
if [[ ! -x "$CLAP_VALIDATOR" ]]; then
  echo "error: clap-validator not found at $CLAP_VALIDATOR" >&2
  exit 1
fi

rm -rf "$BUILD_DIR"
mkdir -p "$BUILD_DIR/clap" "$BUILD_DIR/verify"

echo "=== [CLAP] Building locked Slime Studio core (CLAP 1.2) ==="
"$SLIME" build "$STUDIO_DIR/core" --lib --target clap --release --locked --offline --out "$BUILD_DIR/clap"

BIN_PATH="$BUILD_DIR/clap/slime_studio_core.clap/Contents/MacOS/slime_studio_core"
BIN_BYTES="$(stat -f%z "$BIN_PATH")"
echo "  CLAP Mach-O binary: ${BIN_BYTES} B (budget < 250000 B)"
if (( BIN_BYTES >= 250000 )); then
  echo "error: CLAP binary exceeds 250,000 B budget: $BIN_BYTES" >&2
  exit 1
fi

echo "=== [CLAP] Verifying 0 B unassigned Mach-O byte ledger ==="
"$SLIME" size "$BIN_PATH" --why --source "$STUDIO_DIR/core/src/main.slime" --target native --json > "$BUILD_DIR/clap_why.json"
python3 - "$BUILD_DIR/clap_why.json" <<'EOF'
import json, sys
r = json.load(open(sys.argv[1]))
u = r.get("categories", {}).get("unassigned", r.get("unassigned_bytes", -1))
assert u == 0, f"expected 0 B unassigned, got {u}"
print(f"  ledger clap_why.json: total={r.get('total_bytes', r.get('total_raw_bytes'))} B, unassigned={u} B")
EOF

echo "=== [CLAP] Running official clap-validator ==="
"$CLAP_VALIDATOR" validate --in-process "$BUILD_DIR/clap/slime_studio_core.clap" > "$BUILD_DIR/clap_validator.log" 2>&1
python3 - "$BUILD_DIR/clap_validator.log" <<'EOF'
import re, sys
raw = open(sys.argv[1], "r", encoding="utf-8", errors="replace").read()
clean = re.sub(r"\x1b\[[0-9;]*m", "", raw)
lines = [l for l in clean.splitlines() if l.strip()]
summary = lines[-1] if lines else ""
print(f"  {summary}")
if "0 failed, 0 warnings" not in summary:
    print(clean, file=sys.stderr)
    sys.exit(1)
EOF

echo "=== [CLAP] Compiling and running C11 CLAP host verifier ==="
clang -std=c11 -O2 -Wall -Wextra -Werror \
  -I "$REPO_ROOT/runtime/slime-rt-clap/include" \
  "$SCRIPT_DIR/clap_host_verify.c" \
  -o "$BUILD_DIR/clap_host_verify"
"$BUILD_DIR/clap_host_verify" "$BIN_PATH" "$BUILD_DIR/verify/clap_golden.pcm"
