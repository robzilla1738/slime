#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/../.."
out=${OUT:-target/slimecsv}
mkdir -p "$out"
case $(uname -s) in
    Linux) os=linux ;;
    Darwin) os=darwin ;;
    *) echo "slimecsv requires Linux or macOS" >&2; exit 1 ;;
esac
cat apps/slimecsv/{native,"$os",output,aggregate,scan,main}.slime > "$out/slimecsv.slime"
"${SLIME:-target/release/slime}" build "$out/slimecsv.slime" --target native --release \
    --opt speed --target-cpu "${CPU:-native}" -o "$out/bin" "$@"
