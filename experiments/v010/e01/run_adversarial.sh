#!/bin/sh
# Build and run the independent adversarial E01 corpus check.
# Output data can also be passed to build/bin/runner and webgpu_runner.mjs.
set -eu
cd "$(dirname "$0")"
mkdir -p build/bin build/adversarial
CFLAGS="-O2 -ffp-contract=off -fno-fast-math -Wall -Wextra -Werror"
clang $CFLAGS -I. adversarial_test.c oracle.c -o build/bin/adversarial_test
./build/bin/adversarial_test build/adversarial
