#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/../../.." && pwd)"
WORK="${F03_WORK:-$ROOT/target/f03-rust-swap}"
SLIME_BIN="${SLIME_BIN:-$ROOT/target/release/slime}"
rm -rf "$WORK"
mkdir -p "$WORK/gen" "$WORK/host/src"

"$SLIME_BIN" build "$ROOT/packages/dispatch_live" --offline --lib --target rust --release --out "$WORK/gen"

# Discover emitted Cargo package directory (contains Cargo.toml).
CARGO_TOML="$(find "$WORK/gen" -maxdepth 2 -name Cargo.toml | head -n 1)"
if [[ -z "$CARGO_TOML" ]]; then
  echo "error: slime build --target rust did not emit Cargo.toml under $WORK/gen" >&2
  exit 1
fi
PKG_DIR="$(dirname "$CARGO_TOML")"
PKG_NAME="$(python3 -c 'import re,sys; t=open(sys.argv[1]).read(); print(re.search(r"name\s*=\s*\"([^\"]+)\"", t).group(1))' "$CARGO_TOML")"
RUST_IDENT="${PKG_NAME//-/_}"

sed "s/dispatch_live_rs/$RUST_IDENT/g" "$ROOT/bench/v010/f03/rust_host_main.rs" > "$WORK/host/src/main.rs"
cat > "$WORK/host/Cargo.toml" <<EOF
[workspace]

[package]
name = "f03_host_swap"
version = "0.1.0"
edition = "2021"

[dependencies]
$PKG_NAME = { path = "$PKG_DIR" }
EOF

cargo run --offline --release --manifest-path "$WORK/host/Cargo.toml"
