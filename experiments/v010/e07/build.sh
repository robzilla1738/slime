#!/usr/bin/env bash
# Build the E07 scalar reference, packed NEON kernel, and mutant control.
# No dependencies beyond Clang and libc.
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
out="${1:-$here/build}"
mkdir -p "$out"
cc="${CC:-clang}"
cflags=(-std=c11 -O2 -Wall -Wextra -Werror -ffp-contract=off -fno-fast-math)

"$cc" "${cflags[@]}" -c "$here/scalar.c" -o "$out/scalar.o"
"$cc" "${cflags[@]}" -c "$here/packed.c" -o "$out/packed.o"
"$cc" "${cflags[@]}" -c "$here/main.c" -o "$out/main.o"
"$cc" "$out/main.o" "$out/scalar.o" "$out/packed.o" -o "$out/e07_bench" -lm

"$cc" "${cflags[@]}" -DE07_MUTANT_FMA -c "$here/packed.c" -o "$out/packed_mutant.o"
"$cc" "$out/main.o" "$out/scalar.o" "$out/packed_mutant.o" -o "$out/e07_bench_mutant" -lm

"$cc" "${cflags[@]}" -DE07_STATS -c "$here/packed.c" -o "$out/packed_stats.o"
"$cc" "${cflags[@]}" -DE07_STATS -c "$here/main.c" -o "$out/main_stats.o"
"$cc" "$out/main_stats.o" "$out/scalar.o" "$out/packed_stats.o" -o "$out/e07_stats" -lm

# Supplementary pure-scalar baseline with compiler auto-vectorization disabled.
"$cc" "${cflags[@]}" -fno-vectorize -fno-slp-vectorize -c "$here/scalar.c" -o "$out/scalar_novec.o"
"$cc" "$out/main.o" "$out/scalar_novec.o" "$out/packed.o" -o "$out/e07_bench_novec" -lm

echo "built $out/e07_bench, e07_bench_mutant, e07_stats, e07_bench_novec with $($cc --version | head -1)"
