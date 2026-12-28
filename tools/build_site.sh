#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")/.."
export PATH="/opt/homebrew/opt/rustup/bin:/opt/homebrew/opt/llvm/bin:/opt/homebrew/opt/lld/bin:$PATH"
out=dist/site

if [[ $# -gt 1 || ( $# -eq 1 && "$1" != --home-only ) ]]; then
  echo "Usage: bash tools/build_site.sh [--home-only]" >&2
  exit 2
fi

if [[ -z "${SLIME:-}" ]]; then
  cargo build --locked --release -p slime-cli
  export SLIME="$PWD/target/release/slime"
fi

if [[ $# -eq 0 ]]; then
  bash tools/build_playground.sh "$out" playground.html
  SLIME_BIN="$SLIME" node apps/fluid/build.mjs target/site/fluid
  cp target/site/fluid/index.html "$out/demos/undertow.html"
  SLIME_BIN="$SLIME" sh apps/dispatch/compute/build.sh
  DISPATCH_OUT="$PWD/target/site/dispatch" node apps/dispatch/bundle.mjs "${DISPATCH_PROOF:-}"
  cp target/site/dispatch/index.html "$out/demos/dispatch.html"
fi

mkdir -p "$out/art"
cp site/art/{slime.jpg,apex.webp,studio.webp,undertow.webp} "$out/art/"
for source in site/*.slime; do
  cp "$source" "$out/${source##*/}.txt"
done
"$SLIME" run site > "$out/index.html"
