#!/usr/bin/env bash
set -euo pipefail

# Reproducible X10 multi-host demo runner:
#   1. Checks and tests `apps/plugin_editor_demo/policy` offline via `slime`.
#   2. Builds the SAME policy package for C (`--target c`), Rust (`--target rust`),
#      and JS/Browser Wasm (`--target web`).
#   3. Compiles `native_plugin_lib.c` as a separate shared library (no cross-TU inlining),
#      computes its SHA-256, and runs `c_policy_host.c` against the real Slime C output
#      plus honest CLOCK_MONOTONIC native plugin call timing.
#   4. Builds and runs a `#![forbid(unsafe_code)]` Rust consumer against the generated
#      Rust cartridge.
#   5. Runs `verify_wasm_policy.mjs` offline against the real Slime Wasm output.
#
# Usage: SLIME_BIN=/path/to/slime bash apps/plugin_editor_demo/run_demo.sh

DEMO_DIR="$(cd "$(dirname "$0")" && pwd)"
SLIME_BIN="${SLIME_BIN:-slime}"
OUT_DIR="$(mktemp -d "${TMPDIR:-/tmp}/slime_x10_demo.XXXXXX")"
trap 'rm -rf "$OUT_DIR"' EXIT

cp -R "$DEMO_DIR/policy" "$OUT_DIR/policy"

"$SLIME_BIN" check --offline "$OUT_DIR/policy"
"$SLIME_BIN" test "$OUT_DIR/policy"

"$SLIME_BIN" build "$OUT_DIR/policy" --lib --target c --release --out "$OUT_DIR/c_cart"
"$SLIME_BIN" build "$OUT_DIR/policy" --lib --target rust --release --out "$OUT_DIR/rs_cart"
"$SLIME_BIN" build "$OUT_DIR/policy" --lib --target web --release --out "$OUT_DIR/web_cart"

# Build separate native plugin shared library so the host cannot inline it.
case "$(uname -s)" in
  Darwin)
    NATIVE_LIB="$OUT_DIR/libx10_native_plugin.dylib"
    clang -std=c11 -O3 -dynamiclib -o "$NATIVE_LIB" "$DEMO_DIR/native_bench/native_plugin_lib.c"
    SHA256="$(shasum -a 256 "$NATIVE_LIB" | awk '{print $1}')"
    ;;
  *)
    NATIVE_LIB="$OUT_DIR/libx10_native_plugin.so"
    cc -std=c11 -O3 -shared -fPIC -o "$NATIVE_LIB" "$DEMO_DIR/native_bench/native_plugin_lib.c"
    SHA256="$(sha256sum "$NATIVE_LIB" | awk '{print $1}')"
    ;;
esac

# Build and run the C host against Slime's generated C cartridge + native plugin.
C_LIB_OBJ="$(find "$OUT_DIR/c_cart" -maxdepth 1 \( -name '*.a' -o -name '*.o' \) | head -n 1)"
if [[ -z "$C_LIB_OBJ" ]]; then
  echo "missing compiled C library artifact in $OUT_DIR/c_cart" >&2
  exit 1
fi
cc -std=c11 -O3 -Wall -Wextra -Werror \
  -I"$OUT_DIR/c_cart" \
  "$DEMO_DIR/native_bench/c_policy_host.c" \
  "$C_LIB_OBJ" \
  -ldl -lm \
  -o "$OUT_DIR/c_policy_host"
C_JSON="$("$OUT_DIR/c_policy_host" "$NATIVE_LIB" "$SHA256")"
echo "$C_JSON"

# Build and run offline `#![forbid(unsafe_code)]` Rust consumer.
mkdir -p "$OUT_DIR/rs_consumer/src"
cat > "$OUT_DIR/rs_consumer/Cargo.toml" <<EOF
[package]
name = "x10_rs_consumer"
version = "0.1.0"
edition = "2021"

[dependencies]
editor_policy = { path = "$OUT_DIR/rs_cart" }
EOF
cat > "$OUT_DIR/rs_consumer/src/main.rs" <<'EOF'
#![forbid(unsafe_code)]
use editor_policy::{evaluate_policy, policy_checksum, PolicyError};

fn main() {
    let sample = b"fn a() {\n\tlet x = (1 + 2 \n}\n";
    let r1 = evaluate_policy(sample, 10).expect("sample policy ok");
    assert_eq!(r1.lines, 3);
    assert_eq!(r1.trailing_ws, 1);
    assert_eq!(r1.over_limit, 1);
    assert_eq!(r1.bad_tabs, 1);
    assert_eq!(r1.balance_err, 1);
    assert_eq!(r1.score, 47);

    let clean = b"hello";
    let r2 = evaluate_policy(clean, 80).expect("clean policy ok");
    assert_eq!(r2.lines, 1);
    assert_eq!(r2.score, 10);
    let csum = policy_checksum(clean);
    assert_eq!(csum, 0x4f9f2cab);

    assert_eq!(evaluate_policy(&[], 10), Err(PolicyError::EmptyInput));
    assert_eq!(evaluate_policy(clean, 0), Err(PolicyError::LimitTooSmall));
    println!(
        "{{\"host\":\"rust\",\"sample\":{{\"score\":{},\"lines\":{},\"trailing_ws\":{},\"over_limit\":{},\"bad_tabs\":{},\"balance_err\":{}}},\"clean_score\":{},\"clean_checksum\":\"0x{:08x}\",\"empty_err\":true,\"limit_err\":true}}",
        r1.score, r1.lines, r1.trailing_ws, r1.over_limit, r1.bad_tabs, r1.balance_err, r2.score, csum
    );
}
EOF
RS_JSON="$(CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-2}" cargo run --quiet --release --offline --manifest-path "$OUT_DIR/rs_consumer/Cargo.toml")"
echo "$RS_JSON"

# Run offline JS/Wasm verifier + 10-plugin sandbox check.
JS_JSON="$(node "$DEMO_DIR/web_host/verify_wasm_policy.mjs" "$OUT_DIR/web_cart")"
echo "$JS_JSON"

# Verify identical policy outputs across C, Rust, and JS/Wasm.
python3 - "$C_JSON" "$RS_JSON" "$JS_JSON" <<'PY'
import json, sys
c, rs, js = (json.loads(x) for x in sys.argv[1:4])
for field in ("sample", "clean_score", "clean_checksum", "empty_err", "limit_err"):
    assert c[field] == rs[field] == js[field], f"parity mismatch on {field}: c={c[field]} rs={rs[field]} js={js[field]}"
assert js["benign_plugins"] == 7 and js["hostile_blocked"] == 3
print("X10_CROSS_HOST_PARITY_OK")
PY
