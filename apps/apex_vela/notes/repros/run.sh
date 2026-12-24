#!/bin/sh
# Check, then build, every example here, and say what happened.
#   SLIME=/path/to/slime sh run.sh
cd "$(dirname "$0")"
SLIME=${SLIME:-../../../../target/release/slime}
out=$(mktemp -d)
for f in *.slime; do
  name=${f%.slime}
  if ! "$SLIME" check "$f" > "$out/log" 2>&1; then said="check refuses: $(grep -m1 error "$out/log")"
  elif ! "$SLIME" build "$f" --lib --target web --release --out "$out/$name" > "$out/log" 2>&1; then said="check passes, build fails: $(grep -A1 -m1 error "$out/log" | tr '\n' ' ')"
  else said="builds$(node -e 'const f=require("fs"),m=process.argv[1];if(f.existsSync(m))WebAssembly.instantiate(f.readFileSync(m)).then(r=>{const g=r.instance.exports.go;if(g&&g.length<2)console.log(", go(3) =",g(3))}).catch(()=>{})' "$out/$name/$name.wasm")"
  fi
  echo "$name: $said"
done
rm -r "$out"
