#!/usr/bin/env bash
# Build from an unpacked SDK or a checkout. Run from any working directory.
set -euo pipefail
cd "$(dirname "$0")/../.."
if [[ -z "${SLIME_BIN:-}" ]]; then
    if [[ -x ../../bin/slime && ! -f Cargo.toml ]]; then
        SLIME_BIN="$(cd ../../bin && pwd)/slime"
    elif [[ -x target/release/slime ]]; then
        SLIME_BIN="$PWD/target/release/slime"
    else
        SLIME_BIN="$(command -v slime)" || { echo 'Build slime-cli or set SLIME_BIN.' >&2; exit 1; }
    fi
fi
export SLIME_BIN
bash apps/dispatch/server/build.sh
bash apps/dispatch/compute/build.sh
node apps/dispatch/bundle.mjs
exec node apps/dispatch/run.mjs "$@"
