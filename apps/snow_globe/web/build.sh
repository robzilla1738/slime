#!/bin/sh
# Compile the globe and put it, whole, into one page: web/dist/index.html
set -e
cd "$(dirname "$0")"
SLIME=${SLIME:-../../../target/release/slime}
mkdir -p dist
"$SLIME" build ../globe --lib --target web ${DEBUG:---release} --host-allocator --out dist
node bundle.mjs
