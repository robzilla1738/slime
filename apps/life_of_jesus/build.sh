#!/bin/sh
set -eu
cd "$(dirname "$0")"
SLIME=${SLIME:-../../target/release/slime}
export PATH="/opt/homebrew/opt/llvm/bin:/opt/homebrew/opt/lld/bin:$PATH"
mkdir -p ../../target/life-web ../../dist/life-of-jesus
for part in globe story; do
    "$SLIME" build "$part" --lib --target web --release --host-allocator --offline --out ../../target/life-web
done
node web/bundle.mjs
