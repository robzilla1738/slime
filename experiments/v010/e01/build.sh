#!/bin/sh
# Build the E01 tools and generate the deterministic corpus under build/.
set -eu
cd "$(dirname "$0")"
mkdir -p build/bin build/data
CFLAGS="-O2 -ffp-contract=off -fno-fast-math -Wall -Wextra -Werror"
clang $CFLAGS oracle.c oracle_selftest.c -o build/bin/oracle_selftest
clang $CFLAGS oracle.c corpus.c gen_corpus.c -o build/bin/gen_corpus
clang $CFLAGS oracle.c corpus.c helpers_selftest.c -o build/bin/helpers_selftest
clang $CFLAGS oracle.c corpus.c software_device.c -o build/bin/software_device
clang -fobjc-arc -O2 -ffp-contract=off -fno-fast-math -Wall -Wextra \
  -framework Metal -framework Foundation runner.m -o build/bin/runner
./build/bin/gen_corpus build/data
