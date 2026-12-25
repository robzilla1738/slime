import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { pathToFileURL } from "node:url";

const out = process.argv[2];
const { loadMain } = await import(pathToFileURL(path.join(out, "main.mjs")));
const api = await loadMain(fs.readFileSync(path.join(out, "main.wasm")));
assert.equal(api.bool_at([true]), true);
assert.equal(api.bool_at([false]), false);
const ptr = api.memory.slabAlloc(1, 1);
api.memory.view.setUint8(ptr, 2);
assert.throws(() => api.exports.bool_at(ptr, 1), WebAssembly.RuntimeError);
const trapAddress = api.exports.__slime_trap_code.value;
assert.equal(api.memory.view.getInt32(trapAddress, true), 13);
