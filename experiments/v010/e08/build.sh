#!/usr/bin/env bash
# Build the E08 kernel suite and Metal/CPU harness. Requires Clang, Metal and
# Python 3 (macOS ARM64 host for the GPU path; CPU objects are portable C11).
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
out="${1:-$here/build}"
mkdir -p "$out"
cc="${CC:-clang}"

python3 "$here/gen_kernels.py" --out "$out"

c_common=(-std=c11 -Wall -Wextra -Werror -ffp-contract=off -fno-fast-math)
"$cc" "${c_common[@]}" -O2 -fno-vectorize -fno-slp-vectorize -DE08_PREFIX=scalar_ \
    -c "$out/kernels.c" -o "$out/scalar.o"
"$cc" "${c_common[@]}" -O3 -fvectorize -fslp-vectorize -DE08_PREFIX=simd_ \
    -c "$out/kernels.c" -o "$out/simd.o"
"$cc" "${c_common[@]}" -O3 -fvectorize -fslp-vectorize -DE08_PREFIX=simd_ -DE08_MUTANT \
    -c "$out/kernels.c" -o "$out/simd_mutant.o"

objc_common=(-fobjc-arc -O2 -Wall -Wextra -Werror -ffp-contract=off -fno-fast-math -I"$out")
"$cc" "${objc_common[@]}" -c "$here/harness.m" -o "$out/harness.o"

"$cc" "$out/harness.o" "$out/scalar.o" "$out/simd.o" \
    -framework Foundation -framework Metal -lpthread -o "$out/e08_bench"
"$cc" "$out/harness.o" "$out/scalar.o" "$out/simd_mutant.o" \
    -framework Foundation -framework Metal -lpthread -o "$out/e08_bench_mutant"

echo "built e08_bench and e08_bench_mutant with $($cc --version | head -1)"
