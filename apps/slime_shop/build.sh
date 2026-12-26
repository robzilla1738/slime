#!/usr/bin/env bash
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
out="${1:-$here/../../target/shop}"
mkdir -p "$out"
"${SLIME_BIN:-$here/../../target/release/slime}" build "$here" --target c --lib --release --out "$out"
case "$(uname -s)" in
  Darwin) flags=(-dynamiclib) ;;
  Linux) flags=(-shared -Wl,-z,defs) ;;
  *) echo "Shop's native adapter currently supports macOS and Linux" >&2; exit 1 ;;
esac
"${CC:-cc}" "${flags[@]}" "$out/libslime_shop.o" -o "$out/shop.so"
# Link an ordinary v0.5 C caller against the new native library.
"${CC:-cc}" -std=c11 -Wall -Werror -I "$out" "$here/tests/v05_caller.c" \
  "$out/libslime_shop.a" -o "$out/v05_caller"
"$out/v05_caller"
