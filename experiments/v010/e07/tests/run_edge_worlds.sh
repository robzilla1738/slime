#!/usr/bin/env bash
# Reviewer edge-world regression checks for E07.
# Builds the experiment objects, runs edge_worlds.c bit-exact against the normal
# packed kernel, and confirms the FMA mutant still fails the same check.
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
exp="$(cd "$here/.." && pwd)"
build="${1:-$exp/build}"
cc="${CC:-clang}"
cflags=(-std=c11 -O2 -Wall -Wextra -Werror -ffp-contract=off -fno-fast-math -I"$exp")

"$exp/build.sh" "$build" >/dev/null
"$cc" "${cflags[@]}" -c "$here/edge_worlds.c" -o "$build/edge_worlds.o"
"$cc" "$build/edge_worlds.o" "$build/scalar.o" "$build/packed.o" -o "$build/edge_worlds" -lm
"$build/edge_worlds"

"$cc" "$build/edge_worlds.o" "$build/scalar.o" "$build/packed_mutant.o" -o "$build/edge_worlds_mutant" -lm
if "$build/edge_worlds_mutant" >"$build/edge_worlds_mutant.out" 2>&1; then
    echo "FAIL: mutant passed the edge-world bit-exact check" >&2
    exit 1
fi
echo "MUTANT CONTROL PASSED: edge-world FMA mutant detected"
