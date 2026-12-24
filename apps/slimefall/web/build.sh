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
const wasm = fs.readFileSync("dist/slimefall.wasm");
fs.writeFileSync("dist/index.html", put(put(page, "/*HOST*/", fs.readFileSync("host.js", "utf8")), "/*WASM*/", wasm.toString("base64")));
console.log("wasm", wasm.length, "bytes, page", fs.statSync("dist/index.html").size, "bytes");'
