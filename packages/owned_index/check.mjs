import assert from "node:assert/strict";
import {execFileSync} from "node:child_process";
import {readFileSync, mkdtempSync} from "node:fs";
import {tmpdir} from "node:os";
import {join} from "node:path";
import {fileURLToPath,pathToFileURL} from "node:url";

const root = fileURLToPath(new URL(".", import.meta.url));
const out = mkdtempSync(join(tmpdir(), "owned-index-"));
const slime = process.env.SLIME ?? "target/debug/slime";
execFileSync(slime, ["test", root, "--offline"], {stdio:"inherit"});
execFileSync(slime, ["build", root, "--locked", "--offline", "--lib", "--target", "web", "--release", "--out", out]);
const {loadOwnedIndex} = await import(pathToFileURL(join(out, "owned_index.mjs")));
const lib = await loadOwnedIndex(readFileSync(join(out, "owned_index.wasm")));
const ids = Uint32Array.from({length:4096}, (_,i)=>((i * 137) % 1021) * 256);
const values = Uint32Array.from(ids, (_,i)=>Math.imul(2654435761,i) >>> 0);
for(const size of [0,1,3,4,5,17,128,1021,4096]){
  const expected = new Map();
  for(let i=0;i<size;i++) expected.set(ids[i],values[i]);
  for(const threshold of [0, 32768, 0x7fffffff, 0xffffffff]){
    assert.equal(lib.count_latest(ids.subarray(0,size), values.subarray(0,size),threshold),
      [...expected.values()].filter(n=>n>threshold).length);
  }
}
const bytes = lib.memory.buffer.byteLength;
for(let i=0;i<100;i++) lib.count_latest(ids,values,i);
assert.equal(lib.memory.buffer.byteLength,bytes);
console.log("36 owned index comparisons and 100 drop cycles passed at", bytes, "bytes");
