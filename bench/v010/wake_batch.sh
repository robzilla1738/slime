#!/usr/bin/env bash
# Run from the root of the checkout with the 0.0.9 integration commit available.
set -euo pipefail

base=target/v010-wake-base
mkdir -p "$base"
for name in slime_tasks.c slime_tasks.h; do
    git show "2b3e40cd:runtime/slime-rt-tasks/$name" > "$base/$name"
done

build_runtime() {
    clang -std=c11 -O2 -Wall -Wextra -Werror -pedantic -pthread \
        -I"$1" "$1/slime_tasks.c" bench/v010/wake_batch.c -lm -o "target/v010-wake-$2"
}
build_runtime "$base" baseline
build_runtime runtime/slime-rt-tasks candidate

echo 'pair,build,readers,workers,park_ms,drain_ms,total_ms'
for pair in {1..8}; do
    order=(baseline candidate)
    if (( pair % 2 == 0 )); then order=(candidate baseline); fi
    for build in "${order[@]}"; do
        sample=$("target/v010-wake-$build")
        echo "$pair,$build,$sample"
    done
done
