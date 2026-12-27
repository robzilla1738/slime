#!/usr/bin/env bash
# Exercise the installed resources only. No repository, Rust or GPU required.
set -euo pipefail
bin="${1:?absolute path to installed CLI}"
[[ "$bin" = /* && -x "$bin" ]]
export PATH="$(dirname "$bin"):$PATH" SLIME_BIN="$bin"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
cd "$work"
# Refuse a hidden dependency on a previously populated Cargo cache.
mkdir guard
printf '#!/bin/sh\necho "installed CLI called Cargo" >&2\nexit 99\n' > guard/cargo
chmod +x guard/cargo
export PATH="$work/guard:$PATH"
"$bin" new routing --template dispatch
cd routing
bash apps/dispatch/compute/build.sh
node apps/dispatch/bundle.mjs
test -s target/dispatch/index.html
python3 -B apps/dispatch/replay/reproduce.py --slime "$bin"
echo "ISOLATED_DISPATCH: PASS"
