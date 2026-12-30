#!/usr/bin/env bash
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
root="$(cd "$here/../../../.." && pwd)"
out="${1:-$root/target/dispatch-live/web}"
mkdir -p "$out"
"${SLIME_BIN:-$root/target/release/slime}" build "$root/packages/dispatch_live" --lib --target web --release --out "$out"
