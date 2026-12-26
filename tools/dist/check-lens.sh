#!/usr/bin/env bash
# Compare all three clients with the public contract before shipping the SDK.
set -euo pipefail
cd "$(dirname "$0")/../.."
export SLIME="${SLIME:-$PWD/target/release/slime}"
export TSC="${TSC:-$PWD/apps/lens/web/node_modules/.bin/tsc}"
mkdir -p target
report="$(mktemp "$PWD/target/lens-control.XXXXXXXX")"
node bench/v03/w8/public.mjs control > "$report"
node bench/v03/w8/test_public.mjs "$report" --mutations
node tools/dist/test-lens.mjs
cat "$report"
