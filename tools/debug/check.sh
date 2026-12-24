#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/../.."
slime=${SLIME:-target/debug/slime}
out=$(mktemp -d "${TMPDIR:-/tmp}/slime-debug.XXXXXXXX")
cp -R tools/debug/{arithmetic,app} "$out/"
build() {
  local profile=$1
  shift
  "$slime" build "$out/app" -o "$out/$profile" --json "$@" > "$out/$profile.json"
}
build native --debug
build symbols --debug --release
build web --target web --lib --debug
build release --target web --lib --release --debug
build plain --target web --lib --release
node tools/debug/check-web.mjs "$out"
binary="$out/native/debug_case"
release="$out/symbols/debug_case"
if [[ $(uname -s) == Linux ]]; then
  test -s "$release.debug"
  if readelf -SW "$release" | grep -q '\.debug_info'; then
    echo "release binary still carries DWARF" >&2
    exit 1
  fi
  gdb -q -nx -batch -ex 'info sources' "$release" > "$out/symbols.txt"
  grep -F costs.slime "$out/symbols.txt"
  gdb -q -nx -batch -ex 'set disable-randomization off' \
    -ex 'break costs.slime:9' -ex 'break __slime_trap' -ex run \
    -ex 'print subtotal' -ex 'print credit' -ex step -ex 'print amount' \
    -ex continue -ex 'print code' -ex bt "$binary" | tee "$out/gdb.txt"
  grep -Fq '$1 = 21' "$out/gdb.txt"
  grep -Fq '$2 = 7' "$out/gdb.txt"
  grep -Fq '$3 = 21' "$out/gdb.txt"
  grep -Fq '$4 = 1' "$out/gdb.txt"
  grep -Eq 'surcharge.*costs.slime:2' "$out/gdb.txt"
  grep -Eq 'invoice.*costs.slime:9' "$out/gdb.txt"
  grep -Eq 'probe.*main.slime:5' "$out/gdb.txt"
fi
if command -v lldb >/dev/null; then
  lldb --no-lldbinit --batch -o 'settings set target.disable-aslr false' \
    -o 'breakpoint set --file costs.slime --line 9' -o 'breakpoint set -n __slime_trap' \
    -o run -o 'frame variable subtotal credit' -o 'thread step-in' -o 'frame variable amount' \
    -o continue -o 'frame variable code' -o bt "$binary" | tee "$out/lldb.txt"
  grep -Fq 'subtotal = 21' "$out/lldb.txt"
  grep -Fq 'credit = 7' "$out/lldb.txt"
  grep -Fq 'amount = 21' "$out/lldb.txt"
  grep -Fq 'code = 1' "$out/lldb.txt"
  grep -Eq 'surcharge.*costs.slime:2' "$out/lldb.txt"
fi
echo "Debug evidence under $out"
