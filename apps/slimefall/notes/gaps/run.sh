#!/bin/sh
# Shows what the compiler does with each small program here.
cd "$(dirname "$0")"; S=../../../../target/release/slime; T=$(mktemp -d)
for f in [0-9]*.slime; do
  n=${f%.slime}
  if [ "$n" = 01_or_pattern ]; then o=$($S test "$f" 2>&1); else
    $S check "$f" > /dev/null 2>&1 && c="check passes" || c="check fails"
    o=$($S build "$f" --lib --target web --release --out "$T/$n" 2>&1) && o="$c, build passes" || o="$c, build fails: $(echo "$o" | grep -E "error|undefined|cannot" | head -1)"
  fi
  echo "$n: $(echo "$o" | tail -1)"
done
$S build host_heap --lib --target web --release --out host_heap/out > /dev/null 2>&1 && node host_heap/t.mjs 2>&1 | grep -E "sum|Error"
