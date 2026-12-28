#!/usr/bin/env bash
# Fresh second-project offline vendoring, upgrade, downgrade, rollback,
# reproducible rebuild, tamper, missing-cache, and incompatible-ABI exercise.
set -euo pipefail

sibling=$(cd "$(dirname "$0")" && pwd)/slime
if [[ -x "$sibling" ]]; then
    slime=$sibling
elif [[ -n "${SLIME:-}" ]]; then
    slime=$(command -v "$SLIME")
else
    slime=$(command -v slime)
fi
[[ "$slime" = /* ]] || slime="$PWD/$slime"

work=$(mktemp -d "${TMPDIR:-/tmp}/slime-second-project.XXXXXX")
trap 'rm -rf "$work"' EXIT
echo "Second-project offline package exercise in $work"
cd "$work"

write_ledger_math() {
    local dir="$1" version="$2" targets_line="$3" source="$4"
    mkdir -p "$dir/src"
    cat >"$dir/slime.toml" <<TOML
[package]
name = "ledger_math"
version = "$version"
$targets_line
[lib]
path = "src/lib.slime"
TOML
    printf '%s\n' "$source" >"$dir/src/lib.slime"
}

write_invoice_app() {
    local dir="$1" pin="$2"
    mkdir -p "$dir/src"
    cat >"$dir/slime.toml" <<TOML
[package]
name = "invoice_app"
version = "0.1.0"
targets = ["native", "web"]
[dependencies]
ledger_math = { vendor = "$pin" }
[[bin]]
name = "invoice_app"
path = "src/main.slime"
TOML
    cat >"$dir/src/main.slime" <<'SLIME'
use ledger_math.{LineItem, total_cents}

@export("invoice_total")
pub fn invoice_total(amount: i32, fee: i32) -> i32 {
    let item = LineItem { amount, fee }
    total_cents(item)
}

pub fn main() -> i32 {
    invoice_total(100, 5)
}
SLIME
}

hash_file() {
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum "$1" | awk '{print $1}'
    else
        shasum -a 256 "$1" | awk '{print $1}'
    fi
}

# 1. Author three releases of an independent library package.
write_ledger_math ledger_math-1.0.0 1.0.0 'targets = ["native", "web"]' \
'@copy
pub struct LineItem { pub amount: i32, pub fee: i32 }
fn rounding_bonus() -> i32 { 0 }
pub fn total_cents(item: LineItem) -> i32 { item.amount + item.fee + rounding_bonus() }'

write_ledger_math ledger_math-1.1.0 1.1.0 'targets = ["native", "web"]' \
'@copy
pub struct LineItem { pub amount: i32, pub fee: i32 }
fn rounding_bonus() -> i32 { 5 }
pub fn total_cents(item: LineItem) -> i32 { item.amount + item.fee + rounding_bonus() }
pub fn rebate(item: LineItem) -> i32 { item.fee }'

# Breaking ABI layout (i32 -> i64), signature, and dropped web target.
write_ledger_math ledger_math-2.0.0 2.0.0 'targets = ["native"]' \
'@copy
pub struct LineItem { pub amount: i64, pub fee: i64 }
pub fn total_cents(item: LineItem, tax: i64) -> i64 { item.amount + item.fee + tax }'

# Also verify vendor rejects a package with an unpinned path dependency.
mkdir -p bad_path_dep/src
cat >bad_path_dep/slime.toml <<'TOML'
[package]
name = "bad_path_dep"
version = "0.1.0"
[dependencies]
ledger_math = { path = "../ledger_math-1.0.0" }
[lib]
path = "src/lib.slime"
TOML
printf 'pub fn ping() -> i32 { 1 }\n' >bad_path_dep/src/lib.slime

# 2. Create fresh second consumer project and vendor all three releases offline.
write_invoice_app invoice_app 1.0.0
if "$slime" vendor bad_path_dep --into invoice_app >path_dep.log 2>&1; then
    echo "FAIL: vendor accepted a package with an unpinned path dependency" >&2
    exit 1
fi
grep -F "pin \`ledger_math\` with a vendor version" path_dep.log >/dev/null

"$slime" vendor ledger_math-1.0.0 --into invoice_app
# Reinstalling identical bytes is idempotent.
"$slime" vendor ledger_math-1.0.0 --into invoice_app
# Installing different contents under the same version must fail loudly.
cp -R ledger_math-1.0.0 ledger_math-1.0.0-tampered
printf '\n// altered\n' >>ledger_math-1.0.0-tampered/src/lib.slime
if "$slime" vendor ledger_math-1.0.0-tampered --into invoice_app >same_ver.log 2>&1; then
    echo "FAIL: vendor overwrote an existing version with different contents" >&2
    exit 1
fi
grep -F "different sources" same_ver.log >/dev/null
"$slime" vendor ledger_math-1.1.0 --into invoice_app
"$slime" vendor ledger_math-2.0.0 --into invoice_app

# 3. Initial offline build (writes slime.lock) and preserve rollback snapshot.
"$slime" check invoice_app --offline
"$slime" build invoice_app --offline --target native --release --out out_v1
test "$(out_v1/invoice_app)" = 105
cp -R invoice_app rollback_v1

# 4. Reproducible locked offline rebuild from a relocated directory (native + web).
cp -R invoice_app relocated_v1
"$slime" build relocated_v1 --offline --locked --target native --release --out out_reloc_a
"$slime" build relocated_v1 --offline --locked --target native --release --out out_reloc_b
test "$(out_reloc_a/invoice_app)" = 105
test "$(out_reloc_b/invoice_app)" = 105
test "$(hash_file invoice_app/slime.lock)" = "$(hash_file relocated_v1/slime.lock)"
cp -R invoice_app relocated_web
rm -f relocated_web/slime.lock
"$slime" build relocated_web --offline --target web --release --out wasm_init
"$slime" build relocated_web --offline --locked --target web --release --out wasm_a
"$slime" build relocated_web --offline --locked --target web --release --out wasm_b
test "$(hash_file wasm_a/invoice_app.wasm)" = "$(hash_file wasm_b/invoice_app.wasm)"
# With a target-independent dependency graph the compiler emits one
# multi-target lock. Check both builds use it without changing the file.
grep -Fx 'targets = ["native", "web"]' relocated_v1/slime.lock >/dev/null
"$slime" build relocated_v1 --offline --locked --target web --release --out wasm_shared
test "$(hash_file wasm_a/invoice_app.wasm)" = "$(hash_file wasm_shared/invoice_app.wasm)"
test "$(hash_file invoice_app/slime.lock)" = "$(hash_file relocated_v1/slime.lock)"

# Force target-specific resolution with matching pins. This isolates
# the wrong-target error from a missing package or a changed version.
cp -R invoice_app target_specific
python3 - <<'PYTHON'
from pathlib import Path
path = Path("target_specific/slime.toml")
text = path.read_text()
deps = text[text.index("[dependencies]"):text.index("[[bin]]")]
scoped = "".join(deps.replace("[dependencies]", f"[target.{target}.dependencies]")
                 for target in ("native", "web"))
path.write_text(text.replace(deps, scoped))
PYTHON
"$slime" build target_specific --offline --target native --release --out native_specific
grep -Fx 'target = "native"' target_specific/slime.lock >/dev/null
native_lock=$(hash_file target_specific/slime.lock)
if "$slime" build target_specific --offline --locked --target web --release --out wasm_mismatch >target_mismatch.log 2>&1; then
    echo "FAIL: locked web build accepted a native lockfile" >&2
    exit 1
fi
grep -F E0221 target_mismatch.log >/dev/null
grep -F "lockfile target mismatch" target_mismatch.log >/dev/null
test "$native_lock" = "$(hash_file target_specific/slime.lock)"
"$slime" build target_specific --offline --target web --release --out wasm_specific
grep -Fx 'target = "web"' target_specific/slime.lock >/dev/null
"$slime" build target_specific --offline --locked --target web --release --out wasm_specific_locked
test "$(hash_file wasm_specific/invoice_app.wasm)" = "$(hash_file wasm_specific_locked/invoice_app.wasm)"

# 5. Compatible upgrade check (read-only: manifest & lockfile unchanged).
manifest_before=$(hash_file invoice_app/slime.toml)
lock_before=$(hash_file invoice_app/slime.lock)
"$slime" upgrade-diff ledger_math-1.0.0 ledger_math-1.1.0 --consumer invoice_app --repin --json >up_ok.json
test "$(hash_file invoice_app/slime.toml)" = "$manifest_before"
test "$(hash_file invoice_app/slime.lock)" = "$lock_before"
python3 - <<'PY'
import json
r = json.load(open("up_ok.json"))
assert r["name"] == "ledger_math" and r["from"] == "1.0.0" and r["to"] == "1.1.0"
assert r["breaking"] is False, r
assert all(not c["errors"] for c in r["consumers"]), r
PY

# Update vendor pin to 1.1.0; stale lockfile must fail until regenerated.
write_invoice_app invoice_app 1.1.0
if "$slime" check invoice_app --offline --locked >stale_lock.log 2>&1; then
    echo "FAIL: stale lockfile passed --locked" >&2
    exit 1
fi
grep -F E0221 stale_lock.log >/dev/null
"$slime" build invoice_app --offline --target native --release --out out_v11
test "$(out_v11/invoice_app)" = 110
"$slime" check invoice_app --offline --locked

# 6. Downgrade comparison & rollback to saved 1.0.0 project + lockfile.
code=0
"$slime" upgrade-diff ledger_math-1.1.0 ledger_math-1.0.0 --consumer invoice_app --repin --json >downgrade.json || code=$?
test "$code" = 3
python3 - <<'PY'
import json
r = json.load(open("downgrade.json"))
assert r["breaking"] is True and any(c["item"] == "rebate" for c in r["changes"]), r
PY
"$slime" build rollback_v1 --offline --locked --target native --release --out out_rollback
test "$(out_rollback/invoice_app)" = 105

# 7. Missing cached dependency fails loudly naming the package.
cp -R rollback_v1 missing_cache
rm -rf missing_cache/.slime/vendor/ledger_math/1.0.0
if "$slime" check missing_cache --offline --locked >missing.log 2>&1; then
    echo "FAIL: missing cached dependency succeeded" >&2
    exit 1
fi
grep -F ledger_math missing.log >/dev/null

# 8. Tampered cached dependency fails loudly on digest verification.
cp -R invoice_app tampered_cache
printf '\n// tampered\n' >>tampered_cache/.slime/vendor/ledger_math/1.1.0/src/lib.slime
if "$slime" check tampered_cache --offline --locked >tampered.log 2>&1; then
    echo "FAIL: tampered cached dependency succeeded" >&2
    exit 1
fi
grep -Ei 'digest|hash|E0221' tampered.log >/dev/null

# 9. Incompatible ABI & dropped target diagnostic (exits 3, catches ABI layout + E0214 + E0309).
code=0
"$slime" upgrade-diff ledger_math-1.0.0 ledger_math-2.0.0 --consumer rollback_v1 --repin --json >up_break.json || code=$?
test "$code" = 3
python3 - <<'PY'
import json
r = json.load(open("up_break.json"))
assert r["breaking"] is True, r
aspects = {c["aspect"] for c in r["changes"] if c["breaking"]}
assert {"ABI layout", "signature", "target"} <= aspects, aspects
errs = "\n".join(e for c in r["consumers"] for e in c["errors"])
assert "E0214" in errs, errs
assert "E0309" in errs, errs
PY

# Verify rollback_v1 lockfile and manifest remained untouched throughout.
test "$(hash_file rollback_v1/slime.toml)" = "$manifest_before"
test "$(hash_file rollback_v1/slime.lock)" = "$lock_before"
echo "Second-project offline vendoring, upgrade, downgrade, rollback, reproducible rebuild, tamper, missing-cache, and incompatible-ABI checks passed"
