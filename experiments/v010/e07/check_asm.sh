#!/usr/bin/env bash
# Check the built objects: the normal packed kernel uses 4-lane NEON
# arithmetic and no fused multiply-add; the mutant uses vfma.
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
out="${1:-$here/build}"
objdump="${OBJDUMP:-llvm-objdump}"
for bin in "$objdump" clang; do
    command -v "$bin" >/dev/null || { echo "missing $bin" >&2; exit 2; }
done

packed="$("$objdump" -d "$out/packed.o")"
for op in fadd.4s fmul.4s fdiv.4s fsqrt.4s; do
    if ! grep -q "$op" <<<"$packed"; then
        echo "FAIL: packed.o missing $op" >&2
        exit 1
    fi
done
if grep -Eq 'fmla\.4s|fmls\.4s' <<<"$packed"; then
    echo "FAIL: normal packed.o contains fused multiply-add" >&2
    exit 1
fi
mutant="$("$objdump" -d "$out/packed_mutant.o")"
if ! grep -Eq 'fmla\.4s|fmls\.4s' <<<"$mutant"; then
    echo "FAIL: mutant packed_mutant.o has no fused multiply-add" >&2
    exit 1
fi
scalar="$("$objdump" -d "$out/scalar.o")"
if grep -q 'fmla\|fmadd\|fmsub\|fmuladd' <<<"$scalar"; then
    echo "FAIL: scalar.o contains fused multiply-add" >&2
    exit 1
fi
echo "ASM CHECK PASSED: packed uses .4s NEON add/mul/div/sqrt with no FMA; mutant has FMA; scalar has no FMA"
