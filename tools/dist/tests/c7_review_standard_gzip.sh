#!/usr/bin/env bash
# Linux x86-64 toolchain packaging must reproduce the original tar byte for byte.
set -euo pipefail
cd "$(dirname "$0")/../../.."
work=$(mktemp -d "${TMPDIR:-/tmp}/slime-kit-gzip.XXXXXXXX")
cc -std=c11 -O2 -Wall -Wextra -Werror tools/dist/kit-gzip.c -ldeflate -o "$work/encoder"
root="$work/standard kit"
mkdir -p "$root/bin" "$root/share"
cp "$work/encoder" "$root/bin/slime"
printf 'same bytes\0\377\n' > "$root/share/α file"
cp "$root/share/α file" "$root/share/second"
: > "$root/share/empty"
python3 -B tools/dist/pack_archive.py toolchain "$root" 1234 "$work/original.tar.gz"
for pass in 1 2; do
    touch "$root/bin/slime"
    python3 -B tools/dist/pack_archive.py toolchain "$root" 1234 "$work/$pass.tar.gz" "$work/encoder"
    gzip -dc "$work/$pass.tar.gz" | cmp - "$work/original.tar"
done
cmp "$work/1.tar.gz" "$work/2.tar.gz"
# A second writer must fail without changing the existing artifact.
if "$work/encoder" "$root/share/empty" "$work/1.tar.gz"; then
    exit 1
fi
cmp "$work/1.tar.gz" "$work/2.tar.gz"
mkdir "$work/output"
tar xzf "$work/1.tar.gz" -C "$work/output"
cd "$work/output/standard kit"
sha256sum -c SHA256SUMS
test -x bin/slime
test ! "share/α file" -ef "share/second"
