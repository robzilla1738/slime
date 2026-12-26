#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/../.."
out=${OUT:-target/slimecsv}
mkdir -p "$out"
cat apps/slimecsv/{native,output,aggregate,scan,main}.slime > "$out/slimecsv.slime"
"${SLIME:-target/release/slime}" build "$out/slimecsv.slime" --target native --release \
    --opt speed --target-cpu "${CPU:-native}" -o "$out/bin" "$@"
