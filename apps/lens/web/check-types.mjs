import {execFileSync} from "node:child_process";
import {copyFileSync,readFileSync} from "node:fs";
import assert from "node:assert/strict";
import {fileURLToPath} from "node:url";
const directory = new URL("../../../target/lens-web/", import.meta.url);
copyFileSync(new URL("embed.mts",import.meta.url),new URL("embed.mts",directory));
execFileSync(process.execPath,[fileURLToPath(new URL("node_modules/typescript/bin/tsc",import.meta.url)),
  "--strict","--module","NodeNext","--target","ES2022","embed.mts"],{cwd:directory,stdio:"inherit"});
const {selectErrors}=await import(new URL("embed.mjs",directory));
const wasm=readFileSync(new URL("lib.wasm",directory));
const encode=level=>Buffer.from(JSON.stringify({ts_ms:72,level,component:"色",msg:"🌊"}));
assert.equal(await selectErrors(wasm,encode("DEBUG")),null);
assert.equal((await selectErrors(wasm,encode("ERROR"))).ts_ms,72n);
await assert.rejects(selectErrors(wasm,Buffer.from("{")),/Bad record at byte/);
console.log("Lens TypeScript embedding passed");
