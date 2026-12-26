#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/../.."
out=${OUT:-target/slimejq}
mkdir -p "$out"
cat apps/slimejq/{native,numbers,query,json,render,main}.slime > "$out/slimejq.slime"
"${SLIME:-target/release/slime}" build "$out/slimejq.slime" --target native --release \
    --opt speed --target-cpu "${CPU:-native}" -o "$out/bin" "$@"
