#!/bin/sh
# Compile the game and put it, whole, into one page: web/dist/index.html
set -e
cd "$(dirname "$0")"
SLIME=${SLIME:-../../../target/release/slime}
mkdir -p dist
# The compiler also writes TypeScript bindings, which this page does not use and
# which it cannot yet write for a struct that holds an array of structs. It
# writes the program first, so the build stands if a fresh program is there.
rm -f dist/apex_vela.wasm
"$SLIME" build ../game --lib --target web --release --out dist > /dev/null 2> dist/errors.txt || true
if [ ! -f dist/apex_vela.wasm ]; then cat dist/errors.txt >&2; exit 1; fi
node -e '
const fs = require("fs"), page = fs.readFileSync("page.html", "utf8");
const put = (s, mark, text) => s.split(mark).join(text);
const wasm = fs.readFileSync("dist/apex_vela.wasm"), wgsl = fs.readFileSync("dist/apex_vela.wgsl", "utf8");
let out = put(page, "/*HOST*/", fs.readFileSync("host.js", "utf8"));
out = put(put(out, "/*WGSL*/", wgsl), "/*WASM*/", wasm.toString("base64"));
fs.writeFileSync("dist/index.html", out);
console.log("wasm", wasm.length, "shaders", wgsl.length, "page", out.length, "gzipped", require("zlib").gzipSync(out, { level: 9 }).length);'
