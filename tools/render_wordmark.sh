#!/usr/bin/env bash
# Slime produces the RGB pixels. ffmpeg and cwebp only package the renders.
set -euo pipefail
cd "$(dirname "$0")/.."
export PATH="/opt/homebrew/opt/llvm/bin:$PATH"
out=target/slime-home
mkdir -p "$out"
"${SLIME:-./target/release/slime}" build site/art/render.slime --target native --release --out "$out"
"$out/render" | ffmpeg -v error -f image2pipe -vcodec ppm -i - -frames:v 1 -y "$out/atlas.png"
ffmpeg -v error -i "$out/atlas.png" -vf crop=4000:1600:0:0 -frames:v 1 -y "$out/slime.png"
cwebp -quiet -sharp_yuv -q 94 -resize 2400 960 "$out/slime.png" -o site/art/slime.webp
cwebp -quiet -sharp_yuv -q 92 -crop 0 1600 4000 800 -resize 1600 320 "$out/atlas.png" -o site/art/drops.webp
