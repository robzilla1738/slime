#!/usr/bin/env bash
# Reproducible T16 `slime prove` demo for apps/slime_shop:
# 1. Runs a 1-line unguarded variant (stock - qty underflow) with --save-run
# 2. Verifies `slime prove` reports `still_broken` on the buggy code
# 3. Verifies `slime prove` reports `fixed_for_case` on the 1-line guarded fix
set -euo pipefail

SLIME_BIN="${SLIME_BIN:-$(cd "$(dirname "$0")/../.." && pwd)/target/release/slime}"
if [[ ! -x "$SLIME_BIN" ]]; then
  echo "slime binary not found at $SLIME_BIN; build with cargo build -p slime-cli --release" >&2
  exit 1
fi

TMP="$(mktemp -d "${TMPDIR:-/tmp}/slime-shop-prove-XXXXXX")"
trap 'rm -rf "$TMP"' EXIT

cat > "$TMP/buggy.slime" <<'EOF'
pub fn remaining_after_debit(stock: u32, qty: u32) -> u32 {
    stock - qty
}
EOF

cat > "$TMP/fixed.slime" <<'EOF'
pub fn remaining_after_debit(stock: u32, qty: u32) -> u32 {
    if qty > stock { return stock }
    stock - qty
}
EOF

if "$SLIME_BIN" run "$TMP/buggy.slime" --fn remaining_after_debit --arg u32:2 --arg u32:5 --save-run "$TMP/crash.slimerun" >/dev/null 2>&1; then
  echo "expected buggy.slime to trap on underflow" >&2
  exit 1
fi

"$SLIME_BIN" open "$TMP/crash.slimerun" --json | grep -q "overflow"
"$SLIME_BIN" prove "$TMP/crash.slimerun" --source "$TMP/buggy.slime" --json > "$TMP/broken.json" || true
grep -q '"verdict":"still_broken"' "$TMP/broken.json"

"$SLIME_BIN" prove "$TMP/crash.slimerun" --source "$TMP/fixed.slime" --expect u32:2 --json > "$TMP/fixed.json"
grep -q '"verdict":"fixed_for_case"' "$TMP/fixed.json"

echo "OK: slime_shop prove lifecycle verified (crash -> still_broken -> 1-line fix -> fixed)"
