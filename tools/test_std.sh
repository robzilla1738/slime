#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

for module in io collections utf8 csv json; do
    "${SLIME:-target/debug/slime}" test "std/$module.slime"
done

host=runtime/slime-rt-native
out=target/stdlib
mkdir -p "$out"
"${CC:-cc}" -std=c11 -Wall -Wextra -Werror -pedantic \
    "$host/slime_streams.c" "$host/test_streams.c" -o "$out/test_streams"
"$out/test_streams" "$out"
