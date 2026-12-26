#!/usr/bin/env bash
# Slime paints a sheet per time of day. Export its layers losslessly for the browser.
set -euo pipefail
cd "$(dirname "$0")/.."
export PATH="/opt/homebrew/opt/llvm/bin:$PATH"
out=target/slime-valley
mkdir -p "$out"
"${SLIME:-./target/release/slime}" build site/art/valley.slime --target native --release --out "$out"
"$out/valley" | ffmpeg -v error -f image2pipe -vcodec ppm -i - \
    -vf 'format=rgba,colorkey=0xff00ff:0.01:0.0' -frames:v 1 -y "$out/layers.png"
for phase in day night; do
    offset=0
    if [[ "$phase" == night ]]; then offset=1000; fi
    cwebp -quiet -lossless -crop 0 "$offset" 800 250 "$out/layers.png" -o "site/art/clouds-$phase.webp"
    cwebp -quiet -lossless -crop 0 "$((offset+250))" 800 250 "$out/layers.png" -o "site/art/lake-$phase.webp"
    cwebp -quiet -lossless -crop 0 "$((offset+500))" 800 160 "$out/layers.png" -o "site/art/forest-$phase.webp"
    cwebp -quiet -lossless -crop 0 "$((offset+660))" 400 340 "$out/layers.png" -o "site/art/isle-$phase.webp"
done
