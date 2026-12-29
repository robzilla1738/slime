#!/usr/bin/env bash
# Reproduce every E07 check and measurement and write raw outputs to RESULTS.
# Usage: experiments/v010/e07/run_experiment.sh RESULTS_DIR
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
if [ "$#" -ne 1 ]; then
    echo "usage: $0 RESULTS_DIR" >&2
    exit 2
fi
results="$1"
mkdir -p "$results"
build="$here/build"

"$here/build.sh" "$build" | tee "$results/build.txt"
"$here/check_asm.sh" "$build" | tee -a "$results/build.txt"

{
    echo "git_head=$(git -C "$here" rev-parse HEAD 2>/dev/null || echo unknown)"
    echo "git_status_porcelain:"
    git -C "$here" status --porcelain 2>/dev/null || true
    echo "platform=$(uname -srm)"
    echo "cpu=$(sysctl -n machdep.cpu.brand_string 2>/dev/null || echo unknown)"
    echo "ncpu=$(sysctl -n hw.ncpu 2>/dev/null || echo unknown)"
    echo "source_sha256:"
    (cd "$here" && shasum -a 256 world.h scalar.c packed.c main.c build.sh check_asm.sh run_experiment.sh)
} >"$results/machine.txt"

# Controls and bit-exact verification.
"$build/e07_bench" --verify-only --layout sorted >"$results/verify_sorted.txt"
"$build/e07_bench" --verify-only --layout interleaved >"$results/verify_interleaved.txt"
"$build/e07_bench_mutant" --mutant-expect-fail --layout sorted >"$results/mutant.txt" 2>"$results/mutant.stderr.txt"
"$build/e07_stats" --verify-only --layout sorted >"$results/stats_sorted.txt"
"$build/e07_stats" --verify-only --layout interleaved >"$results/stats_interleaved.txt"

# Alternating paired CPU-time trials: 60 trials, 5 warmup pairs each.
for spec in \
    "bench_sorted:e07_bench:sorted" \
    "bench_interleaved:e07_bench:interleaved" \
    "bench_novec_sorted:e07_bench_novec:sorted" \
    "bench_novec_interleaved:e07_bench_novec:interleaved"; do
    name="${spec%%:*}"
    rest="${spec#*:}"
    bin="${rest%%:*}"
    layout="${rest#*:}"
    "$build/$bin" --layout "$layout" --trials 60 --warmup 5 --csv \
        >"$results/$name.csv" 2>"$results/$name.verify.txt"
done

echo "wrote results to $results"
