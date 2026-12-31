#!/usr/bin/env bash
# Run on the Linux x86-64 installer host with the pinned Rust and LLVM tools.
set -euo pipefail
cd "$(dirname "$0")/../../.."
work="$(mktemp -d "${TMPDIR:-/tmp}/slime-layout.XXXXXXXX")"
trap 'rm -rf "$work"' EXIT
mkdir -p "$work/tools/dist" "$work/crates/slime-cli/src"
cp tools/dist/{build-compiler.sh,compiler_path.py,stage-compiler.sh,pack_archive.py} "$work/tools/dist/"
cd "$work"
cat > Cargo.toml <<'EOF'
[workspace]
members = ["crates/slime-cli"]
resolver = "2"
EOF
cat > crates/slime-cli/Cargo.toml <<'EOF'
[package]
name = "slime-cli"
edition = "2021"
version = "0.0.0"
[[bin]]
name = "slime"
path = "src/main.rs"
EOF
cat > identity.c <<'EOF'
int first(int value) { return value + 17; }
int second(int value) { return value + 17; }
EOF
cat > crates/slime-cli/src/main.rs <<'EOF'
extern "C" {
    fn first(value: i32) -> i32;
    fn second(value: i32) -> i32;
}
fn main() {
    let a = std::hint::black_box(first as unsafe extern "C" fn(i32) -> i32);
    let b = std::hint::black_box(second as unsafe extern "C" fn(i32) -> i32);
    assert!(!std::ptr::fn_addr_eq(a, b));
    assert_eq!(unsafe { (a(2), b(5)) }, (19, 22));
}
EOF
clang -O2 -ffunction-sections -faddrsig -c identity.c -o identity.o
export CARGO_NET_OFFLINE=true
cargo generate-lockfile
export RUSTFLAGS="-Clink-arg=$work/identity.o"
for pass in 1 2; do
  export CARGO_TARGET_DIR="$work/build $pass"
  compiler="$(bash tools/dist/build-compiler.sh standard linux-x86_64)"
  test "$compiler" = "$CARGO_TARGET_DIR/release/slime"
  "$compiler"
  nm -g --defined-only "$compiler" > "$pass.nm"
  for symbol in first second; do
    grep -Eq " T ${symbol}$" "$pass.nm"
  done
  root="$work/$pass/fixture"
  mkdir -p "$root/bin"
  bash tools/dist/stage-compiler.sh "$compiler" "$root" "$work/$pass" 0
  "$root/bin/slime"
  (cd "$pass/symbols" && sha256sum -c fixture.tar.gz.sha256)
  readelf -SW "$root/bin/slime" > "$pass.sections"
  grep -Fq ' .gnu_debuglink ' "$pass.sections"
done
cmp 1/fixture/bin/slime 2/fixture/bin/slime
cmp 1/symbols/fixture.tar.gz 2/symbols/fixture.tar.gz
