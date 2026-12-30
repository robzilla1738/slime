#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/../.."
out=${OUT:-target/slimejq}
mkdir -p "$out"
case $(uname -s) in
    Linux) os=linux ;;
    Darwin) os=darwin ;;
    *) echo "slimejq requires Linux or macOS" >&2; exit 1 ;;
esac
cat apps/slimejq/{native,"$os",numbers,query,json,render,main}.slime > "$out/slimejq.slime"
"${SLIME:-target/release/slime}" build "$out/slimejq.slime" --target native --release \
    --opt speed --target-cpu "${CPU:-native}" -o "$out/bin" "$@"
