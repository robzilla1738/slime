#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
out=${1:?provide output directory}
compiler=${SLIME:-./target/debug/slime}
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
mkdir -p "$out"
for app in asteroids synth; do
  "$compiler" build "apps/slime_$app/main.slime" --release --target web --out "$tmp/$app"
  cp "$tmp/$app/main.wasm" "$out/$app.wasm"
done
mkdir "$tmp/order_policy"
cp -R packages/order_policy/{src,slime.toml} "$tmp/order_policy/"
for lib in apps/slime_physics_widget/lib.slime "$tmp/order_policy"; do
  "$compiler" build "$lib" --lib --release --target web --out "$tmp/lib"
done
cp "$tmp/lib/lib.wasm" "$out/physics.wasm"
cp "$tmp/lib/order_policy.wasm" demos/{index.html,play.js} "$out/"
node demos/check.mjs "$out"
