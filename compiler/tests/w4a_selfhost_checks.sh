#!/usr/bin/env bash
# Wave 4A focused tests for self-hosted `compiler/` (`slimec`):
# - E0406 call-site missing `mut` enforcement
# - `comptime for` + dynamic `.(f)` field access
# - nested generic `>>` closing before `,` (`Chan<Vec<u8>>, usize`)
# - const generic integer type argument (`Ring<f32, 4>`)
# - `let` struct pattern `mut` field modifier
# - contextual `take` local variable name
# - `(forall x: u8)` test header binding
# - enum payload struct-literal variant typing (`Ev.Payload { ... }`)
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
S2="${Z03_SLIMEC:-}"
if [ -z "$S2" ] || [ ! -x "$S2" ]; then
    echo "error: set Z03_SLIMEC=/path/to/stage2/slimec" >&2
    exit 2
fi

TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

# 1. Negative control: E0406 missing `mut` at call site
cat > "$TMP/e0406.slime" <<'EOF'
struct Counter { v: i32 }
fn bump(mut c: Counter) { c.v += 1 }
pub fn main() {
    let mut x = Counter { v: 0 }
    bump(x)
}
EOF
set +e
out406="$("$S2" check "$TMP/e0406.slime" 2>&1)"
rc406=$?
set -e
if [ "$rc406" -eq 0 ] || ! printf '%s' "$out406" | grep -q 'E0406'; then
    echo "FAIL e0406: rc=$rc406 out=$out406" >&2
    exit 1
fi
echo "  PASS e0406 -> E0406"

# 2. Positive control: matching `mut` at call site passes
cat > "$TMP/e0406_ok.slime" <<'EOF'
struct Counter { v: i32 }
fn bump(mut c: Counter) { c.v += 1 }
pub fn main() {
    let mut x = Counter { v: 0 }
    bump(mut x)
}
EOF
"$S2" check "$TMP/e0406_ok.slime" >/dev/null
echo "  PASS e0406_ok"

# 3. Real corpus files exercising every Wave 4A parser/checker fix
cd "$ROOT"
for f in \
    std/cli.slime \
    std/io_stream.slime \
    std/http.slime \
    std/result.slime \
    std/stream.slime \
    std/json.slime \
    packages/dsp_ring/src/lib.slime \
    packages/game_sdk/src/rayquery.slime \
    packages/color_oklab/src/lib.slime
do
    "$S2" parse "$f" >/dev/null
    echo "  PASS parse $f"
done

for f in \
    std/json.slime \
    std/csv.slime \
    std/graph.slime \
    std/iter.slime \
    std/map.slime \
    std/set.slime \
    std/cli.slime \
    std/toml.slime \
    std/xml.slime \
    std/yaml.slime \
    packages/color_oklab/src/lib.slime \
    packages/crc_hash/src/lib.slime \
    packages/hex_base64/src/lib.slime \
    packages/game_sdk/src/rayquery.slime
do
    "$S2" check "$f" >/dev/null
    echo "  PASS check $f"
done

echo "ALL W4A SELFHOST CHECKS PASSED"
