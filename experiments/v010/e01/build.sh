#!/bin/sh
# Build the E01 tools and generate the deterministic corpus under build/.
set -eu
cd "$(dirname "$0")"
mkdir -p build/bin build/data
CC="${CC:-$(command -v clang || command -v cc)}"
CFLAGS="-O2 -ffp-contract=off -fno-fast-math -Wall -Wextra -Werror"
"$CC" $CFLAGS oracle.c oracle_selftest.c -o build/bin/oracle_selftest
"$CC" $CFLAGS oracle.c corpus.c gen_corpus.c -o build/bin/gen_corpus
"$CC" $CFLAGS oracle.c corpus.c helpers_selftest.c -o build/bin/helpers_selftest
"$CC" $CFLAGS oracle.c corpus.c software_device.c -o build/bin/software_device
if [ "$(uname -s)" = "Darwin" ] && [ "${E01_NO_METAL:-0}" != "1" ]; then
  "$CC" -fobjc-arc -O2 -ffp-contract=off -fno-fast-math -Wall -Wextra \
    -framework Metal -framework Foundation runner.m -o build/bin/runner
else
  echo "E01: skipping macOS Metal runner (portable CPU + WebGPU runners built)"
fi
./build/bin/gen_corpus build/data
