#!/usr/bin/env bash
# Build the E08 kernel suite and Metal/CPU harness. Requires Clang, Metal and
# Python 3 (macOS ARM64 host for the GPU path; CPU objects are portable C11).
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
out="${1:-$here/build}"
mkdir -p "$out"
cc="${CC:-$(command -v clang || command -v cc)}"

python3 "$here/gen_kernels.py" --out "$out"

c_common=(-std=c11 -Wall -Wextra -Werror -ffp-contract=off -fno-fast-math)
if "$cc" --version 2>/dev/null | grep -qi clang; then
    no_vec=(-O2 -fno-vectorize -fno-slp-vectorize)
    yes_vec=(-O3 -fvectorize -fslp-vectorize)
else
    no_vec=(-O2 -fno-tree-vectorize -fno-tree-slp-vectorize)
    yes_vec=(-O3 -ftree-vectorize -ftree-slp-vectorize)
fi
"$cc" "${c_common[@]}" "${no_vec[@]}" -DE08_PREFIX=scalar_ \
    -c "$out/kernels.c" -o "$out/scalar.o"
"$cc" "${c_common[@]}" "${yes_vec[@]}" -DE08_PREFIX=simd_ \
    -c "$out/kernels.c" -o "$out/simd.o"
"$cc" "${c_common[@]}" "${yes_vec[@]}" -DE08_PREFIX=simd_ -DE08_MUTANT \
    -c "$out/kernels.c" -o "$out/simd_mutant.o"

if [ "$(uname -s)" = "Darwin" ] && [ "${E08_CPU_ONLY:-0}" != "1" ]; then
    objc_common=(-fobjc-arc -O2 -Wall -Wextra -Werror -ffp-contract=off -fno-fast-math -I"$out")
    "$cc" "${objc_common[@]}" -c "$here/harness.m" -o "$out/harness.o"

    "$cc" "$out/harness.o" "$out/scalar.o" "$out/simd.o" \
        -framework Foundation -framework Metal -lpthread -o "$out/e08_bench"
    "$cc" "$out/harness.o" "$out/scalar.o" "$out/simd_mutant.o" \
        -framework Foundation -framework Metal -lpthread -o "$out/e08_bench_mutant"
    echo "built e08_bench and e08_bench_mutant (Metal+CPU) with $($cc --version | head -1)"
else
    "$cc" "${c_common[@]}" -O2 -I"$out" -c "$here/harness_cpu.c" -o "$out/harness.o"
    "$cc" "$out/harness.o" "$out/scalar.o" "$out/simd.o" -pthread -o "$out/e08_bench"
    "$cc" "$out/harness.o" "$out/scalar.o" "$out/simd_mutant.o" -pthread -o "$out/e08_bench_mutant"
    echo "built e08_bench and e08_bench_mutant (portable CPU-only) with $($cc --version | head -1)"
fi
