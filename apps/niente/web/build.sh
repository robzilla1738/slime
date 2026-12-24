#!/bin/sh
# Compile the site and put it, whole, into one page: web/dist/index.html
set -e
cd "$(dirname "$0")"
SLIME=${SLIME:-../../../target/release/slime}
mkdir -p dist
rm -f dist/niente.wasm
"$SLIME" build ../site --lib --target web --release --out dist > /dev/null 2> dist/errors.txt || true
if [ ! -f dist/niente.wasm ]; then cat dist/errors.txt >&2; exit 1; fi
node -e '
const fs = require("fs"), put = (s, mark, text) => s.split(mark).join(text);
const wasm = fs.readFileSync("dist/niente.wasm"), wgsl = fs.readFileSync("dist/niente.wgsl", "utf8"), font = fs.readFileSync("face.woff2");
let out = put(fs.readFileSync("page.html", "utf8"), "/*HOST*/", fs.readFileSync("host.js", "utf8"));
out = put(put(put(out, "/*WGSL*/", wgsl), "/*WASM*/", wasm.toString("base64")), "/*FONT*/", font.toString("base64"));
fs.writeFileSync("dist/index.html", out);
console.log("wasm", wasm.length, "shaders", wgsl.length, "font", font.length, "page", out.length, "gzipped", require("zlib").gzipSync(out, { level: 9 }).length);'
