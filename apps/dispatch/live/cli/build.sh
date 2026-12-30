#!/usr/bin/env bash
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
root="$(cd "$here/../../../.." && pwd)"
out="${1:-$root/target/dispatch-live}"
mkdir -p "$out"
"${SLIME_BIN:-$root/target/release/slime}" build "$here" --backend native --release --no-strip -o "$out"
