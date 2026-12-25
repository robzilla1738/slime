#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

for module in io collections utf8 csv json verify; do
    "${SLIME:-target/debug/slime}" test "std/$module.slime"
done

host=runtime/slime-rt-native
out=target/stdlib
mkdir -p "$out"
"${CC:-cc}" -std=c11 -Wall -Wextra -Werror -pedantic \
    "$host/slime_streams.c" "$host/test_streams.c" -o "$out/test_streams"
"$out/test_streams" "$out"

# Exercise the same source in optimized native code, independently of the VM.
text="$out/text"
mkdir -p "$text"
cat std/utf8.slime std/csv.slime tools/text/stream_probe.slime > "$text/probe.slime"
"${SLIME:-target/debug/slime}" build "$text/probe.slime" --lib --release --target native --out "$text"
"${CC:-cc}" -shared "$text/libprobe.o" -o "$text/probe.so"
python3 tools/text/oracle.py "$text/probe.so"
"${CC:-cc}" -std=c11 -O2 -Wall -Wextra -Werror -I"$text" tools/text/peak.c "$text/libprobe.a" -o "$text/peak"
"$text/peak" 1
"$text/peak" 128
