#!/bin/sh
set -eu
cd "$(dirname "$0")/../../.."
out=target/dispatch
"${SLIME_BIN:-target/release/slime}" build packages/dispatch_score --release --lib --target web --emit-compute --out "$out"
node --input-type=module <<'JS'
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
const prefix = "target/dispatch/dispatch_score.";
const wgsl = readFileSync(prefix + "wgsl","utf8");
const wasm = readFileSync(prefix + "wasm").toString("base64");
const glue = readFileSync(prefix + "compute.mjs","utf8");
const dir = "apps/dispatch/compute/generated";
mkdirSync(dir,{recursive:true});
writeFileSync(dir+"/kernel.mjs", glue + "\nexport const wgsl=" + JSON.stringify(wgsl)
  + ";\nexport const wasm=Uint8Array.from(atob('" + wasm + "'),c=>c.charCodeAt(0));\n");
JS
