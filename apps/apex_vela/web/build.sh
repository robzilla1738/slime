#!/bin/sh
# Compile the game and put it, whole, into one page: web/dist/index.html
set -e
cd "$(dirname "$0")"
SLIME=${SLIME:-../../../target/release/slime}
mkdir -p dist
"$SLIME" build ../game --lib --target web --release --out dist > /dev/null
node -e '
const fs = require("fs"), page = fs.readFileSync("page.html", "utf8");
const put = (s, mark, text) => s.split(mark).join(text);
const wasm = fs.readFileSync("dist/apex_vela.wasm"), wgsl = fs.readFileSync("dist/apex_vela.wgsl", "utf8");
let out = put(page, "/*HOST*/", fs.readFileSync("host.js", "utf8"));
out = put(put(out, "/*WGSL*/", wgsl), "/*WASM*/", wasm.toString("base64"));
fs.writeFileSync("dist/index.html", out);
console.log("wasm", wasm.length, "shaders", wgsl.length, "page", out.length, "gzipped", require("zlib").gzipSync(out, { level: 9 }).length);'
