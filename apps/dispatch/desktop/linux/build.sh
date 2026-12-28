#!/bin/sh
set -eu
here=$(CDPATH='' cd -- "$(dirname "$0")" && pwd)
root=$(CDPATH='' cd -- "$here/../../../.." && pwd)
cd "$here"
pkg-config --exists 'gtk+-3.0 >= 3.24' 'sqlite3 >= 3.38'
mkdir -p .build
"${SLIME_BIN:-$root/target/release/slime}" build "$root/packages/dispatch_score" \
    --lib --release --target c --locked --out "$here/.build"
${CC:-cc} -std=c11 -O2 -Wall -Wextra -Werror -I.build \
    viewer.c .build/libdispatch_score.a $(pkg-config --cflags --libs gtk+-3.0 sqlite3) -lm \
    -o .build/dispatch
if [ "${1:-}" = --test ]; then
    G_DEBUG=fatal-warnings .build/dispatch --self-test
fi
